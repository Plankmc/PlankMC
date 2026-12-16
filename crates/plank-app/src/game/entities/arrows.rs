//! The players' touch of arrows and tridents (M10b design B17): in the player living tick's
//! touch (step 6b″, after items and orbs), every arrow, spectral arrow and trident whose box
//! meets the player's box inflated by (1, 0.5, 1), in the store's query order, goes through
//! `plank_game::entity::projectile::arrow::player_touch` (in ground or returning, no shake, the
//! pickup rule, the trident's owner rule). A pickup queues `take_item_entity` (count 1) and
//! the arrow's removal; both go to the arrow's viewers at once (the entity outbox is drained
//! here, `take` before `remove`, X1 S14), the new stack reaches the player with the next menu
//! broadcast, and, as for items, the collector's equipment change is shown to others one
//! check later.

use plank_game::entity::EntityKind;
use plank_game::entity::projectile::arrow::{ArrowCollector, player_touch};
use plank_ports::ConnectionId;
use plank_types::GameMode;

use super::super::ServerState;
use super::super::block_world::LevelBlocks;
use super::pickup_target;

/// Half the width of a player's box.
const PLAYER_HALF_WIDTH: f64 = 0.3;
/// Height of a standing player's box.
const PLAYER_HEIGHT: f64 = 1.8;
/// Height of a crouching player's box.
const CROUCHING_HEIGHT: f64 = 1.5;

impl ServerState {
    /// The player `connection` touches the arrows and tridents around it (B17); see the module
    /// documentation.
    pub(crate) fn touch_projectiles(&mut self, connection: ConnectionId) {
        let crouching = self.tracking.is_crouching(connection);
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if player.is_spectator()
            || player.is_disconnected()
            || !player.client_loaded()
            || player.living().is_dead_or_dying()
        {
            return;
        }
        let pos = player.pos();
        let height = if crouching {
            CROUCHING_HEIGHT
        } else {
            PLAYER_HEIGHT
        };
        let area = [
            pos.x - PLAYER_HALF_WIDTH - 1.0,
            pos.y - 0.5,
            pos.z - PLAYER_HALF_WIDTH - 1.0,
            pos.x + PLAYER_HALF_WIDTH + 1.0,
            pos.y + height + 0.5,
            pos.z + PLAYER_HALF_WIDTH + 1.0,
        ];
        let store = &self.block_changes.context.entities;
        let touching = store.entities_in(&area, |entity| {
            entity.base.is_alive()
                && matches!(&entity.kind, EntityKind::Projectile(p) if p.kind.is_arrow())
        });
        if touching.is_empty() {
            return;
        }
        // The owners that resolve: the players in the level and the live records.
        let mut present: Vec<u128> = self.players.values().map(|p| p.uuid().as_u128()).collect();
        present.extend(
            touching
                .iter()
                .filter_map(|&id| match &store.get(id)?.kind {
                    EntityKind::Projectile(p) => p.common.owner,
                    _ => None,
                })
                .filter(|&uuid| {
                    store
                        .iter()
                        .any(|e| e.base.uuid == uuid && e.base.is_alive())
                }),
        );
        let inputs = self.level_inputs();
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let collector = ArrowCollector {
            entity_id: player.entity_id(),
            uuid: player.uuid().as_u128(),
            infinite_materials: player.game_mode() == GameMode::Creative,
        };
        let mut world = LevelBlocks::new(
            &mut self.world.chunks,
            &mut self.block_changes,
            inputs.game_time,
            inputs.obstacles,
        )
        .with_building_entities()
        .with_viewers(inputs.viewers)
        .with_players(inputs.players);
        let owner_present = |uuid: u128| present.contains(&uuid);
        let mut picked = false;
        for id in touching {
            let mut inventory = pickup_target(player);
            picked |=
                player_touch(&mut world, id, &collector, &mut inventory, &owner_present).is_some();
        }
        drop(world);
        if picked {
            self.entities.collectors.push(connection);
            self.drain_entity_events();
        }
    }
}

#[cfg(test)]
mod tests;
