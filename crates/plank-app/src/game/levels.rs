//! The loaded levels (M12): one [`World`] per level stem the world stores, in vanilla's level
//! order (overworld, nether, end), ticked one after the other on the game thread (decision D1).
//!
//! The game works on one level at a time, the way vanilla hands a `ServerLevel` to the code
//! that runs in it. That level's [`World`], its [`BlockChanges`] (the rules' context with the
//! outbox, the scheduled ticks and the block-entity and entity stores, and the changed blocks
//! waiting for the broadcast) and its entity bookkeeping ([`Entities`]) are the server state's
//! `world`, `block_changes` and `entities` fields; every other loaded level waits in
//! [`Levels`]. [`ServerState::enter_level`] swaps the level worked on. Outside the per-level
//! part of a tick and outside a player's packet, the overworld is the level worked on, so a
//! world that only has the overworld never swaps anything.
//!
//! What the levels share moves with the level worked on: the shared level values (seed,
//! spawn and game rules: entering a level applies the worked level's shared
//! values to it, and a save applies the current level's to every level), the tick
//! rate view, the rules' game-rule snapshot, the crossbow sound flags, the statistics port and
//! the block-change acknowledgements waiting for the end of the tick. Game time, clocks,
//! weather and difficulty stay with their level: each level ticks its own. The entity id allocator
//! is one handle shared by every level's context, and so are the world-generation features
//! gameplay grows.
//!
//! Players stay in one map, each with its level ([`Player::level`]). While the game works on a
//! level for a tick phase or for a player's world packet, the players of the other levels wait
//! aside ([`ServerState::park_players`]), so everything that walks the players sees only the
//! level's own; global work (chat, the tab list, commands, saves, the join and quit paths) sees
//! everyone.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use bytes::Bytes;
use plank_game::entity::{Entity, EntityRef};
use plank_ports::{ConnectionId, LevelId};
use plank_protocol::{Encode, Packet, encode_packet};
use rustc_hash::{FxHashMap, FxHashSet};
use tracing::warn;
use uuid::Uuid;

use super::ServerState;
use super::block_world::BlockChanges;
use super::entities::Entities;
use super::player::Player;
use super::world::World;

/// Runs `f` on a player taken out of the map `players` of `owner`, then puts them back. A
/// panic in `f` goes on only once they are back, so the recovery or the shutdown that follows
/// still finds them and saves them.
pub(in crate::game) fn holding_player<S, R>(
    owner: &mut S,
    players: impl for<'a> FnOnce(&'a mut S) -> &'a mut FxHashMap<ConnectionId, Player>,
    connection: ConnectionId,
    mut player: Player,
    f: impl FnOnce(&mut S, &mut Player) -> R,
) -> R {
    let result = catch_unwind(AssertUnwindSafe(|| f(owner, &mut player)));
    players(owner).insert(connection, player);
    result.unwrap_or_else(|payload| resume_unwind(payload))
}

/// A loaded level the game is not working on.
pub(crate) struct ParkedLevel {
    world: World,
    changes: BlockChanges,
    entities: Entities,
}

/// The loaded levels other than the one the game works on, and the players set aside while
/// the game works on one level.
#[derive(Default)]
pub(crate) struct Levels {
    parked: BTreeMap<LevelId, ParkedLevel>,
    /// The players of the other levels while players are parked.
    pub(in crate::game) away: FxHashMap<ConnectionId, Player>,
    /// Level changes and respawns asked for while players were parked (M12,
    /// `player::dimension`).
    pub(in crate::game) queued: Vec<super::player::QueuedLevelWork>,
    /// The portal journeys waiting for their destination (M12 Q2, `game::portal`).
    pub(in crate::game) journeys: super::portal::Journeys,
}

impl Levels {
    /// Whether the player `uuid` is set aside: in another level than the one worked on.
    pub(in crate::game) fn is_away(&self, uuid: u128) -> bool {
        self.away
            .values()
            .any(|player| player.uuid().as_u128() == uuid)
    }

    /// [`Self::is_away`] by the player's entity id.
    pub(in crate::game) fn is_away_entity(&self, id: i32) -> bool {
        self.away.values().any(|player| player.entity_id() == id)
    }
}

