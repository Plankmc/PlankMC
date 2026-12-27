//! Ender pearls that belong to a player (M10b design B22; PJ §1.8; X1 S6): saving the player
//! writes `ender_pearls` (each the whole entity compound with `Pos`, `Motion`, `Owner`,
//! `LeftOwner` and Paper's keys, plus its `ender_pearl_dimension`), whichever level each is in;
//! quitting removes them from their levels (`UNLOADED_WITH_PLAYER`, their `remove_entities`
//! before the player's); joining re-adds each to its own level at the same `Pos` and `Motion`
//! with an `ender_pearl` ticket each; a live
//! pearl's ticket request reaches the chunk manager (`chunks/tickets.rs`).
//!
//! A player's pearls are the live `minecraft:ender_pearl` records of the entity stores whose
//! `Owner` is the player's UUID, in entity id order. Vanilla's per-player pearl set holds
//! exactly those (a pearl registers with its owner when its owner is set, at the throw and when
//! it loads with a chunk while the owner is online, and leaves the set when it is removed for
//! any reason but leaving with the player), so Plank finds them in the store when it needs
//! them instead of keeping the set.
//!
//! The quit path saves then removes them ([`ServerState::save_pearls`],
//! [`ServerState::remove_pearls`]) before the player leaves; the rolling and shutdown saves
//! save them first; the join re-adds them once the player is placed
//! ([`ServerState::load_pearls`]); the save document gets them from [`write_pearls`].
//!
//! `ender_pearl_dimension` is written inside each pearl's compound, as vanilla's
//! `ServerPlayer.saveEnderPearls` does; a saved pearl with no dimension is skipped silently,
//! one of a level Plank does not run (or whose UUID is in use, or that cannot be read) is
//! skipped with vanilla's warning.

use plank_game::entity::events::EntityEvent;
use plank_game::entity::nbt::{self as entity_nbt, Decoded};
use plank_game::entity::projectile::ProjectileKind;
use plank_game::entity::projectile::pearl;
use plank_game::entity::store::Visibility;
use plank_game::entity::{Entity, EntityKind, RemovalReason};
use plank_game::fire::portal::process::PLAYER_DELAY;
use plank_game::living::damage::DamageSource;
use plank_nbt::{Compound, Tag};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::relative;
use plank_types::{ChunkPos, Vec3};
use tracing::warn;

use super::super::ServerState;
use super::{AfterTransition, LevelTransition};

/// The player file's list of pearls.
pub(in crate::game) const ENDER_PEARLS_KEY: &str = "ender_pearls";
/// The level of a saved pearl, inside its compound.
pub(in crate::game) const ENDER_PEARL_DIMENSION_KEY: &str = "ender_pearl_dimension";

/// The pearls a player owns (B22), as last taken for a save.
#[derive(Debug, Clone, Default, PartialEq)]
pub(in crate::game) struct PlayerPearls {
    /// The saved compounds of the player's live pearls at the last
    /// [`ServerState::save_pearls`] (each with its `ender_pearl_dimension`); `None` before the
    /// first one.
    pub(in crate::game) saved: Option<Vec<Compound>>,
}

/// Writes the player's pearls into its save document `doc`: the `ender_pearls` list when the
/// player has pearls; otherwise the key is removed (vanilla writes it only for a non-empty
/// set, so a stored list never comes back once its pearls are gone).
pub(in crate::game) fn write_pearls(pearls: &PlayerPearls, doc: &mut Compound) {
    match pearls.saved.as_deref() {
        Some(list) if !list.is_empty() => {
            doc.insert(
                ENDER_PEARLS_KEY,
                Tag::List(list.iter().cloned().map(Tag::Compound).collect()),
            );
        }
        _ => {
            doc.remove(ENDER_PEARLS_KEY);
        }
    }
}

/// Whether `entity` is a live ender pearl owned by `owner`.
fn is_pearl_of(entity: &Entity, owner: u128) -> bool {
    entity.base.is_alive()
        && matches!(
            &entity.kind,
            EntityKind::Projectile(projectile)
                if projectile.common.owner == Some(owner)
                    && matches!(projectile.kind, ProjectileKind::EnderPearl(_))
        )
}

