//! Elytra gliding's server state (M10b design B31).
//!
//! The gliding flag is [`LivingState::fall_flying`] (vanilla's shared flag bit 7, which the
//! tracker mirrors: `Tracking::sync_fall_flying`), the gliding ticks
//! [`LivingState::fall_fly_ticks`]. Read the flag with [`Player::is_fall_flying`] (the player
//! port's `PlayerLiving::fall_flying`, the mace's and Lunge's conditions).
//!
//! * `player_command` `START_FALL_FLYING` (action 6, after the player and the trackers saw the
//!   packet) runs `Player.tryToStartFallFlying` ([`ServerState::start_fall_flying`]): not
//!   gliding yet, able to glide ([`can_glide`]: not flying with the abilities, not on the
//!   ground, not a passenger, no levitation, a glider worn in the slot its `equippable` names
//!   and not about to break) and not in water or lava. Success sets the flag; a refusal runs
//!   `stopFallFlying` (the flag set then cleared, so the client's own guess is corrected by
//!   the flags the next tracker pass sends).
//! * After the player's living tick, `updateFallFlying` ([`ServerState::update_fall_flying`])
//!   for a gliding player: `checkFallDistanceAccumulation` (the fall distance drops to 1 while
//!   the server-side motion falls slower than 0.5 a tick), then the flag is cleared when the
//!   player can no longer glide; otherwise, every 10th gliding tick (`fallFlyTicks + 1`), every
//!   other one wears a glider by 1 ([`wear_due`]: a slot drawn with the entity random among
//!   the slots holding a usable glider, Unbreaking and creative players as any wear); the
//!   `elytra_glide` game event is not modelled. Then `fallFlyTicks` counts on while gliding
//!   and drops to 0 otherwise (`LivingEntity.tick` after `aiStep`), and the tracker's flag
//!   follows the state.
//! * The server-side travel glides (`travelFallFlying`, `player/movement/physics.rs`): the
//!   glide's motion, and `fly_into_wall` damage when a sideways collision slows the glide by
//!   more than 0.3 a tick (design §7 Q1: a 26.3 server runs a player's `travel`, so Paper deals
//!   it; [`ServerState::apply_wall_damage`]).
//!
//! While gliding the player's pose is `FALL_FLYING` (0.6 × 0.6, eyes at 0.4) when it fits
//! (`Player::update_pose`), and the move checks collide that box.

use plank_game::entity::EntityRef;
use plank_game::entity::physics::fluid;
use plank_game::living::LivingState;
use plank_game::living::damage::DamageSource;
use plank_game::world::BlockWorld;
use plank_items::ItemStack;
use plank_items::components::ComponentType;
use plank_items::components::ComponentValue;
use plank_items::components::equippable::EquipmentSlot;
use plank_ports::ConnectionId;

use super::super::ServerState;
use super::Player;

/// The equipment slots in vanilla's `EquipmentSlot.VALUES` order that a player can wear
/// anything in (a player's body and saddle slots are always empty).
pub(in crate::game) const GLIDER_SLOTS: [EquipmentSlot; 6] = [
    EquipmentSlot::Mainhand,
    EquipmentSlot::Offhand,
    EquipmentSlot::Feet,
    EquipmentSlot::Legs,
    EquipmentSlot::Chest,
    EquipmentSlot::Head,
];

/// The server-side downward speed below which the fall distance is capped at 1 while gliding
/// (`checkFallDistanceAccumulation`).
const FALL_CAP_SPEED: f64 = -0.5;

/// `LivingEntity.canGlideUsing(stack, slot)`: a `glider` whose `equippable` slot is `slot`
/// and whose next damage will not break it.
pub(in crate::game) fn can_glide_using(stack: &ItemStack, slot: EquipmentSlot) -> bool {
    if stack.is_empty() || !stack.has(ComponentType::GLIDER) {
        return false;
    }
    let equipped_there = matches!(
        stack.get(ComponentType::EQUIPPABLE),
        Some(ComponentValue::Equippable(equippable)) if equippable.slot == slot
    );
    equipped_there && !next_damage_will_break(stack)
}