impl ServerState {
    /// Loads `world` beside the levels already loaded. Its rules' context shares the entity
    /// id allocator, the gameplay features and the plugin hooks with the others; its randoms are seeded from
    /// the clock, like vanilla's.
    pub(crate) fn add_level(&mut self, world: World) {
        let level = world.level;
        if self.has_level(level) {
            warn!("Level {level:?} is already loaded; ignoring the second copy");
            return;
        }
        let mut changes =
            BlockChanges::new(self.settings.max_chained_neighbor_updates, super::now_ms());
        let shared = &self.block_changes.context;
        changes.context.entity_ids = shared.entity_ids.clone();
        changes.context.features = std::sync::Arc::clone(&shared.features);
        changes.context.hooks = std::sync::Arc::clone(&shared.hooks);
        self.levels.parked.insert(
            level,
            ParkedLevel {
                world,
                changes,
                entities: Entities::default(),
            },
        );
    }

    /// Runs `f` on the raid runtimes of the parked level `level`.
    pub(in crate::game) fn with_parked_raids(
        &mut self,
        level: LevelId,
        f: impl FnOnce(&mut plank_game::village::raid::RaidRuntimes),
    ) {
        if let Some(parked) = self.levels.parked.get_mut(&level) {
            f(&mut parked.changes.context.raids);
        }
    }

    /// The loaded levels in vanilla's order.
    pub(crate) fn level_ids(&self) -> Vec<LevelId> {
        let mut ids: Vec<LevelId> = self.levels.parked.keys().copied().collect();
        ids.push(self.world.level);
        ids.sort_unstable();
        ids
    }

    /// `MinecraftServer.findRespawnDimension`: the level the world spawn is in, or the
    /// overworld when that level is not loaded.
    pub(crate) fn spawn_level(&self) -> LevelId {
        let level = self.world.level_state.spawn().level;
        if self.has_level(level) {
            level
        } else {
            LevelId::OVERWORLD
        }
    }

    /// Whether an entity reference names a placed player or a stored record, in any level.
    pub(crate) fn is_loaded_anywhere(&self, entity: EntityRef) -> bool {
        match entity {
            EntityRef::Player(id) => self.connection_in_any_level(id).is_some(),
            EntityRef::Stored(id) => self.stored_in_any_level(id).is_some(),
        }
    }

    /// The connection of the player with entity id `id`, in any level.
    pub(crate) fn connection_in_any_level(&self, id: i32) -> Option<ConnectionId> {
        self.players
            .iter()
            .chain(self.levels.away.iter())
            .find(|(_, player)| player.entity_id() == id)
            .map(|(connection, _)| *connection)
    }

    /// The dispensed equipment waiting in the loaded level `level` other than the one worked
    /// on: its next tick applies it.
    pub(in crate::game) fn parked_equipment_updates(
        &mut self,
        level: LevelId,
    ) -> Option<&mut Vec<plank_game::world::PlayerEquipmentUpdate>> {
        let parked = self.levels.parked.get_mut(&level)?;
        Some(&mut parked.changes.context.player_equipment_updates)
    }

    /// The stored record `id` of whichever loaded level has it.
    pub(crate) fn stored_in_any_level(&self, id: i32) -> Option<&Entity> {
        self.block_changes.context.entities.get(id).or_else(|| {
            self.levels
                .parked
                .values()
                .find_map(|parked| parked.changes.context.entities.get(id))
        })
    }

    /// The entity store of every loaded level, the one worked on first.
    pub(crate) fn entity_stores(
        &self,
    ) -> impl Iterator<Item = (LevelId, &plank_game::entity::store::EntityStore)> {
        std::iter::once((self.world.level, &self.block_changes.context.entities)).chain(
            self.levels
                .parked
                .iter()
                .map(|(level, parked)| (*level, &parked.changes.context.entities)),
        )
    }

    /// Whether `level` is loaded.
    pub(crate) fn has_level(&self, level: LevelId) -> bool {
        self.world.level == level || self.levels.parked.contains_key(&level)
    }

    /// The loaded level `level`, worked on or not.
    pub(crate) fn level_world(&self, level: LevelId) -> Option<&World> {
        if self.world.level == level {
            Some(&self.world)
        } else {
            self.levels.parked.get(&level).map(|parked| &parked.world)
        }
    }

