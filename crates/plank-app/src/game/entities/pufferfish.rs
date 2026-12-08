//! The players' touch of pufferfish (M11b FI): in the player living tick's touch, after items,
//! orbs and arrows, every pufferfish whose box meets the player's box inflated by (1, 0.5, 1),
//! in the store's query order, goes through
//! `plank_game::entity::mob::kinds::pufferfish::player_touch` with the player port (a puffed
//! fish hurts and poisons the player, with game event 9). The entity outbox is drained after.

use plank_game::entity::EntityKind;
use plank_game::entity::mob::kinds::pufferfish::player_touch;
use plank_ports::ConnectionId;

use super::super::ServerState;

/// Half the width of a player's box.
const PLAYER_HALF_WIDTH: f64 = 0.3;
/// Height of a standing player's box.
const PLAYER_HEIGHT: f64 = 1.8;
/// Height of a crouching player's box.
const CROUCHING_HEIGHT: f64 = 1.5;

impl ServerState {
    /// The player `connection` touches the pufferfish around it (see the module
    /// documentation).
    pub(crate) fn touch_pufferfish(&mut self, connection: ConnectionId) {
        let crouching = self.tracking.is_crouching(connection);
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if player.is_spectator() || player.is_disconnected() || player.living().is_dead_or_dying() {
            return;
        }
        let entity_id = player.entity_id();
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
        let Some(pufferfish) = plank_game::entity::types::type_id("minecraft:pufferfish") else {
            return;
        };
        let touching = self
            .block_changes
            .context
            .entities
            .entities_in(&area, |entity| {
                entity.base.is_alive()
                    && entity.base.type_id == pufferfish
                    && matches!(entity.kind, EntityKind::Mob(_))
            });
        if touching.is_empty() {
            return;
        }
        let mut stung = false;
        {
            let (mut world, mut players) = self.entity_phase_parts();
            for id in touching {
                stung |= player_touch(&mut world, &mut players, id, entity_id);
            }
        }
        if stung {
            self.drain_entity_events();
        }
    }
}

#[cfg(test)]
mod tests {
    //! FI's real-player cases: a survival player catches a cod with a water bucket and is
    //! stung by a puffed pufferfish it touches.

    use plank_game::entity::EntityKind;
    use plank_game::entity::mob::species::Species;
    use plank_items::components::{ComponentType, ComponentValue};
    use plank_items::{ItemId, ItemStack};
    use plank_protocol::ids::play::clientbound as cb;
    use plank_protocol::packets::play::GameEvent;
    use plank_types::{GameMode, Vec3};

    use super::super::super::ServerState;
    use super::super::tests::{decode, packets, ready};

    fn survival(state: &mut ServerState) -> Vec3 {
        let player = state.players.get_mut(&1).unwrap();
        player.change_game_mode(GameMode::Survival);
        player.pos()
    }

    /// A water bucket on a cod (`player.interact_entity` → `Bucketable`): the cod leaves the
    /// level and the hand holds its bucket with its data.
    #[test]
    fn a_player_catches_a_cod_in_a_bucket() {
        let (mut state, _storage, _channel, _recorder) = ready(|_| {});
        let at = survival(&mut state);
        let cod = state
            .summon_entity("minecraft:cod", Vec3::new(at.x + 1.5, at.y, at.z), None)
            .unwrap();
        let bucket = ItemStack::of(ItemId::from_name("minecraft:water_bucket").unwrap(), 1);
        assert!(
            state
                .players
                .get_mut(&1)
                .unwrap()
                .inventory_mut()
                .items
                .set_main_hand(bucket)
        );
        state.handle_interact(1, cod, 0, Vec3::new(0.0, 0.2, 0.0), false);
        assert!(state.block_changes.context.entities.get(cod).is_none());
        let hand = state.players[&1].main_hand_stack();
        assert_eq!(hand.item().name(), "minecraft:cod_bucket");
        assert!(matches!(
            hand.get(ComponentType::BUCKET_ENTITY_DATA),
            Some(ComponentValue::Nbt(data)) if data.0.float("Health") == Some(3.0)
        ));
    }

    /// A survival player touching a fully puffed pufferfish takes damage and poison and gets
    /// game event 9; a small one does nothing.
    #[test]
    fn a_puffed_pufferfish_stings_the_player() {
        let (mut state, _storage, _channel, recorder) = ready(|_| {});
        let at = survival(&mut state);
        let fish = state
            .summon_entity(
                "minecraft:pufferfish",
                Vec3::new(at.x + 0.8, at.y, at.z),
                None,
            )
            .unwrap();
        state.touch_pufferfish(1);
        assert_eq!(state.players[&1].living().health, 20.0);
        if let Some(entity) = state.block_changes.context.entities.get_mut(fish)
            && let EntityKind::Mob(mob) = &mut entity.kind
            && let Species::Pufferfish(puffer) = &mut mob.species
        {
            puffer.puff_state = 2;
        }
        recorder.0.lock().unwrap().clear();
        state.touch_pufferfish(1);
        let living = state.players[&1].living();
        assert!(living.health < 20.0);
        let poison = plank_data::effects::mob_effect_id("minecraft:poison").unwrap();
        assert!(living.effects.has(u32::from(poison)));
        let events: Vec<GameEvent> = packets(&recorder)
            .into_iter()
            .filter(|(k, _)| *k == cb::GAME_EVENT)
            .map(|(_, b)| decode(&b))
            .collect();
        assert!(events.iter().any(|e| e.event == 9), "{events:?}");
    }
}
