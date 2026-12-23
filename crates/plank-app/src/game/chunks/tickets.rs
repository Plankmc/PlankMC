//! Tickets: which positions players need (R70) and the load queue that serves them (R73).
//!
//! Each player holds a ticket on every position of a square of radius `server_vd + 2` around
//! their chunk (625 chunks at view distance 10). The client's view distance has no effect:
//! like vanilla, the server loads the whole area so every chunk the player may be sent has
//! loaded neighbours (R71, R72).
//!
//! # Ender pearl tickets (M10b design B22; PJ §1.8)
//!
//! A live ender pearl owned by an online player keeps its chunk loaded with an `ender_pearl`
//! ticket: radius 2 (the 5×5 square around the chunk), a 40-tick timeout. Asking again for a
//! ticket that exists resets its timeout (vanilla keeps one ticket per type and level per
//! chunk); a pearl asks whenever its ticket timer runs out (39 ticks) or it changes chunk, and
//! the player's join asks for each pearl it re-adds. Each tick's chunk step first counts the
//! tickets down ([`ChunkManager::purge_pearl_tickets`], vanilla's `purgeStaleTickets` before the
//! distance updates): a ticket whose centre is still loading does not count down (the type
//! cannot expire while unloaded); a ticket counted below zero (41 steps without a refresh)
//! goes and its square loses one reference each, so an unwanted position unloads after the
//! usual delay. Positions a pearl ticket needs load after the players' queues, within the
//! global in-flight cap, so they load with no player near them.
//!
//! Like vanilla's ticket level 31, a ticket also simulates its centre: the ticking levels make
//! it entity ticking and its ring block ticking (`chunks/ticking.rs`).
//!
//! Known difference: Plank counts pearl tickets down while `/tick freeze` holds the level
//! (vanilla purges only while the tick rate runs normally).
//!
//! Paper (its default behaviour) additionally holds an entity-ticking ticket on the chunk of
//! every live ender pearl, ownerless pearls included, for exactly as long as the pearl exists
//! ([`ChunkManager::sync_pearl_ticker_centres`]); the vanilla owner ticket above still applies
//! to player-owned pearls on top of it.
//!
//! # Portal and travel tickets (M12 Q2)
//!
//! `portal` tickets (`placePortalTicket`: radius 3, 300 ticks, ticket level 30, so the centre
//! and its ring simulate) work like pearl tickets. A portal journey waiting for a destination
//! chunk holds a travel ticket on it (radius 0, 20 ticks, refreshed while it waits, no
//! simulation): Plank's asynchronous form of vanilla's synchronous chunk loads. Portal
//! tickets are saved with their ticks left (vanilla's `FLAG_PERSIST`, `chunk_tickets`) and
//! come back when the level opens (M12 Q3); travel tickets are not.
//!
//! # Player spawn tickets (M12 SP)
//!
//! A join held in the configuration phase (vanilla's `PrepareSpawnTask`, `game::spawn_prep`)
//! holds a `player_spawn` ticket on its spawn chunk: radius 3 (`PREPARE_CHUNK_RADIUS`), 20
//! ticks, refreshed every tick while the join waits (the task's `keepAlive`), no simulation
//! (the ticket type only loads). Once the player is placed, their own tickets take over and
//! the spawn ticket runs out.

use std::collections::VecDeque;

use plank_ports::{ConnectionId, WorldStorage};
use plank_types::ChunkPos;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{ChunkHolder, ChunkManager, HolderState, PlayerTickets, Scheduled};

/// The radius of an `ender_pearl` ticket's square (`addTicketWithRadius(ENDER_PEARL, _, 2)`).
pub(crate) const PEARL_TICKET_RADIUS: i32 = 2;
/// The timeout of an `ender_pearl` ticket in ticks (`TicketType.ENDER_PEARL`).
pub(crate) const PEARL_TICKET_TIMEOUT: i64 = 40;
/// The radius of a `portal` ticket's square (`PortalForcer.TICKET_RADIUS`).
pub(crate) const PORTAL_TICKET_RADIUS: i32 = 3;
/// The timeout of a `portal` ticket in ticks (`TicketType.PORTAL`).
pub(crate) const PORTAL_TICKET_TIMEOUT: i64 = 300;
/// The timeout of a travel ticket (Plank's own: a chunk a portal journey waits for).
pub(crate) const TRAVEL_TICKET_TIMEOUT: i64 = 20;
/// The radius of a `player_spawn` ticket's square (`PrepareSpawnTask.PREPARE_CHUNK_RADIUS`).
pub(crate) const SPAWN_TICKET_RADIUS: i32 = 3;
/// The timeout of a `player_spawn` ticket in ticks (`TicketType.PLAYER_SPAWN`).
pub(crate) const SPAWN_TICKET_TIMEOUT: i64 = 20;

/// The radius of the end's `dragon` ticket's square (`addTicketWithRadius(DRAGON, (0, 0), 9)`).
pub(crate) const DRAGON_TICKET_RADIUS: i32 = 9;
/// How far the `dragon` ticket simulates around its centre: `addTicketWithRadius` puts it at
/// ticket level 33 − 9 = 24 (`TicketType.DRAGON` loads and simulates), and the simulation
/// tracker spreads one level per chunk, so entity ticking (level ≤ 31) reaches Chebyshev 7
/// and block ticking (level ≤ 32) Chebyshev 8.
pub(crate) const DRAGON_TICKET_ENTITY_DISTANCE: i32 = 7;

/// The radius of a `forced` ticket's square (ticket level 31: chunks within two are FULL).
pub(crate) const FORCED_TICKET_RADIUS: i32 = 2;