    /// The loaded level `level`, worked on or not.
    pub(crate) fn level_world_mut(&mut self, level: LevelId) -> Option<&mut World> {
        if self.world.level == level {
            Some(&mut self.world)
        } else {
            self.levels
                .parked
                .get_mut(&level)
                .map(|parked| &mut parked.world)
        }
    }

    /// The level state of `level`, worked on or not.
    pub(crate) fn level_state(&self, level: LevelId) -> Option<&super::level::LevelState> {
        self.level_world(level).map(|world| &world.level_state)
    }

    /// The level state of `level`, worked on or not, to change.
    pub(crate) fn level_state_mut(
        &mut self,
        level: LevelId,
    ) -> Option<&mut super::level::LevelState> {
        self.level_world_mut(level)
            .map(|world| &mut world.level_state)
    }

    /// Applies the shared level values of the level worked on to every loaded level, so a
    /// change made in one level (a game rule, the spawn) is the value the
    /// other levels tick and save with. Called before the levels tick and before they save.
    pub(crate) fn sync_shared_level_state(&mut self) {
        if self.levels.parked.is_empty() {
            return;
        }
        let shared = self.world.level_state.shared();
        for world in self.worlds_mut() {
            world.level_state.apply_shared(&shared);
        }
    }

    /// Every loaded level in vanilla's order, worked on or not.
    pub(crate) fn worlds_mut(&mut self) -> Vec<&mut World> {
        let mut worlds: Vec<&mut World> = self
            .levels
            .parked
            .values_mut()
            .map(|parked| &mut parked.world)
            .collect();
        worlds.push(&mut self.world);
        worlds.sort_unstable_by_key(|world| world.level);
        worlds
    }

    /// Every loaded level in vanilla's order, worked on or not, with its entity store (for
    /// saving its chunks' entities).
    pub(crate) fn worlds_with_entities_mut(
        &mut self,
    ) -> Vec<(&mut World, &plank_game::entity::store::EntityStore)> {
        let mut worlds: Vec<(&mut World, &plank_game::entity::store::EntityStore)> = self
            .levels
            .parked
            .values_mut()
            .map(|parked| (&mut parked.world, &parked.changes.context.entities))
            .collect();
        worlds.push((&mut self.world, &self.block_changes.context.entities));
        worlds.sort_unstable_by_key(|(world, _)| world.level);
        worlds
    }

    /// The loaded level `level`, worked on or not, with its entity store.
    pub(crate) fn level_store(
        &self,
        level: LevelId,
    ) -> Option<(&World, &plank_game::entity::store::EntityStore)> {
        if self.world.level == level {
            return Some((&self.world, &self.block_changes.context.entities));
        }
        self.levels
            .parked
            .get(&level)
            .map(|parked| (&parked.world, &parked.changes.context.entities))
    }

    /// Every loaded level in vanilla's order, worked on or not, with its entity store.
    pub(crate) fn level_stores(&self) -> Vec<(&World, &plank_game::entity::store::EntityStore)> {
        let mut levels: Vec<(&World, &plank_game::entity::store::EntityStore)> = self
            .levels
            .parked
            .values()
            .map(|parked| (&parked.world, &parked.changes.context.entities))
            .collect();
        levels.push((&self.world, &self.block_changes.context.entities));
        levels.sort_unstable_by_key(|(world, _)| world.level);
        levels
    }

    /// Every loaded level's block-change state, worked on or not.
    pub(crate) fn all_block_changes_mut(&mut self) -> Vec<&mut BlockChanges> {
        let mut all: Vec<&mut BlockChanges> = self
            .levels
            .parked
            .values_mut()
            .map(|parked| &mut parked.changes)
            .collect();
        all.push(&mut self.block_changes);
        all
    }

    /// The player object holding leashes is gone or can no longer interact with its level
    /// (quit, death, respawn, end credits): the mobs and vehicles it held in any
    /// level drop their leads at their next leash tick (`Leashable.tickLeash`).
    pub(crate) fn leash_holder_gone(&mut self, uuid: Uuid) {
        let gone = FxHashSet::from_iter([uuid.as_u128()]);
        for changes in self.all_block_changes_mut() {
            plank_game::entity::mob::leash::holders_gone(&mut changes.context.entities, &gone);
        }
    }

