//! Tickets: which positions players need (R70) and the load queue that serves them (R73).
//!
//! Each player holds a ticket on every position of a square of radius `server_vd + 2` around
//! their chunk (625 chunks at view distance 10). The client's view distance has no effect:
//! like vanilla, the server loads the whole area so every chunk the player may be sent has
//! loaded neighbours (R71, R72).

use std::collections::VecDeque;

use plank_ports::{ConnectionId, WorldStorage};
use plank_types::ChunkPos;

use super::{ChunkHolder, ChunkManager, HolderState, PlayerTickets, Scheduled};

impl ChunkManager {
    /// Whether `pos` lies in the loaded square around `center`.
    fn in_square(&self, center: ChunkPos, pos: ChunkPos) -> bool {
        (pos.x - center.x).abs() <= self.radius && (pos.z - center.z).abs() <= self.radius
    }

    /// Every position of the loaded square around `center`.
    fn square(&self, center: ChunkPos) -> impl Iterator<Item = ChunkPos> + use<> {
        let r = self.radius;
        (center.x - r..=center.x + r)
            .flat_map(move |x| (center.z - r..=center.z + r).map(move |z| ChunkPos::new(x, z)))
    }

    /// A player entered the level with their chunk at `center`.
    pub fn add_player(&mut self, id: ConnectionId, center: ChunkPos, now: u64) {
        if self.players.contains_key(&id) {
            self.move_player(id, center, now);
            return;
        }
        for pos in self.square(center) {
            self.add_ref(pos);
        }
        self.players.insert(
            id,
            PlayerTickets {
                center,
                queue: VecDeque::new(),
                in_flight: 0,
            },
        );
        self.rebuild_queue(id);
    }

    /// A player's chunk changed: tickets move by the difference of the two squares.
    pub fn move_player(&mut self, id: ConnectionId, center: ChunkPos, now: u64) {
        let Some(old) = self.players.get(&id).map(|p| p.center) else {
            return;
        };
        if old == center {
            return;
        }
        // Add before removing, so a position in both squares never drops to zero refs.
        for pos in self.square(center) {
            if !self.in_square(old, pos) {
                self.add_ref(pos);
            }
        }
        for pos in self.square(old) {
            if !self.in_square(center, pos) {
                self.remove_ref(pos, now);
            }
        }
        if let Some(player) = self.players.get_mut(&id) {
            player.center = center;
        }
        self.rebuild_queue(id);
    }

    /// A player left. Their loads still in flight stay counted globally until their
    /// completions arrive (the holder lives until then, R73).
    pub fn remove_player(&mut self, id: ConnectionId, now: u64) {
        let Some(player) = self.players.remove(&id) else {
            return;
        };
        for pos in self.square(player.center) {
            self.remove_ref(pos, now);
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
                due: now.saturating_add(self.tuning.chunk_unload_delay_ticks),
                pos,
                epoch: holder.unload_epoch,
            };
            self.unloads.push_back(entry);
        }
    }

    /// Rebuilds a player's load queue: the `Queued` positions of their square, nearest first
    /// by `(d², x, z)`.
    fn rebuild_queue(&mut self, id: ConnectionId) {
        let Some(center) = self.players.get(&id).map(|p| p.center) else {
            return;
        };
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
    /// per-player cap and the global `max_in_flight_chunk_loads` (R73). Returns how many
    /// loads were issued.
    pub(super) fn issue_loads(&mut self, storage: &dyn WorldStorage) -> u32 {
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
                    storage.load_chunk(plank_ports::ChunkKey::new(self.level, pos));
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
