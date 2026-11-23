//! Item use in the game loop (M10 design D29, D30): starting a use from `use_item`, the
//! per-tick update in the living tick, completion, `player_action` `RELEASE_USE_ITEM`, the item
//! cooldown packets.
//!
//! The use state lives in the player's living state (`plank_game::inventory::use_state`); the
//! living tick updates it. Here:
//! - a consumable `use_item` starts the use ([`ServerState::start_consuming`]); a refused one
//!   (full food, an item on cooldown) sends nothing (S15);
//! - `RELEASE_USE_ITEM` (status 6), a hand swap and a hotbar change away from the used main
//!   hand stop it, nothing consumed;
//! - the living flags (synched index 8) reach the trackers and the player with the next
//!   tracker pass after each start, stop and living tick ([`ServerState::sync_use_flags`]);
//! - after each living tick ([`ServerState::after_item_use`]): a remainder beyond the hand goes
//!   into the inventory (or is thrown); chorus fruit's teleport and the item's cooldown run the
//!   tick after the completion (S15: `player_position`, entity event 46, the teleport sound at
//!   the destination, level event 2017 at the origin, then `cooldown <group> <ticks>`);
//! - the cake slices a block use ate are fed to the player ([`ServerState::feed_cake_slices`]):
//!   Paper's immediate `set_health`, the tick's follows.

use plank_game::blocks::cake::{self, Eater};
use plank_game::interaction::consume::{self, ConsumeStart};
use plank_game::interaction::place_context::Hand;
use plank_game::inventory::use_state::{self, AfterUse};
use plank_game::world::events::{SoundSource, WorldEvent};
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::command::EntityEvent;
use plank_protocol::packets::play::entity::{EquipmentEntry, SetEquipment};
use plank_protocol::packets::play::{Cooldown, EntityDataItem, EntityDataValue, SetHealth};
use plank_protocol::types::VarInt;
use plank_protocol::{Encode, Packet, encode_packet};
use plank_types::{BlockPos, GameMode, Identifier};

use super::super::ServerState;
use super::Player;

/// `LivingEntity.DATA_LIVING_ENTITY_FLAGS`.
const LIVING_FLAGS: u8 = 8;
/// Entity event 46: the teleport particles (`randomTeleport` with broadcast).
const TELEPORT_EVENT: i8 = 46;
/// The level event S15 saw at a chorus teleport's origin.
const CHORUS_ORIGIN_EVENT: i32 = 2017;
/// A player's box.
const PLAYER_WIDTH: f64 = 0.6;
const PLAYER_HEIGHT: f64 = 1.8;

impl ServerState {
    /// `player_action` `RELEASE_USE_ITEM` (status 6): `releaseUsingItem`.
    pub(in crate::game) fn release_using_item(&mut self, connection: ConnectionId) {
        if let Some(player) = self.players.get_mut(&connection) {
            player.living.use_state.release();
        }
        self.sync_use_flags(connection);
    }

    /// Paper's `set_equipment` of the used hand to the trackers (not the player) at a use's
    /// start and its completion (before the shrunk stack; D29, S15, W5 living suite; a
    /// release sends none): the stack as it is in use.
    pub(in crate::game) fn resend_used_stack(
        &mut self,
        connection: ConnectionId,
        slot: EquipmentSlot,
        stack: &ItemStack,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let packet = SetEquipment {
            entity_id: VarInt(player.entity_id()),
            entries: vec![EquipmentEntry {
                slot: u8::from(slot == EquipmentSlot::Offhand),
                stack: crate::game::inventory::equipment::sanitized(stack),
            }],
        };
        let mut viewers: Vec<ConnectionId> = self
            .players
            .values()
            .filter(|viewer| crate::game::tracking::can_see(viewer, player))
            .map(Player::connection_id)
            .collect();
        viewers.sort_unstable();
        for viewer in viewers {
            if let Some(viewer) = self.players.get_mut(&viewer) {
                viewer.send(&packet);
            }
        }
    }