    /// The player `uuid` became a spectator or left spectator: the leashes it holds in any
    /// level are cut at their next leash tick, unless it left spectator before that tick.
    pub(crate) fn leash_holder_spectator(&mut self, uuid: Uuid, spectator: bool) {
        for changes in self.all_block_changes_mut() {
            plank_game::entity::mob::leash::holder_spectator(
                &mut changes.context.entities,
                uuid.as_u128(),
                spectator,
            );
        }
    }

    /// `/save-on` and `/save-off` (vanilla's `noSave` of every level): whether any level's
    /// chunk autosave changed.
    pub(crate) fn set_autosave(&mut self, on: bool) -> bool {
        let mut changed = false;
        for world in self.worlds_mut() {
            changed |= world.chunks.set_autosave(on);
        }
        changed
    }

    /// The world UUID of `level`, stamped on the players saved in it.
    pub(crate) fn world_uuid_of(&self, level: LevelId) -> Option<Uuid> {
        self.level_world(level).and_then(|world| world.uuid)
    }

    /// Makes `level` the level the game works on (see the module documentation); `false`
    /// when it is not loaded. Players must not be parked.
    pub(crate) fn enter_level(&mut self, level: LevelId) -> bool {
        if self.world.level == level {
            return true;
        }
        debug_assert!(
            self.levels.away.is_empty(),
            "the level changes while players are parked"
        );
        let Some(mut incoming) = self.levels.parked.remove(&level) else {
            return false;
        };
        // What the levels share moves to the level worked on; each level keeps its own
        // game time, clocks, weather and difficulty (Paper keeps the difficulty per
        // level too, in its `level_overrides`).
        let shared = self.world.level_state.shared();
        incoming.world.level_state.apply_shared(&shared);
        std::mem::swap(&mut self.world.ticking, &mut incoming.world.ticking);
        self.block_changes.hand_over_shared(&mut incoming.changes);
        let outgoing = ParkedLevel {
            world: std::mem::replace(&mut self.world, incoming.world),
            changes: std::mem::replace(&mut self.block_changes, incoming.changes),
            entities: std::mem::replace(&mut self.entities, incoming.entities),
        };
        self.levels.parked.insert(outgoing.world.level, outgoing);
        self.tracking.set_level(level);
        true
    }

    /// Sets aside the players of the other levels (see the module documentation). Nothing to
    /// do while only one level is loaded.
    pub(crate) fn park_players(&mut self) {
        if self.levels.parked.is_empty() {
            return;
        }
        let level = self.world.level;
        let away: Vec<ConnectionId> = self
            .players
            .iter()
            .filter(|(_, player)| player.level() != level)
            .map(|(connection, _)| *connection)
            .collect();
        for connection in away {
            if let Some(player) = self.players.remove(&connection) {
                self.levels.away.insert(connection, player);
            }
        }
    }

    /// Brings the parked players back.
    pub(crate) fn unpark_players(&mut self) {
        if !self.levels.away.is_empty() {
            self.players.extend(self.levels.away.drain());
        }
    }

    /// After a caught panic: brings every parked player back and returns to the overworld,
    /// the level worked on between messages and between the levels' ticks. The panic unwound
    /// past [`Self::in_level`] (or a command's level switch) before either happened, and the
    /// saves, the kicks and the next tick must see everyone.
    pub(crate) fn restore_levels_after_panic(&mut self) {
        self.unpark_players();
        self.enter_level(LevelId::OVERWORLD);
    }

    /// Whether a player of the other levels is set aside right now.
    pub(crate) fn players_parked(&self) -> bool {
        !self.levels.away.is_empty()
    }

    /// Runs `f` while the game works on `level` (with the players of the other levels set
    /// aside when `park`), then goes back to the level worked on before. `None` when `level`
    /// is not loaded, or when players are already parked for another level.
    pub(crate) fn in_level<R>(
        &mut self,
        level: LevelId,
        park: bool,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        if self.players_parked() {
            // Already working on a level with its players only: nested work stays there.
            return (self.world.level == level).then(|| f(self));
        }
        let previous = self.world.level;
        if !self.enter_level(level) {
            return None;
        }
        if park {
            self.park_players();
        }
        let result = f(self);
        self.unpark_players();
        self.enter_level(previous);
        Some(result)
    }