/// The kinds of timed tickets (B22; M12 Q2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::game) enum TimedTicket {
    /// `ender_pearl`: radius 2, 40 ticks, simulates its centre (ticket level 31).
    Pearl,
    /// `portal`: radius 3, 300 ticks, simulates its centre and the ring around it (ticket
    /// level 30).
    Portal,
    /// A single chunk a portal journey waits for (Plank's asynchronous form of vanilla's
    /// synchronous loads): radius 0, 20 ticks, no simulation.
    Travel,
    /// `player_spawn`: the spawn area of a join waiting in configuration (M12 SP): radius 3,
    /// 20 ticks, no simulation.
    Spawn,
}

impl TimedTicket {
    /// The radius of the ticket's square.
    const fn radius(self) -> i32 {
        match self {
            Self::Pearl => PEARL_TICKET_RADIUS,
            Self::Portal => PORTAL_TICKET_RADIUS,
            Self::Travel => 0,
            Self::Spawn => SPAWN_TICKET_RADIUS,
        }
    }

    /// The ticket's timeout.
    const fn timeout(self) -> i64 {
        match self {
            Self::Pearl => PEARL_TICKET_TIMEOUT,
            Self::Portal => PORTAL_TICKET_TIMEOUT,
            Self::Travel => TRAVEL_TICKET_TIMEOUT,
            Self::Spawn => SPAWN_TICKET_TIMEOUT,
        }
    }
}

/// The level's timed tickets of one kind and the loads they wait for (B22).
#[derive(Debug, Default)]
pub(crate) struct TimedTickets {
    /// The ticks left of each ticket, by its centre chunk.
    left: FxHashMap<ChunkPos, i64>,
    /// Positions a ticket wants that may still need a load, in request order (nearest the
    /// ticket's centre first).
    queue: VecDeque<ChunkPos>,
    /// Whether the end's dragon ticket is held (`EnderDragonFight`, `game::end`; pearl
    /// tickets' slot only).
    dragon: bool,
    /// The centres of Paper's ender-pearl keep-alive tickets while a live pearl is in them
    /// (pearl tickets' slot only; no timeout, released with the pearl).
    ticker: FxHashSet<ChunkPos>,
}

impl ChunkManager {
    /// Every position of the square of radius `radius` around `center`, row by row.
    fn square_of(center: ChunkPos, radius: i32) -> impl Iterator<Item = ChunkPos> {
        (center.x - radius..=center.x + radius).flat_map(move |x| {
            (center.z - radius..=center.z + radius).map(move |z| ChunkPos::new(x, z))
        })
    }

    /// The tickets of `kind`.
    fn timed(&mut self, kind: TimedTicket) -> &mut TimedTickets {
        match kind {
            TimedTicket::Pearl => &mut self.pearl_tickets,
            TimedTicket::Portal => &mut self.portal_tickets,
            TimedTicket::Travel => &mut self.travel_tickets,
            TimedTicket::Spawn => &mut self.spawn_tickets,
        }
    }

    /// The tickets of `kind`, shared.
    fn timed_ref(&self, kind: TimedTicket) -> &TimedTickets {
        match kind {
            TimedTicket::Pearl => &self.pearl_tickets,
            TimedTicket::Portal => &self.portal_tickets,
            TimedTicket::Travel => &self.travel_tickets,
            TimedTicket::Spawn => &self.spawn_tickets,
        }
    }

    /// A live pearl (or a join re-adding one) asks for an `ender_pearl` ticket at `center`:
    /// an existing ticket's timeout is reset; a new one references its 5×5 square and queues
    /// the positions that still need a load, nearest the centre first.
    pub(in crate::game) fn add_pearl_ticket(&mut self, center: ChunkPos) {
        self.add_timed_ticket(TimedTicket::Pearl, center);
    }

    /// `placePortalTicket` (M12 Q2): a `portal` ticket at `center`, like a pearl's with its
    /// own radius and timeout.
    pub(in crate::game) fn add_portal_ticket(&mut self, center: ChunkPos) {
        self.add_timed_ticket(TimedTicket::Portal, center);
    }

    /// A stored `portal` ticket at `center` comes back with `ticks_left` (M12 Q3,
    /// `activateAllDeactivatedTickets`); a second one at the same centre resets the first to
    /// the full timeout, as vanilla's `addTicket` does.
    pub(in crate::game) fn restore_portal_ticket(&mut self, center: ChunkPos, ticks_left: i64) {
        let existed = self.portal_tickets.left.contains_key(&center);
        self.add_timed_ticket(TimedTicket::Portal, center);
        if !existed {
            self.portal_tickets.left.insert(center, ticks_left);
        }
    }

    /// The `portal` tickets to save, in ascending packed-key order (M12 Q3).
    pub(in crate::game) fn stored_portal_tickets(&self) -> Vec<plank_ports::StoredPortalTicket> {
        self.portal_ticket_centres()
            .into_iter()
            .map(|chunk| plank_ports::StoredPortalTicket {
                chunk,
                ticks_left: self.portal_tickets.left.get(&chunk).copied().unwrap_or(0),
            })
            .collect()
    }

    /// A travel ticket at `pos` (M12 Q2): the chunk a portal journey waits for.
    pub(in crate::game) fn add_travel_ticket(&mut self, pos: ChunkPos) {
        self.add_timed_ticket(TimedTicket::Travel, pos);
    }

    /// A `player_spawn` ticket at `center` (M12 SP): added, or refreshed while the join
    /// waits; the positions that still need a load are queued nearest the centre first.
    pub(in crate::game) fn add_spawn_ticket(&mut self, center: ChunkPos) {
        self.add_timed_ticket(TimedTicket::Spawn, center);
    }