    /// `stopUsingItem` (a hand swap).
    pub(in crate::game) fn stop_using_item(&mut self, connection: ConnectionId) {
        if let Some(player) = self.players.get_mut(&connection) {
            player.living.use_state.stop();
        }
        self.sync_use_flags(connection);
    }

    /// `handleSetCarriedItem`: a hotbar change stops a use of the main hand.
    pub(in crate::game) fn stop_using_main_hand(&mut self, connection: ConnectionId) {
        let using_main = self.players.get(&connection).is_some_and(|player| {
            player.living.use_state.is_using() && player.living.use_state.hand == Hand::Main
        });
        if using_main {
            self.stop_using_item(connection);
        }
    }

    /// The living flags, when they changed, for the next tracker pass (viewers and self).
    pub(in crate::game) fn sync_use_flags(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if let Some(flags) = player.living.use_state.take_flags_change() {
            self.tracking.sync_effect_data(
                connection,
                vec![EntityDataItem {
                    index: LIVING_FLAGS,
                    value: EntityDataValue::Byte(flags),
                }],
            );
        }
    }

    /// Whether the stack's cooldown group is cooling down for the player (`use_item` then
    /// passes silently).
    pub(in crate::game) fn on_cooldown(&self, connection: ConnectionId, stack: &ItemStack) -> bool {
        self.players
            .get(&connection)
            .is_some_and(|player| player.living.cooldowns.is_stack_on_cooldown(stack))
    }

    /// `Consumable.startConsuming` for a `use_item` with `stack` in `hand`: `false` when the
    /// stack is no consumable (the other item rules go on).
    pub(in crate::game) fn start_consuming(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        stack: &ItemStack,
    ) -> bool {
        let Some(player) = self.players.get_mut(&connection) else {
            return false;
        };
        let invulnerable = player.abilities.invulnerable;
        match consume::start_consuming(&mut player.living, hand, stack, invulnerable) {
            ConsumeStart::NotConsumable => false,
            ConsumeStart::Refused => true,
            ConsumeStart::Started(_) => {
                self.resend_used_stack(connection, use_state::slot_of(hand), stack);
                self.sync_use_flags(connection);
                true
            }
            ConsumeStart::Instant => {
                self.consume_at_once(connection, hand, stack);
                true
            }
        }
    }

    /// A consumable without use time: `onConsume` at once, the hand's new stack stored.
    fn consume_at_once(&mut self, connection: ConnectionId, hand: Hand, stack: &ItemStack) {
        let facts = self.player_facts();
        let slot = use_state::slot_of(hand);
        let outcome = self.with_player_living(connection, &facts, |state, _, ctx| {
            let result = consume::finish_consuming(state, ctx, stack.clone());
            if result != *stack {
                ctx.set_equipment(slot, result);
            }
        });
        if let Some(((), events)) = outcome {
            self.apply_living_events(connection, events);
        }
        self.after_item_use(connection);
    }

    /// After a living tick (or an instant consume): the flags, the remainders beyond the hand,
    /// and the teleports and cooldowns a completion left the tick before.
    pub(in crate::game) fn after_item_use(&mut self, connection: ConnectionId) {
        self.sync_use_flags(connection);
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let state = &mut player.living.use_state;
        let due = std::mem::take(&mut state.deferred);
        let mut now = Vec::new();
        for work in std::mem::take(&mut state.after_use) {
            match work {
                AfterUse::Give(_) => now.push(work),
                AfterUse::Teleport { .. } | AfterUse::Cooldown { .. } => state.deferred.push(work),
            }
        }
        for work in due.into_iter().chain(now) {
            match work {
                AfterUse::Give(stack) => self.give_remainder(connection, stack),
                AfterUse::Teleport { diameter } => self.teleport_randomly(connection, diameter),
                AfterUse::Cooldown { group, ticks } => {
                    self.start_cooldown(connection, &group, ticks);
                }
            }
        }
    }