/// `ItemStack.nextDamageWillBreak`: damageable and one damage from its maximum.
fn next_damage_will_break(stack: &ItemStack) -> bool {
    let damageable = stack.has(ComponentType::DAMAGE) && !stack.has(ComponentType::UNBREAKABLE);
    match stack.max_damage() {
        Some(max) if damageable => stack.damage() >= max - 1,
        _ => false,
    }
}

/// What gliding's rules read about a player.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the player"
)]
pub(in crate::game) struct GlideFacts {
    /// Gliding now.
    pub fall_flying: bool,
    /// Flying with the abilities.
    pub flying: bool,
    /// On the ground.
    pub on_ground: bool,
    /// Riding (`LivingEntity.canGlide` requires not a passenger).
    pub passenger: bool,
    /// Levitation is active.
    pub levitation: bool,
    /// Some slot holds a usable glider ([`can_glide_using`]).
    pub glider: bool,
    /// In water or lava (`isInLiquid`).
    pub in_liquid: bool,
}

/// `Player.canGlide`: not flying with the abilities, and `LivingEntity.canGlide`: not on the
/// ground, not a passenger, no levitation, a usable glider worn.
pub(in crate::game) const fn can_glide(facts: GlideFacts) -> bool {
    !facts.flying && !facts.on_ground && !facts.passenger && !facts.levitation && facts.glider
}

/// `Player.tryToStartFallFlying`: not gliding yet, able to glide, not in a liquid.
pub(in crate::game) const fn can_start(facts: GlideFacts) -> bool {
    !facts.fall_flying && can_glide(facts) && !facts.in_liquid
}

/// `updateFallFlying`'s wear: with `fall_fly_ticks` before this tick's count, whether this
/// tick wears a glider (`(ticks + 1) % 10 == 0` and `(ticks + 1) / 10` even: every 20 gliding
/// ticks, from the 20th).
pub(in crate::game) const fn wear_due(fall_fly_ticks: i32) -> bool {
    let check = fall_fly_ticks.wrapping_add(1);
    check % 10 == 0 && (check / 10) % 2 == 0
}

/// `fallFlyTicks` after the living tick (`LivingEntity.tick` after `aiStep`).
pub(in crate::game) fn count_fall_fly_ticks(state: &mut LivingState) {
    state.fall_fly_ticks = if state.fall_flying {
        state.fall_fly_ticks.wrapping_add(1)
    } else {
        0
    };
}

/// `checkFallDistanceAccumulation` with the server-side motion's `motion_y`.
pub(in crate::game) fn check_fall_distance_accumulation(state: &mut LivingState, motion_y: f64) {
    if motion_y > FALL_CAP_SPEED && state.fall_distance > 1.0 {
        state.fall_distance = 1.0;
    }
}

impl Player {
    /// Whether the player is gliding (`isFallFlying`, shared flag bit 7): what the player
    /// port reports as `PlayerLiving::fall_flying` and the tracker's pose follows.
    pub(in crate::game) fn is_fall_flying(&self) -> bool {
        self.living().fall_flying
    }

    /// The slots holding a usable glider, in `EquipmentSlot.VALUES` order.
    fn glider_slots(&self) -> Vec<EquipmentSlot> {
        let items = &self.inventory().items;
        GLIDER_SLOTS
            .into_iter()
            .filter(|slot| {
                items
                    .equipment_slot(*slot)
                    .stack()
                    .is_some_and(|stack| can_glide_using(stack, *slot))
            })
            .collect()
    }

    /// What gliding's rules read about the player (`in_liquid` from the caller).
    fn glide_facts(&self, in_liquid: bool) -> GlideFacts {
        let levitation =
            plank_items::registry::id_of("minecraft:mob_effect", "minecraft:levitation")
                .is_some_and(|effect| self.living().effects.has(effect));
        GlideFacts {
            fall_flying: self.living().fall_flying,
            flying: self.is_flying(),
            on_ground: self.on_ground(),
            passenger: self.vehicle.is_some(),
            levitation,
            glider: !self.glider_slots().is_empty(),
            in_liquid,
        }
    }
}

