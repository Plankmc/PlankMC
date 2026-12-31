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
//!   into the inventory (or is thrown); chorus fruit teleports (`player_position`, entity
//!   event 46, the teleport sound at the destination, level event 2017 at the origin with the
//!   packed direction when its effect asks for directional particles) and the
//!   `cooldown <group> <ticks>` follows, all in the tick of the completion;
//! - the cake slices a block use ate are fed to the player ([`ServerState::feed_cake_slices`]):
//!   Paper's immediate `set_health`, the tick's follows.
//!
//! M10b (design B32): a `use_item` that is no consumable may start a use of a bow, a crossbow,
//! a trident, a shield or a spear ([`ServerState::start_using`], after
//! [`ServerState::start_consuming`]: `plank_game::interaction::item_use::start`); the release
//! runs the item's `releaseUsing` through the living rules
//! (`plank_game::inventory::use_state::release_using_item`: the bow shoots, the trident is
//! thrown).

use plank_game::blocks::cake::{self, Eater};
use plank_game::interaction::consume::{self, ConsumeStart};
use plank_game::interaction::item_use;
use plank_game::interaction::place_context::Hand;
use plank_game::inventory::use_state::{self, AfterUse};
use plank_game::world::events::{SoundSource, WorldEvent};
use plank_game::world::game_event::GameEvent;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::command::EntityEvent;
use plank_protocol::packets::play::entity::{EquipmentEntry, SetEquipment};
use plank_protocol::packets::play::{Cooldown, EntityDataItem, EntityDataValue, SetHealth};
use plank_protocol::types::VarInt;
use plank_protocol::{Encode, Packet, encode_packet};
use plank_types::{BlockPos, GameMode, Identifier, Vec3};