    /// Whether every chunk of the `player_spawn` square around `center` is `Ready` and lit
    /// (vanilla's `getChunkRangeFuture` to `FULL`, which follows lighting; Plank's `Ready`
    /// precedes the lighting queue, so readiness alone would open the gate over unlit chunks).
    pub(in crate::game) fn spawn_area_ready(&self, center: ChunkPos) -> bool {
        Self::square_of(center, SPAWN_TICKET_RADIUS).all(|pos| self.is_lit(pos))
    }

    /// Adds or refreshes a ticket of `kind` at `center` (see
    /// [`ChunkManager::add_pearl_ticket`]).
    fn add_timed_ticket(&mut self, kind: TimedTicket, center: ChunkPos) {
        let timeout = kind.timeout();
        if let Some(left) = self.timed(kind).left.get_mut(&center) {
            *left = timeout;
            return;
        }
        self.timed(kind).left.insert(center, timeout);
        let mut wanted: Vec<ChunkPos> = Self::square_of(center, kind.radius()).collect();
        for &pos in &wanted {
            self.add_ref(pos);
        }
        wanted.retain(|pos| {
            self.holders
                .get(pos)
                .is_some_and(|h| h.state == HolderState::Queued)
        });
        wanted.sort_by_key(|p| {
            let dx = i64::from(p.x - center.x);
            let dz = i64::from(p.z - center.z);
            (dx * dx + dz * dz, p.x, p.z)
        });
        self.timed(kind).queue.extend(wanted);
    }

    /// Holds (`wanted`) or releases the end's `dragon` ticket: the square of radius 9 around
    /// chunk (0, 0) (vanilla adds it every tick while a player takes part in the fight and
    /// removes it once none does). A new one queues the positions that still need a load,
    /// nearest the centre first, like a pearl ticket; it has no timeout. While held it also
    /// simulates (see [`DRAGON_TICKET_ENTITY_DISTANCE`], `ticking.rs`).
    pub(in crate::game) fn set_dragon_ticket(&mut self, wanted: bool, now: u64) {
        if self.pearl_tickets.dragon == wanted {
            return;
        }
        self.pearl_tickets.dragon = wanted;
        let center = ChunkPos::new(0, 0);
        if !wanted {
            for pos in Self::square_of(center, DRAGON_TICKET_RADIUS) {
                self.remove_ref(pos, now);
            }
            return;
        }
        let mut wanted: Vec<ChunkPos> = Self::square_of(center, DRAGON_TICKET_RADIUS).collect();
        for &pos in &wanted {
            self.add_ref(pos);
        }
        wanted.retain(|pos| {
            self.holders
                .get(pos)
                .is_some_and(|h| h.state == HolderState::Queued)
        });
        wanted.sort_by_key(|p| (i64::from(p.x * p.x) + i64::from(p.z * p.z), p.x, p.z));
        self.pearl_tickets.queue.extend(wanted);
    }

    /// Syncs Paper's ender-pearl keep-alive tickets (Paper's default, `legacyEnderPearlBehavior`
    /// off) with the chunks holding a live pearl: a chunk with a pearl holds one ticket (radius
    /// 2, ticket level 31: loads and simulates its centre, no timeout) however many pearls it
    /// holds and whoever owns them; a chunk the last pearl left loses it the same step. The
    /// application calls this every tick from the entity store (`game::player::pearls`).
    pub(in crate::game) fn sync_pearl_ticker_centres(&mut self, centres: &[ChunkPos], now: u64) {
        let wanted: FxHashSet<ChunkPos> = centres.iter().copied().collect();
        let mut added: Vec<ChunkPos> = wanted
            .iter()
            .filter(|pos| !self.pearl_tickets.ticker.contains(pos))
            .copied()
            .collect();
        added.sort_unstable_by_key(|pos| pos.pack());
        for &center in &added {
            let mut load: Vec<ChunkPos> = Self::square_of(center, PEARL_TICKET_RADIUS).collect();
            for &pos in &load {
                self.add_ref(pos);
            }
            load.retain(|pos| {
                self.holders
                    .get(pos)
                    .is_some_and(|h| h.state == HolderState::Queued)
            });
            load.sort_by_key(|p| {
                let dx = i64::from(p.x - center.x);
                let dz = i64::from(p.z - center.z);
                (dx * dx + dz * dz, p.x, p.z)
            });
            self.pearl_tickets.queue.extend(load);
        }
        let mut removed: Vec<ChunkPos> = self
            .pearl_tickets
            .ticker
            .difference(&wanted)
            .copied()
            .collect();
        removed.sort_unstable_by_key(|pos| pos.pack());
        for center in removed {
            self.pearl_tickets.ticker.remove(&center);
            for pos in Self::square_of(center, PEARL_TICKET_RADIUS) {
                self.remove_ref(pos, now);
            }
        }
        self.pearl_tickets.ticker.extend(added);
    }

    /// One count-down of the timed tickets (the chunk step's first part), pearls, then portal
    /// tickets, then travel tickets, then spawn tickets: a ticket whose centre is not loading loses a tick; one
    /// below zero is removed and its square loses its references (an unwanted position unloads
    /// `chunk_unload_delay_ticks` after `now`). Expired tickets are released in ascending
    /// packed-key order.
    pub(in crate::game) fn purge_pearl_tickets(&mut self, now: u64) {
        for kind in [
            TimedTicket::Pearl,
            TimedTicket::Portal,
            TimedTicket::Travel,
            TimedTicket::Spawn,
        ] {
            self.purge_timed_tickets(kind, now);
        }
    }