impl ServerState {
    /// The entity ids of the live ender pearls `owner` owns in the level worked on, ascending.
    fn pearl_ids(&self, owner: u128) -> Vec<i32> {
        let mut ids: Vec<i32> = self
            .block_changes
            .context
            .entities
            .iter()
            .filter(|entity| is_pearl_of(entity, owner))
            .map(Entity::id)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// The saved form of `owner`'s live pearls in every level (`saveEnderPearls`), taking
    /// nothing.
    pub(in crate::game) fn live_pearls(&self, owner: u128) -> Vec<Compound> {
        let mut pearls: Vec<(i32, Compound)> = Vec::new();
        for (world, store) in self.level_stores() {
            for entity in store.iter().filter(|entity| is_pearl_of(entity, owner)) {
                if let Some(mut compound) = entity_nbt::encode(entity) {
                    compound.insert(ENDER_PEARL_DIMENSION_KEY, world.name());
                    pearls.push((entity.id(), compound));
                }
            }
        }
        pearls.sort_unstable_by_key(|(id, _)| *id);
        pearls.into_iter().map(|(_, compound)| compound).collect()
    }

    /// Takes the saved form of `connection`'s live pearls, in every level, for the next save:
    /// each pearl's disk compound with its `ender_pearl_dimension` (`saveEnderPearls`).
    pub(in crate::game) fn save_pearls(&mut self, connection: ConnectionId) {
        let Some(owner) = self.players.get(&connection).map(|p| p.uuid().as_u128()) else {
            return;
        };
        let saved = self.live_pearls(owner);
        if let Some(player) = self.players.get_mut(&connection) {
            player.pearls.saved = Some(saved);
        }
    }

    /// `connection` quits: their pearls leave their levels (`UNLOADED_WITH_PLAYER`); viewers get
    /// their `remove_entities` at once (before the player's), and the chunks' disk form no
    /// longer holds them. Their tickets stay until they time out.
    pub(in crate::game) fn remove_pearls(&mut self, connection: ConnectionId) {
        let Some(owner) = self.players.get(&connection).map(|p| p.uuid().as_u128()) else {
            return;
        };
        for level in self.level_ids() {
            if level == self.world.level {
                self.remove_level_pearls(owner);
            } else {
                self.in_level(level, true, |state| state.remove_level_pearls(owner));
            }
        }
    }

    /// [`ServerState::remove_pearls`] in the level worked on.
    fn remove_level_pearls(&mut self, owner: u128) {
        let ids = self.pearl_ids(owner);
        if ids.is_empty() {
            return;
        }
        let reason = RemovalReason::UnloadedWithPlayer;
        let context = &mut self.block_changes.context;
        for id in ids {
            let visible = context
                .entities
                .visibility(id)
                .is_some_and(Visibility::is_loaded);
            if context.entities.remove(id, reason).is_some() && visible {
                context
                    .events
                    .entities
                    .push(EntityEvent::Removed { id, reason });
            }
        }
        self.drain_entity_events();
    }

    /// `connection` joined: the pearls of their document come back at the same position and
    /// motion (`loadAndSpawnEnderPearls`), each with an `ender_pearl` ticket at its chunk; the
    /// pearls taken for the next save are the live ones.
    pub(in crate::game) fn load_pearls(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let stored: Vec<Compound> = player
            .raw
            .as_deref()
            .and_then(|raw| raw.list(ENDER_PEARLS_KEY))
            .unwrap_or_default()
            .iter()
            .filter_map(|tag| match tag {
                Tag::Compound(compound) => Some(compound.clone()),
                _ => None,
            })
            .collect();
        // Paper's join with pearls: the owner's equipment reaches the players near it before
        // its own add (and, being sent, is not sent again after the pairing).
        if !stored.is_empty() {
            self.detect_equipment_updates(connection);
        }
        for compound in stored {
            self.load_pearl(compound);
        }
        self.save_pearls(connection);
    }

    /// One saved pearl of a joining player, into its own level (`loadAndSpawnEnderPearl`).
    fn load_pearl(&mut self, mut compound: Compound) {
        let Some(Tag::String(dimension)) = compound.remove(ENDER_PEARL_DIMENSION_KEY) else {
            return;
        };
        let level = self
            .level_stores()
            .into_iter()
            .find(|(world, _)| world.name() == plank_data::registry::full_name(&dimension))
            .map(|(world, _)| world.level);
        match level {
            Some(level) if level == self.world.level => self.spawn_pearl(&compound, false),
            // Another level: only its own players see the pearl appear.
            Some(level) => {
                self.in_level(level, true, |state| state.spawn_pearl(&compound, true));
            }
            None => warn!(
                "Trying to load ender pearl without level ({dimension}) being loaded, skipping"
            ),
        }
    }

    /// Adds a saved pearl to the level worked on, with its ticket.
    fn spawn_pearl(&mut self, compound: &Compound, elsewhere: bool) {
        let dimension = self.world.name();
        let record = match entity_nbt::decode(compound) {
            Decoded::Record(record) if !self.uuid_in_use(record.base.uuid) => record,
            _ => {
                warn!("Failed to spawn player ender pearl in level ({dimension}), skipping");
                return;
            }
        };
        let chunk = record.base.block_pos().chunk();
        if elsewhere {
            self.add_store_entity(*record);
        } else {
            self.add_store_entity_after_players(*record);
        }
        self.world.chunks.add_pearl_ticket(chunk);
    }

    /// Syncs Paper's ender-pearl keep-alive tickets with the store's live pearls (Paper's
    /// default behaviour): every live pearl, ownerless included, holds a level-31 ticket on
    /// its chunk while it exists, so it keeps ticking after the players leave; the ticket
    /// goes with the pearl. Called at step 5b, before the ticking levels are recomputed.
    pub(in crate::game) fn sync_pearl_tickers(&mut self) {
        let mut centres: Vec<ChunkPos> = Vec::new();
        for entity in self.block_changes.context.entities.iter() {
            if entity.base.is_alive()
                && matches!(&entity.kind, EntityKind::Projectile(p)
                    if matches!(p.kind, ProjectileKind::EnderPearl(_)))
            {
                centres.push(entity.base.block_pos().chunk());
            }
        }
        let now = self.tick_count;
        self.world.chunks.sync_pearl_ticker_centres(&centres, now);
    }

    /// A live pearl of the player `owner` asks for an `ender_pearl` ticket at `chunk` (the
    /// entity outbox's `PearlTicket`): applied when the owner is an online player, in any
    /// level (`registerAndUpdateEnderPearlTicket`; M12 Q3).
    pub(in crate::game) fn pearl_ticket(&mut self, owner: u128, chunk: ChunkPos) {
        if self.connection_of_uuid(owner).is_some() {
            self.world.chunks.add_pearl_ticket(chunk);
        }
    }

    /// The connection of the online player with UUID `uuid`, in any level (parked players
    /// included).
    pub(in crate::game) fn connection_of_uuid(&self, uuid: u128) -> Option<ConnectionId> {
        self.players
            .iter()
            .chain(self.levels.away.iter())
            .find(|(_, player)| player.uuid().as_u128() == uuid)
            .map(|(connection, _)| *connection)
    }

    /// An ender pearl of the level worked on hit while its player owner `owner` is in another
    /// level (the entity outbox's `PearlOwnerTravel`, M12 Q3): the owner changes level to
    /// `pos` keeping its rotation (queued while players are set aside), then lands
    /// ([`ServerState::pearl_landing`]).
    pub(in crate::game) fn pearl_owner_travel(&mut self, owner: u128, pos: Vec3, cooldown: bool) {
        let Some(connection) = self.connection_of_uuid(owner) else {
            return;
        };
        let transition = LevelTransition::new(self.world.level, pos, 0.0, 0.0)
            .with_relatives(relative::Y_ROT | relative::X_ROT)
            .with_after(AfterTransition::PearlLanding { cooldown });
        self.change_level(connection, transition);
    }

    /// The landing of a player an ender pearl moved into another level (M12 Q3, the rest of
    /// `ThrownEnderpearl.onHit`): the portal cooldown when the pearl had one, the fall
    /// distance and impulse context reset, 5 `ender_pearl` damage, then the teleport sound at
    /// the player's position.
    pub(in crate::game) fn pearl_landing(&mut self, connection: ConnectionId, cooldown: bool) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if cooldown {
            *player.portal_state().0 = PLAYER_DELAY;
        }
        let living = player.living_mut();
        living.fall_distance = 0.0;
        living.impulse.reset();
        let (id, pos) = (player.entity_id(), player.pos());
        let source = DamageSource::of("minecraft:ender_pearl");
        self.hurt_player(id, &source, pearl::TELEPORT_DAMAGE);
        let mut view = self.level_blocks();
        pearl::teleport_sound(&mut view, pos);
        self.drain_entity_events();
    }
}

#[cfg(test)]
mod tests;