use super::super::ServerState;
use super::{MoveLevel, Player};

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
    /// `player_action` `RELEASE_USE_ITEM` (status 6): `releaseUsingItem` (M10b B32: the item's
    /// `releaseUsing` when the hand still holds it, then the stop).
    pub(in crate::game) fn release_using_item(&mut self, connection: ConnectionId) {
        let using = self
            .players
            .get(&connection)
            .is_some_and(|player| player.living.use_state.is_using());
        if using {
            let spinning_before = self
                .players
                .get(&connection)
                .is_some_and(|player| player.living.spin_attack_ticks > 0);
            let facts = self.player_facts();
            if let Some(((), events)) =
                self.with_player_living(connection, &facts, |state, _, ctx| {
                    use_state::release_using_item(state, ctx);
                })
            {
                self.apply_living_events(connection, events);
            }
            // A Riptide release off the ground lifts the player on the server too.
            if !spinning_before
                && let Some(player) = self.players.get_mut(&connection)
                && player.living.spin_attack_ticks > 0
                && player.on_ground()
            {
                player.riptide_lift(MoveLevel {
                    chunks: &self.world.chunks,
                    entities: &self.block_changes.context.entities,
                });
            }
            self.flush_player_game_events(connection);
            // A released bow, trident or Riptide spawned its projectile and sounds in the
            // entity outbox: they go out now, as vanilla sends them from the release packet.
            self.drain_entity_events();
        } else if let Some(player) = self.players.get_mut(&connection) {
            player.living.use_state.release();
        }
        self.sync_use_flags(connection);
    }

    /// `Item.use` of a used-over-time item (M10b B32: bows, crossbows, tridents, shields,
    /// spears) with `stack` in `hand`: `false` when the stack is none of them, or a charged
    /// crossbow (the other item rules go on); a refused start (no ammunition, ...) sends
    /// nothing; a started one sends the used stack to the trackers and the living flags with
    /// the next tracker pass.
    pub(in crate::game) fn start_using(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        stack: &ItemStack,
    ) -> bool {
        if item_use::kind(stack) == item_use::UseKind::None {
            return false;
        }
        let facts = self.player_facts();
        let Some((start, events)) = self.with_player_living(connection, &facts, |state, _, ctx| {
            item_use::start(state, ctx, hand, stack)
        }) else {
            return false;
        };
        match start {
            item_use::UseStart::NotUsed => {
                self.apply_living_events(connection, events);
                false
            }
            item_use::UseStart::Refused => {
                self.apply_living_events(connection, events);
                true
            }
            item_use::UseStart::Started => {
                // `ServerPlayer.updateUsingItem`: the using-item trigger at the start.
                self.trigger_now(
                    connection,
                    crate::game::advancements::TriggerEvent::Facts {
                        trigger: plank_game::award::trigger::USING_ITEM,
                        facts: Box::new(plank_game::award::TriggerFacts {
                            item: Some(stack.clone()),
                            ..plank_game::award::TriggerFacts::default()
                        }),
                    },
                );
                // Paper sends the used stack before the start's sound (a spear's
                // `item.spear.use`).
                self.resend_used_stack(connection, use_state::slot_of(hand), stack);
                self.apply_living_events(connection, events);
                self.sync_use_flags(connection);
                true
            }
        }
    }

    /// `BrushItem.useOn`'s `startUsingItem` (200 ticks): the brush in `hand` starts
    /// its use when the click's ray found a block; the used stack goes to the
    /// trackers and the living flags with the next tracker pass, as for a started use.
    pub(in crate::game) fn start_brushing(&mut self, connection: ConnectionId, hand: Hand) {
        self.start_item_use(connection, hand, 200);
    }

    /// `startUsingItem` of the stack in `hand` for `duration` ticks (0 for an ender eye,
    /// whose use lasts until the client releases it).
    pub(in crate::game) fn start_item_use(
        &mut self,
        connection: ConnectionId,
        hand: Hand,
        duration: i32,
    ) {
        let stack = self.hand_stack(connection, hand);
        if stack.is_empty() {
            return;
        }
        let facts = self.player_facts();
        let Some(((), events)) = self.with_player_living(connection, &facts, |state, _, ctx| {
            state.use_state.start(hand, stack.clone(), duration);
            // `startUsingItem`'s start vibration goes with it.
            use_state::flush_use_vibrations_ctx(state, ctx);
        }) else {
            return;
        };
        self.resend_used_stack(connection, use_state::slot_of(hand), &stack);
        self.apply_living_events(connection, events);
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
        let percentage = self.settings.broadcast_range_percentage();
        let mut viewers: Vec<ConnectionId> = self
            .players
            .values()
            .filter(|viewer| {
                crate::game::tracking::can_see(
                    viewer,
                    player,
                    percentage,
                    i32::from(self.settings.view_distance),
                )
            })
            .map(Player::connection_id)
            .collect();
        viewers.sort_unstable();
        for viewer in viewers {
            if let Some(viewer) = self.players.get_mut(&viewer) {
                viewer.send(&packet);
            }
        }
    }

    /// Posts a player's recorded use-boundary vibrations (`causeUseVibration`) at their
    /// feet, with the player as the source.
    pub(in crate::game) fn flush_player_use_vibrations(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let feet = player.pos();
        for event in player.living.use_state.take_pending_vibrations() {
            self.post_player_game_event(connection, event, feet, None);
        }
    }

    /// `stopUsingItem` (a hand swap).
    pub(in crate::game) fn stop_using_item(&mut self, connection: ConnectionId) {
        if let Some(player) = self.players.get_mut(&connection) {
            player.living.use_state.stop();
        }
        self.flush_player_use_vibrations(connection);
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
                self.trigger_now(
                    connection,
                    crate::game::advancements::TriggerEvent::Facts {
                        trigger: plank_game::award::trigger::USING_ITEM,
                        facts: Box::new(plank_game::award::TriggerFacts {
                            item: Some(stack.clone()),
                            ..plank_game::award::TriggerFacts::default()
                        }),
                    },
                );
                self.resend_used_stack(connection, use_state::slot_of(hand), stack);
                self.sync_use_flags(connection);
                // `startUsingItem`'s start vibration, after the equipment update.
                self.flush_player_use_vibrations(connection);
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
    /// the teleports and the packets of the cooldowns, in the order the completion left them.
    pub(in crate::game) fn after_item_use(&mut self, connection: ConnectionId) {
        self.sync_use_flags(connection);
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        for work in std::mem::take(&mut player.living.use_state.after_use) {
            match work {
                AfterUse::Give(stack) => self.give_remainder(connection, stack),
                AfterUse::Teleport {
                    diameter,
                    directional_particles,
                    silent,
                } => self.teleport_randomly(connection, diameter, directional_particles, silent),
                // It runs since the completion, before this tick's countdown.
                AfterUse::Cooldown { group, ticks } => {
                    self.send_cooldown(connection, &group, ticks);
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
    pub(in crate::game) fn start_cooldown(
        &mut self,
        connection: ConnectionId,
        group: &str,
        ticks: i32,
    ) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        player.living.cooldowns.add(group, ticks);
        self.send_cooldown(connection, group, ticks);
    }

    /// The `cooldown` packet of a cooldown that already runs.
    fn send_cooldown(&mut self, connection: ConnectionId, group: &str, ticks: i32) {
        if let Some(player) = self.players.get_mut(&connection)
            && let Ok(group) = Identifier::parse(group)
        {
            player.send(&Cooldown {
                group,
                duration: VarInt(ticks),
            });
        }
    }

    /// `TeleportRandomlyConsumeEffect.apply` for a player: the search, then `player_position`,
    /// entity event 46 to the trackers and the player, `teleport` where the player left
    /// from, the teleport sound at the destination
    /// (unless a silent 26.4 user), level event 2017 at the origin with the packed direction
    /// (only when `directional_particles`); the fall distance is reset.
    fn teleport_randomly(
        &mut self,
        connection: ConnectionId,
        diameter: f32,
        directional_particles: bool,
        silent: bool,
    ) {
        let Some(seat) = self.players.get(&connection).map(Player::pos) else {
            return;
        };
        // A rider gets off inside the first try, after its offsets were taken from the seat.
        crate::game::riding::stop_riding(self, connection);
        let Some(origin) = self.players.get(&connection).map(Player::pos) else {
            return;
        };
        let target = {
            let mut world = self.level_blocks();
            consume::teleport_randomly(
                &mut world,
                seat,
                origin,
                PLAYER_WIDTH,
                PLAYER_HEIGHT,
                diameter,
            )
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
        self.post_player_game_event(connection, GameEvent::TELEPORT, origin, None);
        if !silent && let Some(sound) = consume::named_sound(consume::CHORUS_TELEPORT_SOUND) {
            crate::game::inventory::play_sound_now(
                self,
                sound,
                SoundSource::Players,
                [target.x, target.y, target.z],
                1.0,
                1.0,
            );
        }
        // At once: the cooldown's packet follows it.
        if let Some((origin, data)) = teleport_origin_event(origin, target, directional_particles) {
            let mark = self.outbox_len();
            self.block_changes
                .context
                .events
                .push(WorldEvent::LevelEvent {
                    event: CHORUS_ORIGIN_EVENT,
                    pos: origin,
                    data,
                    global: false,
                    except: None,
                });
            self.drain_phase_outbox(mark);
        }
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

/// The origin level event of a teleport: `None` when the effect does not ask for directional
/// particles, else the origin block and the packed direction to the target block.
fn teleport_origin_event(
    origin: Vec3,
    target: Vec3,
    directional_particles: bool,
) -> Option<(BlockPos, i32)> {
    if !directional_particles {
        return None;
    }
    let origin = BlockPos::new(floor(origin.x), floor(origin.y), floor(origin.z));
    let target = BlockPos::new(floor(target.x), floor(target.y), floor(target.z));
    Some((origin, pack_difference_in_position(origin, target)))
}

/// `BlockUtil.clampedPackDifferenceInPosition(origin, target, 127, 127, 127)`: each
/// coordinate difference clamped to ±127, offset by its radius and packed into one byte
/// (`(x & 0xFF) << 16 | (y & 0xFF) << 8 | z & 0xFF`).
fn pack_difference_in_position(origin: BlockPos, target: BlockPos) -> i32 {
    let x = (target.x - origin.x).clamp(-127, 127);
    let y = (target.y - origin.y).clamp(-127, 127);
    let z = (target.z - origin.z).clamp(-127, 127);
    ((x + 127) & 0xFF) << 16 | ((y + 127) & 0xFF) << 8 | ((z + 127) & 0xFF)
}

fn encode<P: Packet + Encode>(packet: &P) -> Option<bytes::Bytes> {
    encode_packet(packet).ok().map(bytes::Bytes::from)
}

#[cfg(test)]
mod tests;