    /// [`ChunkManager::purge_pearl_tickets`] for one kind.
    fn purge_timed_tickets(&mut self, kind: TimedTicket, now: u64) {
        let mut expired = Vec::new();
        let holders = &self.holders;
        let tickets = match kind {
            TimedTicket::Pearl => &mut self.pearl_tickets,
            TimedTicket::Portal => &mut self.portal_tickets,
            TimedTicket::Travel => &mut self.travel_tickets,
            TimedTicket::Spawn => &mut self.spawn_tickets,
        };
        for (center, left) in &mut tickets.left {
            let loading = holders.get(center).is_some_and(|holder| !holder.is_ready());
            if loading {
                continue;
            }
            *left -= 1;
            if *left < 0 {
                expired.push(*center);
            }
        }
        expired.sort_unstable_by_key(|pos| pos.pack());
        for center in expired {
            self.timed(kind).left.remove(&center);
            for pos in Self::square_of(center, kind.radius()) {
                self.remove_ref(pos, now);
            }
        }
    }

    /// The centres of the tickets of `kind`, in ascending packed-key order.
    fn timed_centres(&self, kind: TimedTicket) -> Vec<ChunkPos> {
        let mut centres: Vec<ChunkPos> = self.timed_ref(kind).left.keys().copied().collect();
        centres.sort_unstable_by_key(|pos| pos.pack());
        centres
    }

    /// The centres of the `ender_pearl` tickets, in ascending packed-key order (the ticking
    /// levels simulate them, `ticking.rs`).
    pub(super) fn pearl_ticket_centres(&self) -> Vec<ChunkPos> {
        self.timed_centres(TimedTicket::Pearl)
    }

    /// The centres of Paper's ender-pearl keep-alive tickets, in ascending packed-key order
    /// (they simulate their centre like a level-31 ticket, `ticking.rs`).
    pub(super) fn pearl_ticker_centres(&self) -> Vec<ChunkPos> {
        let mut centres: Vec<ChunkPos> = self.pearl_tickets.ticker.iter().copied().collect();
        centres.sort_unstable_by_key(|pos| pos.pack());
        centres
    }

    /// The centres of the `portal` tickets, in ascending packed-key order (M12 Q2).
    pub(super) fn portal_ticket_centres(&self) -> Vec<ChunkPos> {
        self.timed_centres(TimedTicket::Portal)
    }

    /// The centre of the end's `dragon` ticket while it is held (the origin), empty otherwise
    /// (it simulates Chebyshev 7 around it, `ticking.rs`).
    pub(super) fn dragon_ticket_centres(&self) -> Vec<ChunkPos> {
        if self.pearl_tickets.dragon {
            vec![ChunkPos::new(0, 0)]
        } else {
            Vec::new()
        }
    }

    /// The centres of the `forced` chunk tickets, in ascending packed-key order (they
    /// simulate their chunk like a ticket level 31).
    pub(super) fn forced_chunk_centres(&self) -> Vec<ChunkPos> {
        self.forced_chunk_keys()
    }

    /// The `forced` chunk tickets to save, in ascending packed-key order.
    pub(in crate::game) fn stored_forced_chunks(&self) -> Vec<ChunkPos> {
        self.forced_chunk_keys()
    }

    /// The forced chunks in vanilla's `LongSet` order (ascending packed key: Z major, then X).
    fn forced_chunk_keys(&self) -> Vec<ChunkPos> {
        let mut chunks: Vec<ChunkPos> = self.forced_chunks.iter().copied().collect();
        chunks.sort_unstable_by_key(|pos| pos.pack());
        chunks
    }

    /// Whether `/forceload` keeps `pos` forced.
    pub(in crate::game) fn is_forced_chunk(&self, pos: ChunkPos) -> bool {
        self.forced_chunks.contains(&pos)
    }

    /// A stored `forced` ticket comes back at `pos`, keeping its chunk loaded and ticking
    /// (`activateAllDeactivatedTickets`). Like a ticket at level 31, it references the 5×5
    /// square around it (radius 2).
    pub(in crate::game) fn restore_forced_chunk(&mut self, pos: ChunkPos) {
        if self.forced_chunks.insert(pos) {
            for chunk in Self::square_of(pos, FORCED_TICKET_RADIUS) {
                self.add_ref(chunk);
            }
        }
    }

    /// `ServerLevel.setChunkForced` for `pos`: adds or removes a forced ticket. Returns whether
    /// it changed (the command's tracker counts it). A removed ticket's chunks unload after the
    /// usual delay.
    pub(in crate::game) fn set_chunk_forced(
        &mut self,
        pos: ChunkPos,
        forced: bool,
        now: u64,
    ) -> bool {
        if forced {
            if !self.forced_chunks.insert(pos) {
                return false;
            }
            for chunk in Self::square_of(pos, FORCED_TICKET_RADIUS) {
                self.add_ref(chunk);
            }
            true
        } else {
            if !self.forced_chunks.remove(&pos) {
                return false;
            }
            for chunk in Self::square_of(pos, FORCED_TICKET_RADIUS) {
                self.remove_ref(chunk, now);
            }
            true
        }
    }

    /// Issues the loads the `forced` tickets wait for, in ascending packed-key order, within
    /// the global in-flight cap; positions no longer queued are skipped.
    fn issue_forced_loads(&mut self, storage: &dyn WorldStorage) -> u32 {
        let mut issued = 0;
        for pos in self.forced_chunk_keys() {
            for chunk in Self::square_of(pos, FORCED_TICKET_RADIUS) {
                if self.in_flight >= self.tuning.max_in_flight_chunk_loads {
                    return issued;
                }
                if self.issue_load(chunk, storage) {
                    issued += 1;
                }
            }
        }
        issued
    }