    /// Whether a player is in `level` (parked players included).
    pub(crate) fn has_players_in(&self, level: LevelId) -> bool {
        self.players
            .values()
            .chain(self.levels.away.values())
            .any(|player| player.level() == level)
    }

    /// The level of the player on `connection` (parked players included).
    pub(crate) fn player_level(&self, connection: ConnectionId) -> Option<LevelId> {
        self.players
            .get(&connection)
            .or_else(|| self.levels.away.get(&connection))
            .map(Player::level)
    }

    /// Whether the player on `connection` is parked (in another level than the one worked on).
    pub(crate) fn is_parked(&self, connection: ConnectionId) -> bool {
        self.levels.away.contains_key(&connection)
    }

    /// Whether `connection` is a placed player (parked players included).
    pub(crate) fn is_placed(&self, connection: ConnectionId) -> bool {
        self.players.contains_key(&connection) || self.levels.away.contains_key(&connection)
    }

    /// Encodes `packet` once and queues it for every player of `level`, in connection order
    /// (vanilla's `PlayerList.broadcastAll(packet, dimension)`).
    pub(crate) fn send_to_level<P: Packet + Encode>(&mut self, level: LevelId, packet: &P) {
        let bytes = match encode_packet(packet) {
            Ok(bytes) => Bytes::from(bytes),
            Err(e) => {
                warn!("failed to encode {}: {e}", P::NAME);
                return;
            }
        };
        let mut players: Vec<&mut Player> = self
            .players
            .values_mut()
            .filter(|player| player.level() == level)
            .chain(
                self.levels
                    .away
                    .values_mut()
                    .filter(|player| player.level() == level),
            )
            .collect();
        players.sort_unstable_by_key(|player| player.connection_id());
        for player in players {
            player.send_bytes(&bytes);
        }
    }

    /// Tells the players of `level` about a border change (vanilla's `BorderChangeListener`
    /// in `PlayerList`).
    pub(crate) fn broadcast_border(
        &mut self,
        level: LevelId,
        change: plank_game::world::border::BorderChange,
    ) {
        use plank_game::world::border::BorderChange;
        use plank_protocol::packets::play::{
            SetBorderCenter, SetBorderLerpSize, SetBorderSize, SetBorderWarningDelay,
            SetBorderWarningDistance,
        };
        use plank_protocol::types::VarInt;

        let Some(border) = self.level_world(level).map(World::border) else {
            return;
        };
        match change {
            BorderChange::Center => self.send_to_level(
                level,
                &SetBorderCenter {
                    center_x: border.center_x(),
                    center_z: border.center_z(),
                },
            ),
            // The client is given the target, which for a still border is its size.
            BorderChange::Size => self.send_to_level(
                level,
                &SetBorderSize {
                    size: border.lerp_target(),
                },
            ),
            BorderChange::Lerp => self.send_to_level(
                level,
                &SetBorderLerpSize {
                    old_size: border.size(),
                    new_size: border.lerp_target(),
                    lerp_time: plank_protocol::types::VarLong(border.lerp_time()),
                },
            ),
            BorderChange::WarningTime => self.send_to_level(
                level,
                &SetBorderWarningDelay {
                    warning_delay: VarInt(border.warning_time()),
                },
            ),
            BorderChange::WarningBlocks => self.send_to_level(
                level,
                &SetBorderWarningDistance {
                    warning_blocks: VarInt(border.warning_blocks()),
                },
            ),
        }
    }

    /// Queues `packet` for every player of every level, parked or not, in connection order
    /// (server-wide messages such as death messages), keeping only the players `keep`
    /// accepts (team visibility).
    pub(crate) fn send_to_everyone_if<P: Packet + Encode>(
        &mut self,
        packet: &P,
        mut keep: impl FnMut(&Player) -> bool,
    ) {
        let bytes = match encode_packet(packet) {
            Ok(bytes) => Bytes::from(bytes),
            Err(e) => {
                warn!("failed to encode {}: {e}", P::NAME);
                return;
            }
        };
        let mut everyone: Vec<&mut Player> = self
            .players
            .values_mut()
            .chain(self.levels.away.values_mut())
            .collect();
        everyone.sort_unstable_by_key(|player| player.connection_id());
        for player in everyone {
            if keep(player) {
                player.send_bytes(&bytes);
            }
        }
    }
}