impl ServerState {
    /// `player_command` `START_FALL_FLYING` from `connection` (B31); see the module
    /// documentation.
    pub(in crate::game) fn start_fall_flying(&mut self, connection: ConnectionId) {
        let Some(entity_id) = self.players.get(&connection).map(Player::entity_id) else {
            return;
        };
        let heights = {
            let mut world = self.level_blocks();
            fluid::update_fluid_state(&mut world, EntityRef::Player(entity_id))
        };
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let facts = player.glide_facts(heights.in_water || heights.in_lava);
        if can_start(facts) {
            player.living_mut().fall_flying = true;
            self.tracking.sync_fall_flying(connection, true);
        } else {
            self.tracking.stop_fall_flying(connection);
        }
    }

    /// `updateFallFlying` after `connection`'s living tick (B31), then the gliding ticks'
    /// count and the tracker's flag; see the module documentation.
    pub(in crate::game) fn update_fall_flying(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let mut wear = None;
        let mut glide = None;
        if player.living().fall_flying {
            let motion_y = player.vitals().body.motion.y;
            check_fall_distance_accumulation(player.living_mut(), motion_y);
            if can_glide(player.glide_facts(false)) {
                let check = player.living().fall_fly_ticks.wrapping_add(1);
                // `checkFallFlyTicks % 10 == 0`: `elytra_glide` every ten gliding ticks.
                if check % 10 == 0 {
                    glide = Some((player.entity_id(), player.pos()));
                }
                if wear_due(player.living().fall_fly_ticks) {
                    let slots = player.glider_slots();
                    if !slots.is_empty() {
                        let random = &mut self.block_changes.context.entity_random;
                        #[allow(
                            clippy::cast_possible_truncation,
                            clippy::cast_possible_wrap,
                            reason = "at most six slots"
                        )]
                        let index = random.next_int(slots.len() as i32);
                        wear = usize::try_from(index)
                            .ok()
                            .and_then(|i| slots.get(i).copied());
                    }
                }
            } else {
                player.living_mut().fall_flying = false;
            }
        }
        count_fall_fly_ticks(player.living_mut());
        let flying = player.living().fall_flying;
        self.tracking.sync_fall_flying(connection, flying);
        if let Some((entity_id, pos)) = glide {
            let context =
                plank_game::world::game_event::GameEventContext::of(EntityRef::Player(entity_id));
            self.level_blocks().post_game_event(
                plank_game::world::game_event::GameEvent::ELYTRA_GLIDE,
                pos,
                &context,
            );
        }
        if let Some(slot) = wear {
            self.damage_equipment(connection, slot, 1);
        }
    }

    /// `handleFallFlyingCollisions`' hurt of the player with entity id `target` (Q1): the fall
    /// sound for `damage` (`entity.player.small_fall`, `big_fall` above 4) to the others, then
    /// `fly_into_wall` `damage`.
    pub(in crate::game) fn apply_wall_damage(&mut self, target: i32, damage: f32) {
        let Some(connection) = self.connection_of(target) else {
            return;
        };
        let Some(pos) = self.players.get(&connection).map(Player::pos) else {
            return;
        };
        #[allow(clippy::cast_possible_truncation, reason = "Java's (int) cast")]
        let sound = plank_game::living::tick::fall_sound(damage as i32);
        let silent = self
            .players
            .get(&connection)
            .is_some_and(|player| player.flags().silent);
        if !plank_game::living::mutes_own_sound(silent)
            && let Some(sound) = plank_game::blocks::sign::sound_id(sound)
        {
            self.send_sound_near(Some(connection), sound, pos, 1.0, 1.0);
        }
        self.hurt_player(target, &DamageSource::of("minecraft:fly_into_wall"), damage);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod tests {
    use plank_items::ItemId;
    use plank_items::components::ComponentType;

    use super::*;

    fn elytra() -> ItemStack {
        ItemStack::of(ItemId::from_name("minecraft:elytra").unwrap(), 1)
    }

    fn airborne() -> GlideFacts {
        GlideFacts {
            glider: true,
            ..GlideFacts::default()
        }
    }

    /// B31: `tryToStartFallFlying` starts only in the air, not already gliding, not flying,
    /// not riding, without levitation, out of liquids and with a usable glider in the slot its
    /// `equippable` names (an elytra about to break or held in a hand does not glide).
    #[test]
    fn start_fall_flying_rules() {
        plank_mojang::testing::install_registries().expect("official server jar");
        assert!(can_start(airborne()));
        for refused in [
            GlideFacts {
                on_ground: true,
                ..airborne()
            },
            GlideFacts {
                fall_flying: true,
                ..airborne()
            },
            GlideFacts {
                flying: true,
                ..airborne()
            },
            GlideFacts {
                passenger: true,
                ..airborne()
            },
            GlideFacts {
                levitation: true,
                ..airborne()
            },
            GlideFacts {
                in_liquid: true,
                ..airborne()
            },
            GlideFacts {
                glider: false,
                ..airborne()
            },
        ] {
            assert!(!can_start(refused), "{refused:?}");
        }
        // A liquid stops only the start: a glide goes on in water.
        assert!(can_glide(GlideFacts {
            in_liquid: true,
            fall_flying: true,
            ..airborne()
        }));

        let mut wings = elytra();
        assert!(can_glide_using(&wings, EquipmentSlot::Chest));
        assert!(!can_glide_using(&wings, EquipmentSlot::Mainhand));
        assert!(!can_glide_using(&ItemStack::EMPTY, EquipmentSlot::Chest));
        let max = wings.max_damage().unwrap();
        wings.set(ComponentType::DAMAGE, ComponentValue::Int(max - 2));
        assert!(can_glide_using(&wings, EquipmentSlot::Chest));
        wings.set(ComponentType::DAMAGE, ComponentValue::Int(max - 1));
        assert!(!can_glide_using(&wings, EquipmentSlot::Chest));
        let chestplate = ItemStack::of(ItemId::from_name("minecraft:iron_chestplate").unwrap(), 1);
        assert!(!can_glide_using(&chestplate, EquipmentSlot::Chest));
    }

    /// B31: a glider wears every 20 gliding ticks, from the 20th (`fallFlyTicks + 1` a
    /// multiple of 10 whose tenth is even); the count runs while gliding and resets after.
    #[test]
    fn elytra_damage_every_20_ticks() {
        let mut state = LivingState::new_player();
        state.fall_flying = true;
        let mut worn = Vec::new();
        for tick in 1..=80 {
            if wear_due(state.fall_fly_ticks) {
                worn.push(tick);
            }
            count_fall_fly_ticks(&mut state);
        }
        assert_eq!(worn, vec![20, 40, 60, 80]);
        assert_eq!(state.fall_fly_ticks, 80);
        state.fall_flying = false;
        count_fall_fly_ticks(&mut state);
        assert_eq!(state.fall_fly_ticks, 0);
    }

    /// B31: `updateFallFlying` clears the flag once gliding is impossible (on the ground,
    /// levitation, no glider left, flying), and caps the fall distance at 1 while the motion
    /// falls slower than 0.5 a tick.
    #[test]
    fn fall_flying_cleared_on_ground() {
        let gliding = GlideFacts {
            fall_flying: true,
            ..airborne()
        };
        assert!(can_glide(gliding));
        for stop in [
            GlideFacts {
                on_ground: true,
                ..gliding
            },
            GlideFacts {
                levitation: true,
                ..gliding
            },
            GlideFacts {
                glider: false,
                ..gliding
            },
            GlideFacts {
                flying: true,
                ..gliding
            },
        ] {
            assert!(!can_glide(stop), "{stop:?}");
        }
        let mut state = LivingState::new_player();
        state.fall_distance = 12.0;
        check_fall_distance_accumulation(&mut state, -0.6);
        assert!((state.fall_distance - 12.0).abs() < f64::EPSILON);
        check_fall_distance_accumulation(&mut state, -0.4);
        assert!((state.fall_distance - 1.0).abs() < f64::EPSILON);
    }
}