    /// The ticks left of the `ender_pearl` ticket at `center`, if there is one.
    #[cfg(test)]
    pub(in crate::game) fn pearl_ticket_left(&self, center: ChunkPos) -> Option<i64> {
        self.pearl_tickets.left.get(&center).copied()
    }

    /// The ticks left of the `portal` ticket at `center`, if there is one.
    #[cfg(test)]
    pub(in crate::game) fn portal_ticket_left(&self, center: ChunkPos) -> Option<i64> {
        self.portal_tickets.left.get(&center).copied()
    }

    /// Issues the loads the timed tickets wait for (pearls, portals, travel, spawns), within the
    /// global in-flight cap; positions no longer queued (loaded, loading for a player, or
    /// released) are skipped. Then the portal index's probes (M12 Q2).
    fn issue_pearl_loads(&mut self, storage: &dyn WorldStorage) -> u32 {
        let mut issued = 0;
        for kind in [
            TimedTicket::Pearl,
            TimedTicket::Portal,
            TimedTicket::Travel,
            TimedTicket::Spawn,
        ] {
            while self.in_flight < self.tuning.max_in_flight_chunk_loads {
                let Some(pos) = self.timed(kind).queue.pop_front() else {
                    break;
                };
                if self.issue_load(pos, storage) {
                    issued += 1;
                }
            }
        }
        issued + self.issue_forced_loads(storage) + self.issue_probe_loads(storage)
    }

    /// Issues the load of a `Queued` holder no player's budget pays for; `false` when the
    /// position is no longer queued.
    pub(super) fn issue_load(&mut self, pos: ChunkPos, storage: &dyn WorldStorage) -> bool {
        let Some(holder) = self.holders.get_mut(&pos) else {
            return false;
        };
        if holder.state != HolderState::Queued {
            return false;
        }
        holder.state = HolderState::Loading { doomed: false };
        holder.issued_by = None;
        self.in_flight += 1;
        let key = plank_ports::ChunkKey::new(self.level, pos);
        storage.load_chunk(key);
        true
    }

    /// Whether `pos` lies in the loaded square around `center`.
    fn in_square(&self, center: ChunkPos, pos: ChunkPos) -> bool {
        (pos.x - center.x).abs() <= self.radius && (pos.z - center.z).abs() <= self.radius
    }

    /// Every position of the loaded square around `center`.
    fn square(&self, center: ChunkPos) -> impl Iterator<Item = ChunkPos> + use<> {
        Self::square_of(center, self.radius)
    }

    /// A player entered the level with their chunk at `center`.
    #[cfg(test)]
    pub fn add_player(&mut self, id: ConnectionId, center: ChunkPos, now: u64) {
        self.add_player_with(id, center, now, false);
    }

    /// [`ChunkManager::add_player`] with `ignored` = `ChunkMap.skipPlayer` (a spectator
    /// while `spectators_generate_chunks` is off), who owns no tickets.
    pub fn add_player_with(&mut self, id: ConnectionId, center: ChunkPos, now: u64, ignored: bool) {
        if self.players.contains_key(&id) {
            self.move_player_with(id, center, now, ignored);
            return;
        }
        if !ignored {
            for pos in self.square(center) {
                self.add_ref(pos);
            }
        }
        self.players.insert(
            id,
            PlayerTickets {
                center,
                queue: VecDeque::new(),
                in_flight: 0,
                ignored,
            },
        );
        self.rebuild_queue(id);
    }

    /// A player's chunk changed: tickets move by the difference of the two squares.
    #[cfg(test)]
    pub fn move_player(&mut self, id: ConnectionId, center: ChunkPos, now: u64) {
        self.move_player_with(id, center, now, false);
    }

    /// [`ChunkManager::move_player`] with `ignored` (see [`ChunkManager::add_player_with`]):
    /// an ignored player's square is only remembered.
    pub fn move_player_with(
        &mut self,
        id: ConnectionId,
        center: ChunkPos,
        now: u64,
        ignored: bool,
    ) {
        let Some((old, was_ignored)) = self.players.get(&id).map(|p| (p.center, p.ignored)) else {
            return;
        };
        if old == center && was_ignored == ignored {
            return;
        }
        // Add before removing, so a position in both squares never drops to zero refs.
        if !ignored {
            for pos in self.square(center) {
                if was_ignored || !self.in_square(old, pos) {
                    self.add_ref(pos);
                }
            }
        }
        if !was_ignored {
            for pos in self.square(old) {
                if ignored || !self.in_square(center, pos) {
                    self.remove_ref(pos, now);
                }
            }
        }
        if let Some(player) = self.players.get_mut(&id) {
            player.center = center;
            player.ignored = ignored;
        }
        self.rebuild_queue(id);
    }

    /// A player left. Their loads still in flight stay counted globally until their
    /// completions arrive (the holder lives until then, R73).
    pub fn remove_player(&mut self, id: ConnectionId, now: u64) {
        let Some(player) = self.players.remove(&id) else {
            return;
        };
        if !player.ignored {
            for pos in self.square(player.center) {
                self.remove_ref(pos, now);
            }
        }
        if self.next_player == Some(id) {
            self.next_player = None;
        }
    }

    /// One more player needs `pos` (0→1 creates the holder or cancels its pending unload).
    fn add_ref(&mut self, pos: ChunkPos) {
        let epoch = self.epoch();
        let holder = self
            .holders
            .entry(pos)
            .or_insert_with(|| ChunkHolder::queued(epoch));
        holder.refs += 1;
        if holder.refs == 1 {
            // A pending unload entry carries the old epoch and is now ignored.
            holder.unload_epoch = epoch;
            if let HolderState::Loading { doomed } = &mut holder.state {
                // Unloaded while loading, then needed again: keep the one outstanding load.
                *doomed = false;
            }
        }
    }