    /// `handleExtraItemsCreatedOnUse`: into the inventory, else thrown from the player.
    fn give_remainder(&mut self, connection: ConnectionId, mut stack: ItemStack) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let infinite = player.game_mode() == GameMode::Creative;
        if !player.inventory_mut().items.add(&mut stack, infinite) {
            self.drop_from_player(connection, stack, false);
        }
    }

    /// `addCooldown(group, ticks)` and its `cooldown` packet.
    fn start_cooldown(&mut self, connection: ConnectionId, group: &str, ticks: i32) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        player.living.cooldowns.add(group, ticks);
        if let Ok(group) = Identifier::parse(group) {
            player.send(&Cooldown {
                group,
                duration: VarInt(ticks),
            });
        }
    }

    /// `TeleportRandomlyConsumeEffect.apply` for a player: the search, then `player_position`,
    /// entity event 46 to the trackers and the player, the teleport sound at the destination,
    /// level event 2017 at the origin; the fall distance is reset.
    fn teleport_randomly(&mut self, connection: ConnectionId, diameter: f32) {
        let Some(origin) = self.players.get(&connection).map(Player::pos) else {
            return;
        };
        let target = {
            let mut world = self.level_blocks();
            consume::teleport_randomly(&mut world, origin, PLAYER_WIDTH, PLAYER_HEIGHT, diameter)
        };
        let Some(target) = target else {
            return;
        };
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let (yaw, pitch) = (player.yaw(), player.pitch());
        player.teleport_to(target, yaw, pitch);
        player.living.fall_distance = 0.0;
        let entity_id = player.entity_id();
        if let Some(bytes) = encode(&EntityEvent {
            entity_id,
            event: TELEPORT_EVENT,
        }) {
            self.tracking
                .send_to_player_viewers_and_self(connection, &bytes, &mut self.players);
        }
        if let Some(sound) = consume::named_sound(consume::CHORUS_TELEPORT_SOUND) {
            crate::game::inventory::play_sound_now(
                self,
                sound,
                SoundSource::Players,
                [target.x, target.y, target.z],
                1.0,
                1.0,
            );
        }
        self.block_changes
            .context
            .events
            .push(WorldEvent::LevelEvent {
                event: CHORUS_ORIGIN_EVENT,
                pos: BlockPos::new(floor(origin.x), floor(origin.y), floor(origin.z)),
                data: 0,
                global: false,
                except: None,
            });
    }

    /// The cake eater of a block use by `connection` (lent in the level's context).
    pub(in crate::game) fn cake_eater(&self, connection: ConnectionId) -> Option<Eater> {
        let player = self.players.get(&connection)?;
        Some(Eater {
            entity_id: player.entity_id(),
            can_eat: consume::can_eat(&player.living, false, player.abilities.invulnerable),
            slices: 0,
        })
    }

    /// Feeds the cake slices a block use ate (`FoodData.eat(2, 0.1)` each): Paper's
    /// immediate `set_health` per slice; the tick's follows.
    pub(in crate::game) fn feed_cake_slices(&mut self, connection: ConnectionId, slices: u32) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        for _ in 0..slices {
            player
                .living
                .food
                .eat(cake::SLICE_NUTRITION, cake::SLICE_SATURATION_MODIFIER);
        }
        send_food_syncs(player);
    }
}

/// Paper's immediate `set_health` for every food hook not raised as an event yet.
pub(in crate::game) fn send_food_syncs(player: &mut Player) {
    for _ in 0..player.living.food.take_syncs() {
        send_health_now(player);
    }
}

/// `set_health` with the current values, at once.
pub(in crate::game) fn send_health_now(player: &mut Player) {
    let packet = SetHealth {
        health: player.living.health,
        food: VarInt(player.living.food.food_level),
        saturation: player.living.food.saturation,
    };
    player.send(&packet);
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "positions are inside the world"
)]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

fn encode<P: Packet + Encode>(packet: &P) -> Option<bytes::Bytes> {
    encode_packet(packet).ok().map(bytes::Bytes::from)
}

#[cfg(test)]
mod tests;