    /// One player fewer needs `pos` (1→0 removes a queued holder or schedules an unload).
    fn remove_ref(&mut self, pos: ChunkPos, now: u64) {
        let due = self
            .unload_time(now)
            .saturating_add(self.tuning.chunk_unload_delay_ticks);
        let Some(holder) = self.holders.get_mut(&pos) else {
            return;
        };
        holder.refs = holder.refs.saturating_sub(1);
        if holder.refs > 0 {
            return;
        }
        if holder.state == HolderState::Queued {
            self.holders.remove(&pos);
        } else {
            let entry = Scheduled {
                due,
                pos,
                epoch: holder.unload_epoch,
            };
            self.unloads.push_back(entry);
        }
    }

    /// Rebuilds a player's load queue: the `Queued` positions of their square, nearest first
    /// by `(d², x, z)`.
    fn rebuild_queue(&mut self, id: ConnectionId) {
        let Some((center, ignored)) = self.players.get(&id).map(|p| (p.center, p.ignored)) else {
            return;
        };
        if ignored {
            if let Some(player) = self.players.get_mut(&id) {
                player.queue.clear();
            }
            return;
        }
        let mut queue: Vec<ChunkPos> = self
            .square(center)
            .filter(|pos| {
                self.holders
                    .get(pos)
                    .is_some_and(|h| h.state == HolderState::Queued)
            })
            .collect();
        queue.sort_by_key(|p| {
            let dx = i64::from(p.x - center.x);
            let dz = i64::from(p.z - center.z);
            (dx * dx + dz * dz, p.x, p.z)
        });
        if let Some(player) = self.players.get_mut(&id) {
            player.queue = queue.into();
        }
    }

    /// Issues the queued loads at once, between ticks: a command teleport moves its player's
    /// tickets and Moonrise schedules their loads right away, so the destination is loaded
    /// when the client confirms the teleport (about two ticks later) instead of a tick late.
    pub fn issue_loads_now(&mut self, storage: &dyn WorldStorage) -> u32 {
        self.issue_loads(storage)
    }

    /// Issues loads round-robin across players (one per player per round, starting with a
    /// different player each tick) until every queue is empty or a cap is reached: the
    /// per-player cap and the global `max_in_flight_chunk_loads` (R73), then the loads the
    /// `ender_pearl` tickets wait for (B22). Returns how many loads were issued.
    pub(super) fn issue_loads(&mut self, storage: &dyn WorldStorage) -> u32 {
        // Before any load goes out, between two ticks too: the load must see these records.
        self.poi.write_released(storage);
        let issued = self.issue_player_loads(storage);
        issued + self.issue_pearl_loads(storage)
    }

    /// The players' part of [`ChunkManager::issue_loads`].
    fn issue_player_loads(&mut self, storage: &dyn WorldStorage) -> u32 {
        let mut ids: Vec<ConnectionId> = self.players.keys().copied().collect();
        if ids.is_empty() {
            return 0;
        }
        let start = self
            .next_player
            .and_then(|next| ids.iter().position(|id| *id >= next))
            .unwrap_or(0);
        ids.rotate_left(start);
        self.next_player = ids.get(1).or_else(|| ids.first()).copied();

        let mut issued = 0;
        'rounds: loop {
            let mut progressed = false;
            for id in &ids {
                if self.in_flight >= self.tuning.max_in_flight_chunk_loads {
                    break 'rounds;
                }
                let Some(player) = self.players.get_mut(id) else {
                    continue;
                };
                if player.in_flight >= self.loads_per_player {
                    continue;
                }
                // Skip positions another player already loads, or that were unloaded.
                while let Some(pos) = player.queue.pop_front() {
                    let Some(holder) = self.holders.get_mut(&pos) else {
                        continue;
                    };
                    if holder.state != HolderState::Queued {
                        continue;
                    }
                    holder.state = HolderState::Loading { doomed: false };
                    holder.issued_by = Some(*id);
                    player.in_flight += 1;
                    self.in_flight += 1;
                    let key = plank_ports::ChunkKey::new(self.level, pos);
                    storage.load_chunk(key);
                    issued += 1;
                    progressed = true;
                    break;
                }
            }
            if !progressed {
                break;
            }
        }
        issued
    }
}

#[cfg(test)]
mod tests {
    //! The `ender_pearl` tickets (M10b B22) on the in-memory storage double.

    #![allow(clippy::unwrap_used, reason = "tests")]

    use std::sync::Arc;

    use plank_data::dimension::{DimensionType, dimension_type};
    use plank_ports::testing::{CollectingSink, MemoryStorage};
    use plank_ports::{ChunkGenerator, IoCompletion, LevelId};
    use plank_world::Chunk;

    use super::super::ChunkCtx;
    use super::*;
    use crate::StorageTuning;

    struct EmptyGenerator;

    impl ChunkGenerator for EmptyGenerator {
        fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
            Chunk::empty(pos, dimension, 0)
        }

        fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
            0
        }
    }

    /// A view-distance-2 manager with no player, ticked with storage completing after every
    /// step.
    struct Harness {
        chunks: ChunkManager,
        storage: MemoryStorage,
        sink: Arc<CollectingSink>,
        now: u64,
    }

    impl Harness {
        fn new() -> Self {
            plank_mojang::testing::install_registries().expect("official server jar");
            let sink = CollectingSink::new();
            let tuning = StorageTuning::default();
            let overworld = dimension_type("minecraft:overworld").unwrap();
            Self {
                chunks: ChunkManager::new(LevelId::OVERWORLD, overworld, 2, &tuning),
                storage: MemoryStorage::new(sink.clone()),
                sink,
                now: 0,
            }
        }

        /// One chunk step, then every storage completion delivered.
        fn tick(&mut self) {
            self.now += 1;
            let ctx = ChunkCtx {
                storage: &self.storage,
                generator: &EmptyGenerator,
                game_time: i64::try_from(self.now).unwrap(),
                entities: None,
            };
            self.chunks.tick(self.now, &ctx);
            self.storage.complete_all();
            for completion in self.sink.drain() {
                if let IoCompletion::ChunkLoaded { key, result, .. } = completion {
                    self.chunks.on_loaded(key.pos, result, self.now);
                }
            }
        }

        fn ready(&self, pos: ChunkPos) -> bool {
            self.chunks
                .holders
                .get(&pos)
                .is_some_and(ChunkHolder::is_ready)
        }

        fn refs(&self, pos: ChunkPos) -> u32 {
            self.chunks.holders.get(&pos).map_or(0, |h| h.refs)
        }

        /// Ticks until `pos` is `Ready` (load, then generation: two steps here).
        fn tick_until_ready(&mut self, pos: ChunkPos) -> u32 {
            let mut steps = 0;
            while !self.ready(pos) {
                assert!(steps < 10, "{pos:?} never loads");
                self.tick();
                steps += 1;
            }
            steps
        }
    }

    fn square(center: ChunkPos, radius: i32) -> Vec<ChunkPos> {
        ChunkManager::square_of(center, radius).collect()
    }

    /// A ticket references the 5×5 square around its chunk, counts 40 steps down once its
    /// centre is loaded and is released at the 41st; the square then unloads after the
    /// unload delay.
    #[test]
    fn ender_pearl_ticket_radius_2_timeout_40() {
        let mut h = Harness::new();
        let center = ChunkPos::new(30, -12);
        h.chunks.add_pearl_ticket(center);
        assert_eq!(
            h.chunks.pearl_ticket_left(center),
            Some(PEARL_TICKET_TIMEOUT)
        );
        let area = square(center, PEARL_TICKET_RADIUS);
        assert_eq!(area.len(), 25);
        assert!(area.iter().all(|&pos| h.refs(pos) == 1));
        assert_eq!(h.chunks.holders.len(), 25, "nothing outside the 5×5 square");

        // No count-down while the centre loads.
        assert_eq!(h.tick_until_ready(center), 2);
        assert_eq!(
            h.chunks.pearl_ticket_left(center),
            Some(PEARL_TICKET_TIMEOUT)
        );
        assert!(
            area.iter().all(|&pos| h.ready(pos)),
            "loaded with no player"
        );
        // Then one tick per step: 0 left after 40 counted steps, gone at the 41st.
        for _ in 0..40 {
            h.tick();
        }
        assert_eq!(h.chunks.pearl_ticket_left(center), Some(0));
        h.tick();
        assert_eq!(h.chunks.pearl_ticket_left(center), None);
        assert!(area.iter().all(|&pos| h.refs(pos) == 0));
        assert!(area.iter().all(|&pos| h.ready(pos)), "unloads are delayed");
        let delay = StorageTuning::default().chunk_unload_delay_ticks;
        for _ in 0..delay {
            h.tick();
        }
        assert!(h.chunks.holders.is_empty());
    }

    /// Asking again resets the timeout without a second reference; a pearl that changed chunk
    /// asks at its new chunk, and the old ticket runs out on its own.
    #[test]
    fn ticket_refreshed_on_chunk_change() {
        let mut h = Harness::new();
        let first = ChunkPos::new(0, 0);
        let second = ChunkPos::new(1, 0);
        h.chunks.add_pearl_ticket(first);
        h.tick_until_ready(first);
        for _ in 0..20 {
            h.tick();
        }
        assert_eq!(h.chunks.pearl_ticket_left(first), Some(20));
        h.chunks.add_pearl_ticket(first);
        assert_eq!(
            h.chunks.pearl_ticket_left(first),
            Some(PEARL_TICKET_TIMEOUT)
        );
        assert_eq!(h.refs(first), 1, "one ticket per chunk");
        for _ in 0..20 {
            h.tick();
        }

        // The pearl moved one chunk east.
        h.chunks.add_pearl_ticket(second);
        assert_eq!(
            h.chunks.pearl_ticket_left(second),
            Some(PEARL_TICKET_TIMEOUT)
        );
        // The overlap of the two squares holds two references.
        assert_eq!(h.refs(first), 2);
        assert_eq!(h.refs(ChunkPos::new(3, 0)), 1);
        assert_eq!(h.refs(ChunkPos::new(-2, 0)), 1);
        for _ in 0..21 {
            h.tick();
        }
        assert_eq!(h.chunks.pearl_ticket_left(first), None);
        assert_eq!(h.chunks.pearl_ticket_left(second), Some(19));
        assert_eq!(h.refs(ChunkPos::new(-2, 0)), 0);
        assert_eq!(h.refs(first), 1);
        assert!(h.ready(ChunkPos::new(3, 0)), "the new square loaded");
    }

    /// A pearl refreshing its ticket every 39 steps (its ticket timer) keeps its chunks loaded
    /// with no player anywhere; once it stops, they unload.
    #[test]
    fn pearl_keeps_chunk_loaded_without_player() {
        let mut h = Harness::new();
        let center = ChunkPos::new(-100, 250);
        let area = square(center, PEARL_TICKET_RADIUS);
        h.chunks.add_pearl_ticket(center);
        for step in 1..=400 {
            h.tick();
            if step % 39 == 0 {
                h.chunks.add_pearl_ticket(center);
            }
            assert!(h.chunks.pearl_ticket_left(center).is_some());
        }
        assert!(area.iter().all(|&pos| h.ready(pos)));
        let delay = StorageTuning::default().chunk_unload_delay_ticks;
        for _ in 0..=(41 + delay) {
            h.tick();
        }
        assert!(h.chunks.holders.is_empty());
    }

    /// `spectators_generate_chunks` off: an ignored player's square loads nothing and moving
    /// keeps none; no longer ignored, the square loads, and ignoring again releases it.
    #[test]
    fn an_ignored_player_loads_no_chunk() {
        let mut h = Harness::new();
        let first = ChunkPos::new(0, 0);
        h.chunks.add_player_with(1, first, h.now, true);
        h.tick();
        assert!(
            h.chunks.holders.is_empty(),
            "an ignored player loads nothing"
        );
        let second = ChunkPos::new(4, 0);
        h.chunks.move_player_with(1, second, h.now, true);
        h.tick();
        assert!(h.chunks.holders.is_empty());
        h.chunks.move_player_with(1, second, h.now, false);
        h.tick_until_ready(second);
        assert!(h.refs(second) > 0);
        h.chunks.move_player_with(1, second, h.now, true);
        assert_eq!(h.refs(second), 0, "ignored again, the refs go");
    }

    /// A position a player loads and a pearl ticket also wants stays loaded after the player
    /// leaves, until the ticket goes.
    #[test]
    fn player_and_pearl_share_positions() {
        let mut h = Harness::new();
        h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
        h.tick();
        let center = ChunkPos::new(4, 0);
        h.chunks.add_pearl_ticket(center);
        assert_eq!(h.refs(center), 2);
        h.chunks.remove_player(1, h.now);
        let delay = StorageTuning::default().chunk_unload_delay_ticks;
        for _ in 0..=delay {
            h.tick();
            h.chunks.add_pearl_ticket(center);
        }
        assert!(
            square(center, PEARL_TICKET_RADIUS)
                .iter()
                .all(|&pos| h.ready(pos))
        );
        assert!(
            !h.ready(ChunkPos::new(0, 0)),
            "the player's other chunks unloaded"
        );
    }

    /// M12 Q2: a probe reads a chunk storage has without keeping it, and never generates a
    /// missing one; either way the chunk counts as read afterwards.
    #[test]
    fn probes_read_without_generating() {
        let mut h = Harness::new();
        let pos = ChunkPos::new(30, 30);
        assert!(!h.chunks.probe(pos));
        h.tick();
        assert!(
            !h.chunks.holders.contains_key(&pos),
            "dropped after the read"
        );
        assert!(h.chunks.probe(pos));
        assert_eq!(h.chunks.loaded_count(), 0);
    }

    /// M12 Q3: a stored `portal` ticket comes back with its ticks left, loads its square,
    /// is saved with what is left and expires when they run out.
    #[test]
    fn stored_portal_tickets_come_back() {
        let mut h = Harness::new();
        let center = ChunkPos::new(-7, 3);
        h.chunks.restore_portal_ticket(center, 50);
        assert_eq!(h.chunks.portal_ticket_left(center), Some(50));
        assert_eq!(
            h.chunks.stored_portal_tickets(),
            vec![plank_ports::StoredPortalTicket {
                chunk: center,
                ticks_left: 50
            }]
        );
        h.tick_until_ready(center);
        assert!(h.ready(ChunkPos::new(-4, 6)));
        for _ in 0..60 {
            h.tick();
        }
        assert!(h.chunks.stored_portal_tickets().is_empty());
    }

    /// `/forceload`: a forced chunk stays loaded with no player and no timeout, is saved, comes
    /// back in a fresh manager, and unloads after the delay once removed.
    #[test]
    fn forced_chunks_stay_loaded_and_round_trip() {
        let mut h = Harness::new();
        let center = ChunkPos::new(12, -9);
        assert!(h.chunks.set_chunk_forced(center, true, h.now));
        assert!(
            !h.chunks.set_chunk_forced(center, true, h.now),
            "already forced"
        );
        assert!(h.chunks.is_forced_chunk(center));
        assert_eq!(h.chunks.forced_chunk_centres(), vec![center]);
        assert_eq!(h.chunks.stored_forced_chunks(), vec![center]);
        h.tick_until_ready(center);
        for _ in 0..200 {
            h.tick();
        }
        assert!(h.ready(center), "no timeout unloads it");

        let mut restored = Harness::new();
        for pos in h.chunks.stored_forced_chunks() {
            restored.chunks.restore_forced_chunk(pos);
        }
        restored.tick_until_ready(center);
        assert!(restored.ready(center));

        assert!(h.chunks.set_chunk_forced(center, false, h.now));
        assert!(!h.chunks.is_forced_chunk(center));
        let delay = StorageTuning::default().chunk_unload_delay_ticks;
        for _ in 0..=delay {
            h.tick();
        }
        assert!(!h.ready(center), "removed, then unloaded after the delay");
    }

    /// M12 Q2: a `portal` ticket loads its 7×7 square, simulates its centre and the ring
    /// around it, and is released after 300 steps.
    #[test]
    fn portal_tickets_hold_their_square() {
        let mut h = Harness::new();
        let center = ChunkPos::new(40, 0);
        h.chunks.add_portal_ticket(center);
        h.tick_until_ready(center);
        h.tick();
        for pos in square(center, 3) {
            assert!(h.ready(pos), "{pos:?}");
        }
        assert!(h.chunks.portal_ticket_left(center).is_some());
        for _ in 0..301 {
            h.tick();
        }
        assert_eq!(h.chunks.portal_ticket_left(center), None);
        assert_eq!(h.refs(center), 0);
    }
}
