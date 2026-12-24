//! The fox's own goals (M11d FO), in the shape the goal selector needs: [`FoxGoal`] has one
//! variant per vanilla inner goal and the same method set as a `GoalKind` entry, so
//! `GoalKind::Fox` is a thin wrapper.
//!
//! Implemented here: `FoxFloatGoal`, `ClimbOnTopOfPowderSnowGoal`, `FaceplantGoal`,
//! `FoxPanicGoal`, `FoxBreedGoal`, `StalkPreyGoal`, `FoxPounceGoal` (a `JumpGoal`),
//! `SeekShelterGoal` (a `FleeSunGoal`), `FoxMeleeAttackGoal`, `SleepGoal`,
//! `FoxFollowParentGoal`, `FoxStrollThroughVillageGoal`, `FoxEatBerriesGoal` (a
//! `MoveToBlockGoal`), `FoxSearchForItemsGoal`, `FoxLookAtPlayerGoal`, `PerchAndSearchGoal`
//! and `DefendTrustedTargetGoal`.
//!
//! Draws are on the entity random `E` and the level random `L` in vanilla's order. Known
//! gaps, each marked at its goal: the target direction check of the pounce (the living facts
//! carry no motion or rotation), the shared fox group data, the initial sleep countdown
//! (drawn lazily), the alertable selector (an approximation: sleeping and discrete flags are
//! not in the facts), the pounce hurt timing, and the trusted-target subselector for
//! stored mobs (no `lastHurtMob` in the mob state).

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::super::super::super::ai::goal::{
    Flags, JUMP, LOOK, MOVE, TARGET, adjusted_tick_delay, reduced_tick_delay,
};
use super::super::super::super::ai::{AiCx, Navigator};
use super::{FoxData, MAX_CROUCH_AMOUNT};
use crate::blocks::families::state;
use crate::entity::EntityRef;
use crate::entity::ai::goal::animal::{BreedGoal, FollowParentGoal, PanicGoal};
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::look::LookAtPlayerGoal;
use crate::entity::ai::goal::movement::{FloatGoal, fluid_height};
use crate::entity::ai::goal::patrol::motion_blocking_no_leaves;
use crate::entity::ai::goal::target::{EntityClass, inflate};
use crate::entity::ai::navigation::{bottom_center, closer_to_center_than};
use crate::entity::ai::random_pos;
use crate::entity::mob::MobCtx;
use crate::hooks::TargetReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// The fox fields of `cx`, cloned.
fn fox(cx: &MobCtx<'_>) -> Option<FoxData> {
    super::data(&cx.mob().species).cloned()
}

/// Changes the fox fields of `cx` and writes their synched values.
fn set(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut FoxData)) {
    super::update(cx, f);
}

/// `clearStates`.
fn clear_states(cx: &mut MobCtx<'_>) {
    set(cx, FoxData::clear_states);
}

/// The squared distance between two positions.
fn dist_sqr(a: Vec3, b: Vec3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}

/// `Level.isBrightOutside()`: a dimension with a day cycle whose sky darkening is under 4.
fn is_bright_outside(cx: &MobCtx<'_>) -> bool {
    let environment = cx.environment();
    let fixed_time = matches!(
        environment.dimension,
        "minecraft:the_nether" | "minecraft:the_end"
    );
    !fixed_time && environment.sky_darken < 4
}

/// `canSeeSky(pos)`: full sky light at `pos`.
fn can_see_sky(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    crate::world::light::sky_light(world, pos) >= crate::world::light::MAX_LIGHT
}

/// `getWalkTargetValue(pos)` of the mob in `cx`.
fn walk_target_value(cx: &MobCtx<'_>, pos: BlockPos) -> f32 {
    crate::entity::ai::random_pos::walk_target_value(cx, pos)
}

/// `BlockState.canBeReplaced()`: the block has no collision shape (an approximation: the
/// material rule is not modelled).
fn can_be_replaced(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    plank_data::physics::state(world.state(pos))
        .is_none_or(|physics| physics.collision_shape().is_empty())
}

/// One sample point along the line to the target, at fox height; north offset first.
fn sample_point_along_line(
    step: i32,
    origin: Vec3,
    east_span: f64,
    north_span: f64,
    gradient: f64,
) -> Vec3 {
    let fraction = f64::from(step) / 6.0;
    let (east, north) = if gradient == 0.0 {
        (east_span * fraction, 0.0)
    } else {
        let north = north_span * fraction;
        (north / gradient, north)
    };
    Vec3::new(origin.x + east, origin.y, origin.z + north)
}

/// Whether the three cells above a sample point are all replaceable, lowest first.
fn sample_column_open(cx: &MobCtx<'_>, base_point: Vec3) -> bool {
    (1..4).all(|height| {
        let cell = block_of(Vec3::new(
            base_point.x,
            base_point.y + f64::from(height),
            base_point.z,
        ));
        can_be_replaced(cx.world.as_dyn(), cell)
    })
}

/// Six samples along the line from the fox to the target, three blocks above each,
/// every one replaceable. Sample order matters: the first blocked column ends it.
fn is_path_clear(cx: &MobCtx<'_>, target: Vec3) -> bool {
    let origin = cx.base().pos;
    let east_span = target.x - origin.x;
    let north_span = target.z - origin.z;
    let gradient = north_span / east_span;
    (0..6).all(|step| {
        let point = sample_point_along_line(step, origin, east_span, north_span, gradient);
        sample_column_open(cx, point)
    })
}

/// `Mth.floor` of a position.
fn block_of(pos: Vec3) -> BlockPos {
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a coordinate")]
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// `Mth.rotLerp(part, from, to)`: `from + part × wrapDegrees(to − from)`, the wrap in
/// floats (a `rem_euclid` would round differently and keep 180 positive).
fn rot_lerp(part: f32, from: f32, to: f32) -> f32 {
    from + part * crate::entity::ai::control::wrap_degrees(to - from)
}

/// `getLastHurtByMob() != null`.
fn has_last_hurt_by(cx: &MobCtx<'_>) -> bool {
    cx.mob().mob.last_hurt_by_mob.is_some()
}

/// Whether a living entity is "alertable" for the fox: what makes it wary. Approximate:
/// players that are not trusted, creative or spectator; chickens and rabbits; monsters.
fn alertable(cx: &MobCtx<'_>) -> bool {
    let area = inflate(cx.base().bounding_box(), 12.0, 6.0, 12.0);
    let trusted = fox(cx).map_or([None; 2], |data| data.trusted);
    let players: Vec<(i32, u128, bool, bool)> = cx
        .world
        .players()
        .iter()
        .map(|p| {
            (
                p.entity_id,
                p.uuid,
                p.spectator,
                p.game_mode == plank_types::GameMode::Creative,
            )
        })
        .collect();
    let own = cx.id;
    let candidates = cx.living_in(&area, &mut |facts| facts.entity.id() != own);
    candidates.iter().any(|facts| {
        if facts.is_player {
            let id = facts.entity.id();
            let Some((_, uuid, spectator, creative)) =
                players.iter().find(|(player, ..)| *player == id)
            else {
                return false;
            };
            return !*spectator && !*creative && !trusted.iter().flatten().any(|t| t == uuid);
        }
        match crate::entity::types::type_name(facts.type_id) {
            Some("minecraft:chicken" | "minecraft:rabbit") => true,
            _ => crate::entity::mob::species::Species::for_type(facts.type_id).is_monster(),
        }
    })
}

/// The fox's `hasShelter`: no sky above its box top and a non-negative walk target there.
fn has_shelter(cx: &MobCtx<'_>) -> bool {
    let pos = block_of(Vec3::new(
        cx.base().pos.x,
        cx.base().bounding_box()[4],
        cx.base().pos.z,
    ));
    !can_see_sky(cx.world.as_dyn(), pos) && walk_target_value(cx, pos) >= 0.0
}

/// `Mob.hasControllingPassenger()`: a player riding it.
fn has_controlling_passenger(cx: &MobCtx<'_>) -> bool {
    crate::entity::mount::controlling_passenger(cx.world.as_dyn(), cx.id).is_some()
}

/// `Fox.FoxPounceGoal` (a `JumpGoal`): leaps at the target once the fox is fully crouched.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PounceGoal {}

impl PounceGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | JUMP
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FoxPounceGoal"
    }

    /// Fully crouched, with a target resolving to living prey still alive.
    fn crouched_over_living_prey(mob: &mut MobCtx<'_>) -> Option<(EntityRef, Vec3)> {
        if !fox(mob).is_some_and(|data| data.crouch_amount == MAX_CROUCH_AMOUNT) {
            return None;
        }
        let target = mob.target()?;
        let facts = mob.living(target)?;
        facts.alive.then_some((target, facts.pos))
    }

    /// A clear way to the prey leaps; a blocked way reroutes the fox towards its
    /// path and drops the crouch and interest built for the leap, refusing it.
    /// Gap: the prey's motion direction against the facing is not checked.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match Self::crouched_over_living_prey(cx.mob) {
            Some((_, prey_pos)) if is_path_clear(cx.mob, prey_pos) => true,
            Some((target, _)) => {
                cx.nav.create_path_to_entity(cx.mob, target, 0);
                set(cx.mob, |data| {
                    data.set_crouching(false);
                    data.set_interested(false);
                });
                false
            }
            None => false,
        }
    }

    /// `canContinueToUse`: a target while rising, pitched or airborne.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        // The faceplant veto reads only the fox's own flags, so it can go first.
        if fox(cx.mob).is_some_and(|data| data.faceplanted()) {
            return false;
        }
        let Some(prey) = cx.mob.target() else {
            return false;
        };
        if cx.mob.living(prey).is_none() {
            return false;
        }
        let body = cx.mob.base();
        let pitched = body.pitch.abs() >= 15.0;
        let vertical_square = body.motion.y * body.motion.y;
        let rising_fast = vertical_square >= 0.05;
        !body.on_ground || pitched || rising_fast
    }

    /// `isInterruptable`: no.
    pub fn is_interruptable(&self) -> bool {
        false
    }

    /// The velocity a leap adds between two points, scaled with its fixed rise.
    fn launch_velocity(from: Vec3, to: Vec3) -> Option<Vec3> {
        let (east, rise, north) = (to.x - from.x, to.y - from.y, to.z - from.z);
        let span = (east * east + rise * rise + north * north).sqrt();
        (span > 0.0).then_some(Vec3::new(east / span * 0.8, 0.9, north / span * 0.8))
    }

    /// Jump and mark the pounce, face the prey, then add the launch velocity to the
    /// motion component by component. The navigator stops last, target or not.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.mob.mob_mut().mob.body.jumping = true;
        set(cx.mob, |data| {
            data.set_pouncing(true);
            data.set_interested(false);
        });
        if let Some(facts) = cx.mob.target().and_then(|target| cx.mob.living(target)) {
            cx.look.set_look_at(
                facts.eye_pos.x,
                facts.eye_pos.y,
                facts.eye_pos.z,
                60.0,
                30.0,
            );
            let base = cx.mob.base();
            if let Some(push) = Self::launch_velocity(base.pos, facts.pos) {
                let motion = base.motion;
                cx.mob.base_mut().motion =
                    Vec3::new(motion.x + push.x, motion.y + push.y, motion.z + push.z);
            }
        }
        cx.nav.stop();
    }

    /// `stop`: every pounce state clears.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx.mob, |data| {
            data.set_crouching(false);
            data.crouch_amount = 0.0;
            data.crouch_amount_o = 0.0;
            data.set_interested(false);
            data.set_pouncing(false);
        });
    }

    /// The nose angle for the current motion, eased to level or aimed along travel.
    fn pitch_along_leap(mob: &MobCtx<'_>) -> f32 {
        let velocity = mob.base().motion;
        let mut nose_angle = mob.base().pitch;
        if velocity.y * velocity.y < 0.03 && nose_angle != 0.0 {
            nose_angle = rot_lerp(0.2, nose_angle, 0.0);
        } else {
            let ground_speed = (velocity.x * velocity.x + velocity.z * velocity.z).sqrt();
            let jumping = mob.mob().mob.body.jumping;
            let climb_multiplier = if jumping && velocity.y > 0.0 {
                6.5
            } else {
                1.0
            };
            let weighted_rise = velocity.y * climb_multiplier;
            let travel_len = (ground_speed * ground_speed + weighted_rise * weighted_rise).sqrt();
            if travel_len > 1.0e-5 {
                let sweep = (ground_speed / travel_len).clamp(-1.0, 1.0).acos();
                #[allow(clippy::cast_possible_truncation, reason = "an angle in degrees")]
                let aimed = ((-weighted_rise).signum() * sweep * 180.0
                    / f64::from(std::f32::consts::PI)) as f32;
                nose_angle = aimed;
            }
        }
        nose_angle
    }

    /// Watch the prey, follow the motion with the nose, then settle the contact.
    /// A faceplanted fox ends the tick before its pitch is rewritten; otherwise the
    /// pitch lands on the body before the hurt or the faceplant can overwrite it.
    /// Contact is a match: a hurt within reach, else a nose-down landing in snow
    /// faceplants, else nothing. The official plays no sound here.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let target = cx.mob.target();
        let prey = target.and_then(|target| cx.mob.living(target));
        if let Some(facts) = &prey {
            cx.look.set_look_at(
                facts.eye_pos.x,
                facts.eye_pos.y,
                facts.eye_pos.z,
                60.0,
                30.0,
            );
        }
        if fox(cx.mob).is_some_and(|data| data.faceplanted()) {
            return;
        }
        let nose_angle = Self::pitch_along_leap(cx.mob);
        cx.mob.base_mut().pitch = nose_angle;
        match (target, prey) {
            (Some(target), Some(facts)) if dist_sqr(cx.mob.base().pos, facts.pos).sqrt() <= 2.0 => {
                crate::entity::mob::attack::do_hurt_target(cx.mob, target);
            }
            _ if nose_angle > 0.0 => {
                let base = cx.mob.base();
                let snow_under =
                    plank_data::blocks::block_of_state(cx.mob.world.state(base.block_pos()))
                        .is_some_and(|block| block.name == "minecraft:snow");
                if base.on_ground && base.motion.y != 0.0 && snow_under {
                    cx.mob.base_mut().pitch = 60.0;
                    cx.mob.set_target(None, TargetReason::Unknown);
                    set(cx.mob, |data| data.set_faceplanted(true));
                }
            }
            _ => {}
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// The stalk posture: interest and crouch together, the interest written first.
fn stalk_posture(mob: &mut MobCtx<'_>, engaged: bool) {
    set(mob, |data| {
        data.set_interested(engaged);
        data.set_crouching(engaged);
    });
}

/// The stalk's prey when the target resolves and the line to it stands open.
fn reachable_prey(mob: &mut MobCtx<'_>) -> Option<EntityRef> {
    let target = mob.target()?;
    let facts = mob.living(target)?;
    is_path_clear(mob, facts.pos).then_some(target)
}

/// `StalkPreyGoal`: crouches and stalks a chicken or rabbit target further than six blocks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StalkGoal {}

impl StalkGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "StalkPreyGoal"
    }

    /// `canUse`: awake, an alive chicken or rabbit target more than six blocks away, not
    /// already crouching, interested or jumping.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = fox(cx.mob) else {
            return false;
        };
        if data.sleeping() {
            return false;
        }
        let Some(target) = cx.mob.target() else {
            return false;
        };
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        facts.alive
            && matches!(
                crate::entity::types::type_name(facts.type_id),
                Some("minecraft:chicken" | "minecraft:rabbit")
            )
            && dist_sqr(cx.mob.base().pos, facts.pos) > 36.0
            && !data.crouching()
            && !data.interested()
            && !cx.mob.mob().mob.body.jumping
    }

    /// `canContinueToUse`: the base default, `canUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: no sitting or faceplant.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx.mob, |data| {
            data.set_sitting(false);
            data.set_faceplanted(false);
        });
    }

    /// Ending the stalk, by what the prey amounts to: with an open way, crouch
    /// interested at a halt, gaze on the prey; without one, clear both poses.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match reachable_prey(cx.mob) {
            Some(target) => {
                stalk_posture(cx.mob, true);
                cx.nav.stop();
                look_at_target(cx, target);
            }
            None => stalk_posture(cx.mob, false),
        }
    }

    /// Gaze on the prey first, then close in by reach: inside six blocks the fox
    /// drops into the stalk posture at a halt, outside them it keeps walking, and
    /// a prey that no longer resolves ends the tick after the gaze.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(prey) = cx.mob.target() else {
            return;
        };
        look_at_target(cx, prey);
        let seen_prey = cx.mob.living(prey);
        let within_reach = seen_prey
            .as_ref()
            .is_some_and(|facts| dist_sqr(cx.mob.base().pos, facts.pos) <= 36.0);
        if within_reach {
            stalk_posture(cx.mob, true);
            cx.nav.stop();
        } else if seen_prey.is_some() {
            cx.nav.move_to_entity(cx.mob, prey, 1.5);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// Looks at the target entity with the fox's head limits.
fn look_at_target(cx: &mut AiCx<'_, '_>, target: EntityRef) {
    let Some(facts) = cx.mob.living(target) else {
        return;
    };
    let y_max = crate::entity::mob::kinds::max_head_yaw(cx.mob.mob());
    let x_max = crate::entity::mob::kinds::max_head_pitch(cx.mob.mob());
    cx.look.set_look_at(
        facts.eye_pos.x,
        facts.eye_pos.y,
        facts.eye_pos.z,
        y_max,
        x_max,
    );
}

/// `Fox.SleepGoal`: sleeps in the day, sheltered, when nothing is alertable.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SleepGoal {
    /// `countdown` (vanilla draws it in the constructor; drawn lazily here, a known gap).
    pub countdown: i32,
    /// Whether the initial countdown was drawn.
    pub initialized: bool,
}

impl SleepGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK | JUMP
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "SleepGoal"
    }

    /// `canUse`: no movement input, and either sleepable or already sleeping.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let body = cx.mob.mob().mob.body;
        if body.xxa != 0.0 || body.yya != 0.0 || body.zza != 0.0 {
            return false;
        }
        if !self.initialized {
            self.initialized = true;
            self.countdown = cx.mob.e().next_int(reduced_tick_delay(140));
        }
        self.can_sleep(cx) || fox(cx.mob).is_some_and(|data| data.sleeping())
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_sleep(cx)
    }

    /// One condition, once the countdown is spent: bright outside, sheltered,
    /// nothing alertable around, and not in powder snow, in that order. A positive
    /// countdown alone spends itself and refuses.
    fn can_sleep(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if self.countdown > 0 {
            self.countdown -= 1;
            return false;
        }
        // The powder-snow term is the inside pass's flag on the entity, not the
        // block at the feet.
        is_bright_outside(cx.mob)
            && has_shelter(cx.mob)
            && !alertable(cx.mob)
            && !cx.mob.base().in_powder_snow
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `stop`: the next countdown from `E`, every state cleared.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.countdown = cx.mob.e().next_int(reduced_tick_delay(140));
        clear_states(cx.mob);
    }

    /// `start`: sleeps, stops the navigation and the movement.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx.mob, |data| {
            data.set_sitting(false);
            data.set_crouching(false);
            data.set_interested(false);
            data.set_sleeping(true);
        });
        cx.mob.mob_mut().mob.body.jumping = false;
        cx.nav.stop();
        let pos = cx.mob.base().pos;
        cx.moves.set_wanted_position(pos.x, pos.y, pos.z, 0.0);
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Fox.PerchAndSearchGoal`: sits and looks around in random directions.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PerchAndSearchGoal {
    /// `relX`.
    pub rel_x: f64,
    /// `relZ`.
    pub rel_z: f64,
    /// `lookTime`.
    pub look_time: i32,
    /// `looksRemaining`.
    pub looks_remaining: i32,
}

impl PerchAndSearchGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "PerchAndSearchGoal"
    }

    /// `canUse`: nothing hurt it, a two percent draw, awake, no target, navigation done,
    /// nothing alertable, not pouncing or crouching. The draw is second, as in the source.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if has_last_hurt_by(cx.mob) {
            return false;
        }
        if cx.mob.e().next_float() >= 0.02 {
            return false;
        }
        let Some(data) = fox(cx.mob) else {
            return false;
        };
        !data.sleeping()
            && cx.mob.target().is_none()
            && cx.nav.is_done()
            && !alertable(cx.mob)
            && !data.pouncing()
            && !data.crouching()
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, _cx: &mut AiCx<'_, '_>) -> bool {
        self.looks_remaining > 0
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the first look, two to four looks, sitting, navigation stopped.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.reset_look(cx);
        self.looks_remaining = 2 + cx.mob.e().next_int(3);
        set(cx.mob, |data| data.set_sitting(true));
        cx.nav.stop();
    }

    /// `stop`: stands up.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx.mob, |data| data.set_sitting(false));
    }

    /// Run the gaze timer by its value: time still in hand just counts down, a
    /// spent timer spends one of the remaining looks and draws the next direction
    /// and duration. The gaze then follows the direction, fresh-drawn or kept, at
    /// eye height within the head limits, yaw limit read before the pitch limit.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self.look_time {
            left if left > 1 => self.look_time = left - 1,
            _ => {
                self.looks_remaining -= 1;
                self.reset_look(cx);
            }
        }
        let base = cx.mob.base().pos;
        let eyes = cx.mob.eye_pos();
        let y_max = crate::entity::mob::kinds::max_head_yaw(cx.mob.mob());
        let x_max = crate::entity::mob::kinds::max_head_pitch(cx.mob.mob());
        cx.look.set_look_at(
            base.x + self.rel_x,
            eyes.y,
            base.z + self.rel_z,
            y_max,
            x_max,
        );
    }

    /// `resetLook`: a random direction and 40 to 49 ticks of looking.
    fn reset_look(&mut self, cx: &mut AiCx<'_, '_>) {
        let rnd = std::f64::consts::TAU * cx.mob.e().next_double();
        self.rel_x = rnd.cos();
        self.rel_z = rnd.sin();
        self.look_time = adjusted_tick_delay(false, 80 + cx.mob.e().next_int(20));
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Fox.SeekShelterGoal` (a `FleeSunGoal`): hides from a thunderstorm or the day sun.
#[derive(Debug, Clone, PartialEq)]
pub struct SeekShelterGoal {
    /// `interval` (`reducedTickDelay(100)` at first, then 100).
    pub interval: i32,
    /// The hiding place found by `canUse`.
    pub wanted: Vec3,
    /// `speedModifier`.
    pub speed: f64,
}

impl Default for SeekShelterGoal {
    fn default() -> Self {
        Self {
            interval: reduced_tick_delay(100),
            wanted: Vec3::ZERO,
            speed: 1.25,
        }
    }
}

impl SeekShelterGoal {
    /// `new SeekShelterGoal(speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            ..Self::default()
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "SeekShelterGoal"
    }

    /// Awake and targetless to begin with, then matched on thunder and interval:
    /// a thunderstorm under the sky searches at once, a running interval only
    /// counts down, and a lapsed one resets before the bright-and-sky chain, with
    /// the hiding-place search last.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if fox(cx.mob).is_some_and(|data| data.sleeping()) || cx.mob.target().is_some() {
            return false;
        }
        let fox_block = cx.mob.base().block_pos();
        let storm_ahead =
            cx.mob.environment().thundering && can_see_sky(cx.mob.world.as_dyn(), fox_block);
        match (storm_ahead, self.interval > 0) {
            (true, _) => self.set_wanted_pos(cx),
            (_, true) => {
                self.interval -= 1;
                false
            }
            (false, false) => {
                self.interval = 100;
                is_bright_outside(cx.mob)
                    && can_see_sky(cx.mob.world.as_dyn(), fox_block)
                    && self.set_wanted_pos(cx)
            }
        }
    }

    /// `FleeSunGoal.setWantedPos`: ten tries of `E` offsets (x and z -10..9, y -3..2) for a
    /// position without sky whose walk target value is negative.
    fn set_wanted_pos(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let origin = cx.mob.base().block_pos();
        for _ in 0..10 {
            let random = cx.mob.e();
            let dx = random.next_int(20) - 10;
            let dy = random.next_int(6) - 3;
            let dz = random.next_int(20) - 10;
            let pos = BlockPos::new(origin.x + dx, origin.y + dy, origin.z + dz);
            if !can_see_sky(cx.mob.world.as_dyn(), pos) && walk_target_value(cx.mob, pos) < 0.0 {
                self.wanted = Vec3::new(
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.5,
                );
                return true;
            }
        }
        false
    }

    /// `canContinueToUse`: the navigation is not done.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !cx.nav.is_done()
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: every state cleared, then walk to the hiding place.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        clear_states(cx.mob);
        let Vec3 { x, y, z } = self.wanted;
        cx.nav.move_to_pos(cx.mob, x, y, z, self.speed);
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Fox.FoxFloatGoal`: floats, then clears every pose state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FoxFloatGoal {
    /// The shared float goal (its tick and flags).
    pub inner: FloatGoal,
}

impl FoxFloatGoal {
    /// `new FoxFloatGoal(mob)`.
    pub fn new(nav: &mut dyn Navigator) -> Self {
        Self {
            inner: FloatGoal::new(nav),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FoxFloatGoal"
    }

    /// `canUse`: in water deeper than a quarter block (not the eye-height rule) or in lava.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        fluid_height(cx.mob, true) > 0.25 || fluid_height(cx.mob, false) > 0.0
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: every pose state clears.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.start(cx);
        clear_states(cx.mob);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`: the shared jump draw.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

/// `ClimbOnTopOfPowderSnowGoal`: jumps while inside powder snow it can walk on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClimbOnTopOfPowderSnowGoal {}

impl ClimbOnTopOfPowderSnowGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        JUMP
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "ClimbOnTopOfPowderSnowGoal"
    }

    /// `canUse`: in powder snow (the inside pass's flag, this tick or the last: the goal ticks
    /// before the move that sets it), the type in `#minecraft:powder_snow_walkable_mobs`, and
    /// the block above powder snow or without a collision.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        use crate::blocks::families::state;
        let feet = cx.mob.base().block_pos();
        let above = BlockPos::new(feet.x, feet.y + 1, feet.z);
        let in_powder = cx.mob.base().in_powder_snow || cx.mob.base().was_in_powder_snow;
        if !in_powder
            || !crate::entity::mob::tick::type_tagged(
                cx.mob.type_id(),
                "minecraft:powder_snow_walkable_mobs",
            )
        {
            return false;
        }
        state::name(cx.mob.world.state(above)) == "minecraft:powder_snow"
            || can_be_replaced(cx.mob.world.as_dyn(), above)
    }

    /// `canContinueToUse`: the base default, `canUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: jump.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.jump.jump();
    }

    /// `requiresUpdateEveryTick`: yes.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// `Fox.FaceplantGoal`: waits out the faceplant.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FaceplantGoal {
    /// `countdown`.
    pub countdown: i32,
}

impl FaceplantGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        LOOK | JUMP | MOVE
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FaceplantGoal"
    }

    /// `canUse`: faceplanted.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        fox(cx.mob).is_some_and(|data| data.faceplanted())
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx) && self.countdown > 0
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: forty ticks, halved because the goal does not update every tick.
    pub fn start(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.countdown = adjusted_tick_delay(false, 40);
    }

    /// `stop`: the faceplant ends.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx.mob, |data| data.set_faceplanted(false));
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.countdown -= 1;
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Fox.FoxPanicGoal`: the shared panic, but never while defending.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FoxPanicGoal {
    /// The shared panic goal.
    pub inner: PanicGoal,
}

impl FoxPanicGoal {
    /// `new FoxPanicGoal(speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            inner: PanicGoal::new(speed),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FoxPanicGoal"
    }

    /// `canUse`: not defending, then the shared panic.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !fox(cx.mob).is_some_and(|data| data.defending()) && self.inner.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        self.inner.is_interruptable()
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

/// `Fox.FoxBreedGoal`: the shared breed, clearing both foxes' states first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FoxBreedGoal {
    /// The shared breed goal.
    pub inner: BreedGoal,
}

impl FoxBreedGoal {
    /// `new FoxBreedGoal(speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            inner: BreedGoal::new(speed),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FoxBreedGoal"
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        self.inner.is_interruptable()
    }

    /// `start`: both foxes' pose states clear, then the shared start.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        clear_states(cx.mob);
        if let Some(partner) = self.inner.partner {
            set_in_other(cx, partner, FoxData::clear_states);
        }
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

/// Changes the fox fields of the stored mob `id` and writes its synched values.
fn set_in_other(cx: &mut AiCx<'_, '_>, id: i32, f: impl FnOnce(&mut FoxData)) {
    let Some(entity) = cx.mob.world.context().entities.get_mut(id) else {
        return;
    };
    let type_id = entity.base.type_id;
    let Some(crate::entity::EntityKind::Mob(mob)) = Some(&mut entity.kind) else {
        return;
    };
    let Some(data) = super::data_mut(&mut mob.species) else {
        return;
    };
    f(data);
    let data = data.clone();
    super::sync_data(type_id, &data, &mut entity.base.data);
}

/// `Fox.FoxMeleeAttackGoal`: the shared melee with the pose gates.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FoxMeleeAttackGoal {
    /// The shared melee goal.
    pub inner: MeleeAttackGoal,
}

impl FoxMeleeAttackGoal {
    /// `new FoxMeleeAttackGoal(speed, trackTarget)`.
    pub fn new(speed: f64, track: bool) -> Self {
        Self {
            inner: MeleeAttackGoal::new(MeleeKind::Fox, speed, track),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FoxMeleeAttackGoal"
    }

    /// `canUse`: not sitting, sleeping, crouching or faceplanted, then the shared melee.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = fox(cx.mob) else {
            return false;
        };
        if data.sitting() || data.sleeping() || data.crouching() || data.faceplanted() {
            return false;
        }
        self.inner.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        self.inner.is_interruptable()
    }

    /// `start`: not interested, then the shared start.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx.mob, |data| data.set_interested(false));
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

/// `Fox.FoxFollowParentGoal`: the shared follow, but not while defending.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FoxFollowParentGoal {
    /// The shared follow-parent goal.
    pub inner: FollowParentGoal,
}

impl FoxFollowParentGoal {
    /// `new FoxFollowParentGoal(fox, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            inner: FollowParentGoal::new(speed),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FoxFollowParentGoal"
    }

    /// `canUse`: not defending, then the shared follow.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !fox(cx.mob).is_some_and(|data| data.defending()) && self.inner.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !fox(cx.mob).is_some_and(|data| data.defending()) && self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        self.inner.is_interruptable()
    }

    /// `start`: the pose states clear, then the shared start.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        clear_states(cx.mob);
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

/// `Fox.FoxStrollThroughVillageGoal`: the night stroll through a village.
#[derive(Debug, Clone, PartialEq)]
pub struct FoxStrollThroughVillageGoal {
    /// `interval` (`reducedTickDelay(200)`).
    pub interval: i32,
    /// `wantedPos`, when a village stroll found one.
    pub wanted: Option<BlockPos>,
}

impl Default for FoxStrollThroughVillageGoal {
    fn default() -> Self {
        Self {
            interval: reduced_tick_delay(200),
            wanted: None,
        }
    }
}

impl FoxStrollThroughVillageGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FoxStrollThroughVillageGoal"
    }

    /// `canUse`: no controlling passenger, night, the interval draw, a village within 6
    /// sections and a land position towards it, then a fox free to move.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if has_controlling_passenger(cx.mob) {
            return false;
        }
        if is_bright_outside(cx.mob) {
            return false;
        }
        if cx.mob.e().next_int(self.interval) != 0 {
            return false;
        }
        let pos = cx.mob.base().block_pos();
        if cx.mob.world.poi_sections_to_village(pos.section()) > 6 {
            return false;
        }
        let land = random_pos::land_pos_with_weight(cx.mob, &*cx.nav, 15, 7, |mob, at| {
            -f64::from(mob.world.poi_sections_to_village(at.section()))
        });
        self.wanted = land.map(block_of);
        self.wanted.is_some() && can_stroll(cx.mob)
    }

    /// `canContinueToUse`: still walking to the wanted position.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.wanted.is_some()
            && !cx.nav.is_done()
            && cx.nav.target_pos() == self.wanted
            && can_stroll(cx.mob)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the pose states clear first.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        clear_states(cx.mob);
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: once the walk is over and still far, a step of 10 blocks towards a point
    /// short of the wanted position, else a random one.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(wanted) = self.wanted else {
            return;
        };
        let here = cx.mob.base().pos;
        if !cx.nav.is_done() || closer_to_center_than(wanted, here, 10.0) {
            return;
        }
        let far = bottom_center(wanted);
        let (x, y, z) = (
            (here.x - far.x) * 0.4 + far.x - here.x,
            (here.y - far.y) * 0.4 + far.y - here.y,
            (here.z - far.z) * 0.4 + far.z - here.z,
        );
        let length = (x * x + y * y + z * z).sqrt();
        let scale = if length < f64::from(1.0e-5_f32) {
            0.0
        } else {
            10.0 / length
        };
        let step = block_of(Vec3::new(
            x * scale + here.x,
            y * scale + here.y,
            z * scale + here.z,
        ));
        if !walk_to_surface(cx, step) {
            let at = cx.mob.base().block_pos();
            let dx = -8 + cx.mob.e().next_int(16);
            let dz = -8 + cx.mob.e().next_int(16);
            walk_to_surface(cx, BlockPos::new(at.x + dx, at.y, at.z + dz));
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `canFoxMove` of the village stroll.
fn can_stroll(cx: &MobCtx<'_>) -> bool {
    cx.target().is_none()
        && fox(cx).is_some_and(|data| !data.sleeping() && !data.sitting() && !data.defending())
}

/// Walks to the surface (`MOTION_BLOCKING_NO_LEAVES`) of `column`; whether a path was found.
fn walk_to_surface(cx: &mut AiCx<'_, '_>, column: BlockPos) -> bool {
    let y = motion_blocking_no_leaves(cx.mob.world.as_dyn(), column.x, column.z);
    cx.nav.move_to_pos(
        cx.mob,
        f64::from(column.x),
        f64::from(y),
        f64::from(column.z),
        1.0,
    )
}

/// `Fox.FoxEatBerriesGoal` (`MoveToBlockGoal`): walks to a sweet berry bush or glow berry
/// vine and picks it under `mob_griefing`.
#[derive(Debug, Clone, PartialEq)]
pub struct EatBerriesGoal {
    /// `speedModifier`.
    pub speed: f64,
    /// `searchRange`.
    pub search_range: i32,
    /// `verticalSearchRange`.
    pub vertical_search_range: i32,
    /// `nextStartTick`.
    pub next_start_tick: i32,
    /// `tryTicks`.
    pub try_ticks: i32,
    /// `maxStayTicks`.
    pub max_stay_ticks: i32,
    /// `blockPos`.
    pub block_pos: BlockPos,
    /// `reachedTarget`.
    pub reached_target: bool,
    /// `ticksWaited`.
    pub ticks_waited: i32,
}

impl EatBerriesGoal {
    /// `new FoxEatBerriesGoal(speed, searchRange, verticalSearchRange)`.
    pub fn new(speed: f64, search_range: i32, vertical_search_range: i32) -> Self {
        Self {
            speed,
            search_range,
            vertical_search_range,
            next_start_tick: 0,
            try_ticks: 0,
            max_stay_ticks: 0,
            block_pos: BlockPos::new(0, 0, 0),
            reached_target: false,
            ticks_waited: 0,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | JUMP
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FoxEatBerriesGoal"
    }

    /// `canUse`: awake, then the move-to-block search.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if fox(cx.mob).is_some_and(|data| data.sleeping()) {
            return false;
        }
        if self.next_start_tick > 0 {
            self.next_start_tick -= 1;
            return false;
        }
        self.next_start_tick = reduced_tick_delay(200 + cx.mob.e().next_int(200));
        self.find_nearest_block(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.try_ticks >= -self.max_stay_ticks
            && self.try_ticks <= 1200
            && Self::is_valid_target(cx, self.block_pos)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the walk, the stay cap and the sitting clear.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.ticks_waited = 0;
        set(cx.mob, |data| data.set_sitting(false));
        self.move_mob_to_block(cx);
        self.try_ticks = 0;
        let inner = cx.mob.e().next_int(1200);
        self.max_stay_ticks = cx.mob.e().next_int(inner + 1200) + 1200;
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: the wait at the block, the sniff while walking, then the walk.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if self.reached_target {
            if self.ticks_waited >= 40 {
                self.on_reached_target(cx);
            } else {
                self.ticks_waited += 1;
            }
        } else if cx.mob.e().next_float() < 0.05
            && let Some(sound) = crate::entity::mob::sounds::sound_id("minecraft:entity.fox.sniff")
        {
            cx.mob.sound(sound, 1.0, 1.0);
        }
        // `MoveToBlockGoal.tick`.
        let target = BlockPos::new(self.block_pos.x, self.block_pos.y + 1, self.block_pos.z);
        let center = Vec3::new(
            f64::from(target.x) + 0.5,
            f64::from(target.y) + 0.5,
            f64::from(target.z) + 0.5,
        );
        if dist_sqr(cx.mob.base().pos, center) >= 1.0 {
            self.reached_target = false;
            self.try_ticks += 1;
            if self.try_ticks % 100 == 0 {
                self.move_mob_to_block(cx);
            }
        } else {
            self.reached_target = true;
            self.try_ticks -= 1;
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }

    /// `moveMobToBlock`.
    fn move_mob_to_block(&mut self, cx: &mut AiCx<'_, '_>) {
        let block = self.block_pos;
        cx.nav.move_to_pos(
            cx.mob,
            f64::from(block.x) + 0.5,
            f64::from(block.y) + 1.0,
            f64::from(block.z) + 0.5,
            self.speed,
        );
    }

    /// `isValidTarget`: a sweet berry bush of age 2 or more, or a cave vine with glow
    /// berries.
    fn is_valid_target(cx: &mut AiCx<'_, '_>, pos: BlockPos) -> bool {
        let block = cx.mob.world.state(pos);
        let name = state::name(block);
        if name == "minecraft:sweet_berry_bush" {
            state::get(block, "age")
                .and_then(|age| age.parse::<i32>().ok())
                .is_some_and(|age| age >= 2)
        } else {
            name.contains("cave_vines") && state::get_bool(block, "berries")
        }
    }

    /// `findNearestBlock`: the rings and layers in vanilla's order.
    fn find_nearest_block(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let origin = cx.mob.base().block_pos();
        let mut y = 0;
        while y <= self.vertical_search_range {
            for r in 0..self.search_range {
                let mut x = 0;
                while x <= r {
                    let mut z = if x < r && x > -r { r } else { 0 };
                    while z <= r {
                        let pos = BlockPos::new(origin.x + x, origin.y + y - 1, origin.z + z);
                        if crate::entity::ai::goal::target::within_home(cx.mob, pos)
                            && Self::is_valid_target(cx, pos)
                        {
                            self.block_pos = pos;
                            return true;
                        }
                        z = if z > 0 { -z } else { 1 - z };
                    }
                    x = if x > 0 { -x } else { 1 - x };
                }
            }
            y = if y > 0 { -y } else { 1 - y };
        }
        false
    }

    /// `onReachedTarget`: under `mob_griefing`, pick the berries.
    fn on_reached_target(&mut self, cx: &mut AiCx<'_, '_>) {
        if !cx.mob.rules().mob_griefing {
            return;
        }
        let pos = self.block_pos;
        let block = cx.mob.world.state(pos);
        let name = state::name(block);
        if name == "minecraft:sweet_berry_bush" {
            self.pick_sweet_berries(cx, block);
        } else if name.contains("cave_vines") && state::get_bool(block, "berries") {
            self.pick_glow_berry(cx, block);
        }
    }

    /// `pickSweetBerries`: the age back to 1, one to three berries (one more at age 3), the
    /// first into an empty mouth, the rest dropped.
    fn pick_sweet_berries(&mut self, cx: &mut AiCx<'_, '_>, block: u16) {
        let age = crate::blocks::families::state::get(block, "age")
            .and_then(|age| age.parse::<i32>().ok())
            .unwrap_or(0);
        let new = crate::blocks::families::state::with(block, "age", "1");
        let mut count = 1 + cx.mob.l().next_int_bounded(2) + i32::from(age == 3);
        let mouth = cx
            .mob
            .mob()
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .clone();
        let berries = ItemId::from_name("minecraft:sweet_berries").unwrap_or(ItemId::AIR);
        if mouth.is_empty() {
            let one = ItemStack::of(berries, 1);
            crate::entity::mob::pickup::replace_item_slot(cx.mob, EquipmentSlot::Mainhand, one);
            count -= 1;
        }
        if count > 0 {
            let pos = self.block_pos;
            let stack = ItemStack::of(berries, count);
            crate::entity::mob::kinds::chicken::spawn_at(
                cx.mob,
                stack,
                Vec3::new(
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 0.5,
                    f64::from(pos.z) + 0.5,
                ),
            );
        }
        if let Some(sound) =
            crate::entity::mob::sounds::sound_id("minecraft:block.sweet_berry_bush.pick_berries")
        {
            cx.mob.sound(sound, 1.0, 1.0);
        }
        let pos = self.block_pos;
        cx.mob
            .set_block(pos, new, crate::world::flags::UpdateFlags::CLIENTS);
        let context = GameEventContext::of(EntityRef::Stored(cx.mob.id));
        cx.mob
            .world
            .post_game_event(GameEvent::BLOCK_CHANGE, block_center(pos), &context);
    }

    /// `pickGlowBerry` (`CaveVines.use`): the vine loses its berries, the loot drops, the
    /// pick sound plays with a random pitch.
    fn pick_glow_berry(&mut self, cx: &mut AiCx<'_, '_>, block: u16) {
        // `CaveVines.use(fox, ...)`, with the level random.
        let pos = self.block_pos;
        let picker = crate::entity::EntityRef::Stored(cx.mob.id);
        let mut random = cx.mob.world.context().random.clone();
        crate::growth::growing::drop_glow_berries(cx.mob.world, &mut random, pos, block);
        // Written back before the block changes, whose updates draw from the same random.
        cx.mob.world.context().random = random;
        crate::growth::growing::clear_glow_berries(cx.mob.world, pos, block, picker);
    }
}

/// `Fox.FoxSearchForItemsGoal`: walks to a nearby loose item when its mouth is empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchForItemsGoal {}

impl SearchForItemsGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FoxSearchForItemsGoal"
    }

    /// `canUse`: empty mouth, no target or last hurt, can move, one in five draws, and an
    /// item nearby.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !mouth_empty(cx.mob) || cx.mob.target().is_some() || has_last_hurt_by(cx.mob) {
            return false;
        }
        if !fox(cx.mob).is_some_and(|data| data.can_move()) {
            return false;
        }
        if cx.mob.e().next_int(reduced_tick_delay(10)) != 0 {
            return false;
        }
        !nearby_items(cx.mob).is_empty()
    }

    /// `canContinueToUse`: the base default, `canUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: walk to the first item.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Some(item) = nearby_items(cx.mob).first().copied() {
            cx.nav.move_to_entity(cx.mob, item, 1.2);
        }
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: keep walking while the mouth stays empty.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if !mouth_empty(cx.mob) {
            return;
        }
        if let Some(item) = nearby_items(cx.mob).first().copied() {
            cx.nav.move_to_entity(cx.mob, item, 1.2);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// Whether the fox's mouth (main hand) is empty.
fn mouth_empty(cx: &MobCtx<'_>) -> bool {
    cx.mob()
        .mob
        .equipment
        .get(EquipmentSlot::Mainhand)
        .is_empty()
}

/// `getEntitiesOfClass(ItemEntity.class, box.inflate(8), ALLOWED_ITEMS)`: the alive items
/// without a pickup delay, in the store's query order.
fn nearby_items(cx: &MobCtx<'_>) -> Vec<EntityRef> {
    let mut aabb = cx.base().bounding_box();
    for i in [0, 1, 2] {
        aabb[i] -= 8.0;
    }
    for i in [3, 4, 5] {
        aabb[i] += 8.0;
    }
    cx.world
        .context_ref()
        .entities
        .query(&aabb, |_| true)
        .into_iter()
        .filter_map(|entry| match entry {
            crate::entity::index::IndexEntry::Entity(id) => Some(id),
            crate::entity::index::IndexEntry::Player(_) => None,
        })
        .filter(|id| {
            cx.world
                .context_ref()
                .entities
                .get(*id)
                .is_some_and(|entity| {
                    entity.base.is_alive()
                        && matches!(&entity.kind, crate::entity::EntityKind::Item(item)
                            if item.pickup_delay == 0 && !item.stack().is_empty())
                })
        })
        .map(EntityRef::Stored)
        .collect()
}

/// `Fox.FoxLookAtPlayerGoal`: the shared look at a player, but not while faceplanted or
/// interested.
#[derive(Debug, Clone, PartialEq)]
pub struct FoxLookAtPlayerGoal {
    /// The shared look goal.
    pub inner: LookAtPlayerGoal,
}

impl Default for FoxLookAtPlayerGoal {
    fn default() -> Self {
        Self {
            inner: LookAtPlayerGoal::new(EntityClass::Player, 24.0),
        }
    }
}

impl FoxLookAtPlayerGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FoxLookAtPlayerGoal"
    }

    /// `canUse`: not faceplanted or interested, then the shared look.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = fox(cx.mob) else {
            return false;
        };
        if data.faceplanted() || data.interested() {
            return false;
        }
        self.inner.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = fox(cx.mob) else {
            return false;
        };
        if data.faceplanted() || data.interested() {
            return false;
        }
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        self.inner.is_interruptable()
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        self.inner.requires_update_every_tick()
    }
}

/// `Fox.DefendTrustedTargetGoal`: attacks whoever recently hurt a trusted entity.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DefendTrustedTargetGoal {
    /// `randomInterval` (10).
    pub random_interval: i32,
    /// `timestamp`: the trusted entity's last-hurt-by stamp already handled.
    pub timestamp: i32,
    /// `trustedLastHurtBy`.
    pub trusted_last_hurt_by: Option<EntityRef>,
    /// `trustedLastHurt`.
    pub trusted_last_hurt: Option<EntityRef>,
}

impl DefendTrustedTargetGoal {
    /// `new DefendTrustedTargetGoal(...)`: the interval is 10.
    pub fn new() -> Self {
        Self {
            random_interval: 10,
            ..Self::default()
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "DefendTrustedTargetGoal"
    }

    /// `canUse`: the interval draw, then each trusted entity's recent attacker.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if self.random_interval > 0 && cx.mob.e().next_int(self.random_interval) != 0 {
            return false;
        }
        let trusted = fox(cx.mob).map_or([None; 2], |data| data.trusted);
        for uuid in trusted.iter().flatten() {
            let Some(entity) = entity_of_uuid(cx.mob, *uuid) else {
                continue;
            };
            let Some((attacker, stamp)) = last_hurt_by_of(cx.mob, entity) else {
                continue;
            };
            self.trusted_last_hurt = Some(entity);
            self.trusted_last_hurt_by = Some(attacker);
            if stamp != self.timestamp
                && cx
                    .mob
                    .living(attacker)
                    .is_some_and(|facts| crate::entity::ai::targeting::can_attack(cx.mob, &facts))
            {
                return true;
            }
        }
        false
    }

    /// `canContinueToUse`: the shared target rule.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(target) = cx.mob.target() else {
            return false;
        };
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        facts.alive && crate::entity::ai::targeting::can_attack(cx.mob, &facts)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: target the attacker, remember the stamp, growl, defend and wake up.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let target = self.trusted_last_hurt_by;
        cx.mob
            .set_target(target, TargetReason::TargetAttackedEntity);
        if let Some(trusted) = self.trusted_last_hurt
            && let Some((_, stamp)) = last_hurt_by_of(cx.mob, trusted)
        {
            self.timestamp = stamp;
        }
        if let Some(sound) = crate::entity::mob::sounds::sound_id("minecraft:entity.fox.aggro") {
            cx.mob.sound(sound, 1.0, 1.0);
        }
        set(cx.mob, |data| data.set_defending(true));
        set(cx.mob, |data| data.set_sleeping(false));
    }

    /// `stop`: the shared target stop (no target).
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.mob.set_target(None, TargetReason::ForgotTarget);
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// The loaded entity with `uuid`: a player of the level first, then a stored entity.
fn entity_of_uuid(cx: &MobCtx<'_>, uuid: u128) -> Option<EntityRef> {
    if let Some(player) = cx.world.players().iter().find(|player| player.uuid == uuid) {
        return Some(EntityRef::Player(player.entity_id));
    }
    cx.world
        .context_ref()
        .entities
        .id_of_uuid(uuid)
        .map(EntityRef::Stored)
}

/// The last attacker of the stored or player entity `entity`: `(attacker, stamp)`.
fn last_hurt_by_of(cx: &MobCtx<'_>, entity: EntityRef) -> Option<(EntityRef, i32)> {
    match entity {
        EntityRef::Player(id) => cx.players.living(id).and_then(|living| living.last_hurt_by),
        EntityRef::Stored(id) => {
            cx.world
                .context_ref()
                .entities
                .get(id)
                .and_then(|entity| match &entity.kind {
                    crate::entity::EntityKind::Mob(mob) => mob.mob.last_hurt_by_mob,
                    _ => None,
                })
        }
    }
}

/// One fox goal: the method set a `GoalKind` entry needs.
#[derive(Debug, Clone, PartialEq)]
pub enum FoxGoal {
    /// `Fox.FoxFloatGoal`.
    Float(FoxFloatGoal),
    /// `ClimbOnTopOfPowderSnowGoal`.
    Climb(ClimbOnTopOfPowderSnowGoal),
    /// `Fox.FaceplantGoal`.
    Faceplant(FaceplantGoal),
    /// `Fox.FoxPanicGoal`.
    Panic(FoxPanicGoal),
    /// `Fox.FoxBreedGoal`.
    Breed(FoxBreedGoal),
    /// `Fox.StalkPreyGoal`.
    Stalk(StalkGoal),
    /// `Fox.FoxPounceGoal`.
    Pounce(PounceGoal),
    /// `Fox.SeekShelterGoal`.
    SeekShelter(SeekShelterGoal),
    /// `Fox.FoxMeleeAttackGoal`.
    Melee(FoxMeleeAttackGoal),
    /// `Fox.SleepGoal`.
    Sleep(SleepGoal),
    /// `Fox.FoxFollowParentGoal`.
    FollowParent(FoxFollowParentGoal),
    /// `Fox.FoxStrollThroughVillageGoal`.
    StrollThroughVillage(FoxStrollThroughVillageGoal),
    /// `Fox.FoxEatBerriesGoal`.
    EatBerries(EatBerriesGoal),
    /// `Fox.FoxSearchForItemsGoal`.
    SearchForItems(SearchForItemsGoal),
    /// `Fox.FoxLookAtPlayerGoal`.
    LookAtPlayer(FoxLookAtPlayerGoal),
    /// `Fox.PerchAndSearchGoal`.
    PerchAndSearch(PerchAndSearchGoal),
    /// `Fox.DefendTrustedTargetGoal`.
    DefendTrusted(DefendTrustedTargetGoal),
}

impl FoxGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Float(goal) => goal.flags(),
            Self::Climb(goal) => goal.flags(),
            Self::Faceplant(goal) => goal.flags(),
            Self::Panic(goal) => goal.flags(),
            Self::Breed(goal) => goal.flags(),
            Self::Stalk(goal) => goal.flags(),
            Self::Pounce(goal) => goal.flags(),
            Self::SeekShelter(goal) => goal.flags(),
            Self::Melee(goal) => goal.flags(),
            Self::Sleep(goal) => goal.flags(),
            Self::FollowParent(goal) => goal.flags(),
            Self::StrollThroughVillage(goal) => goal.flags(),
            Self::EatBerries(goal) => goal.flags(),
            Self::SearchForItems(goal) => goal.flags(),
            Self::LookAtPlayer(goal) => goal.flags(),
            Self::PerchAndSearch(goal) => goal.flags(),
            Self::DefendTrusted(goal) => goal.flags(),
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Float(goal) => goal.java_name(),
            Self::Climb(goal) => goal.java_name(),
            Self::Faceplant(goal) => goal.java_name(),
            Self::Panic(goal) => goal.java_name(),
            Self::Breed(goal) => goal.java_name(),
            Self::Stalk(goal) => goal.java_name(),
            Self::Pounce(goal) => goal.java_name(),
            Self::SeekShelter(goal) => goal.java_name(),
            Self::Melee(goal) => goal.java_name(),
            Self::Sleep(goal) => goal.java_name(),
            Self::FollowParent(goal) => goal.java_name(),
            Self::StrollThroughVillage(goal) => goal.java_name(),
            Self::EatBerries(goal) => goal.java_name(),
            Self::SearchForItems(goal) => goal.java_name(),
            Self::LookAtPlayer(goal) => goal.java_name(),
            Self::PerchAndSearch(goal) => goal.java_name(),
            Self::DefendTrusted(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Float(goal) => goal.can_use(cx),
            Self::Climb(goal) => goal.can_use(cx),
            Self::Faceplant(goal) => goal.can_use(cx),
            Self::Panic(goal) => goal.can_use(cx),
            Self::Breed(goal) => goal.can_use(cx),
            Self::Stalk(goal) => goal.can_use(cx),
            Self::Pounce(goal) => goal.can_use(cx),
            Self::SeekShelter(goal) => goal.can_use(cx),
            Self::Melee(goal) => goal.can_use(cx),
            Self::Sleep(goal) => goal.can_use(cx),
            Self::FollowParent(goal) => goal.can_use(cx),
            Self::StrollThroughVillage(goal) => goal.can_use(cx),
            Self::EatBerries(goal) => goal.can_use(cx),
            Self::SearchForItems(goal) => goal.can_use(cx),
            Self::LookAtPlayer(goal) => goal.can_use(cx),
            Self::PerchAndSearch(goal) => goal.can_use(cx),
            Self::DefendTrusted(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Float(goal) => goal.can_continue(cx),
            Self::Climb(goal) => goal.can_continue(cx),
            Self::Faceplant(goal) => goal.can_continue(cx),
            Self::Panic(goal) => goal.can_continue(cx),
            Self::Breed(goal) => goal.can_continue(cx),
            Self::Stalk(goal) => goal.can_continue(cx),
            Self::Pounce(goal) => goal.can_continue(cx),
            Self::SeekShelter(goal) => goal.can_continue(cx),
            Self::Melee(goal) => goal.can_continue(cx),
            Self::Sleep(goal) => goal.can_continue(cx),
            Self::FollowParent(goal) => goal.can_continue(cx),
            Self::StrollThroughVillage(goal) => goal.can_continue(cx),
            Self::EatBerries(goal) => goal.can_continue(cx),
            Self::SearchForItems(goal) => goal.can_continue(cx),
            Self::LookAtPlayer(goal) => goal.can_continue(cx),
            Self::PerchAndSearch(goal) => goal.can_continue(cx),
            Self::DefendTrusted(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::Float(goal) => goal.is_interruptable(),
            Self::Climb(goal) => goal.is_interruptable(),
            Self::Faceplant(goal) => goal.is_interruptable(),
            Self::Panic(goal) => goal.is_interruptable(),
            Self::Breed(goal) => goal.is_interruptable(),
            Self::Stalk(goal) => goal.is_interruptable(),
            Self::Pounce(goal) => goal.is_interruptable(),
            Self::SeekShelter(goal) => goal.is_interruptable(),
            Self::Melee(goal) => goal.is_interruptable(),
            Self::Sleep(goal) => goal.is_interruptable(),
            Self::FollowParent(goal) => goal.is_interruptable(),
            Self::StrollThroughVillage(goal) => goal.is_interruptable(),
            Self::EatBerries(goal) => goal.is_interruptable(),
            Self::SearchForItems(goal) => goal.is_interruptable(),
            Self::LookAtPlayer(goal) => goal.is_interruptable(),
            Self::PerchAndSearch(goal) => goal.is_interruptable(),
            Self::DefendTrusted(goal) => goal.is_interruptable(),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float(goal) => goal.start(cx),
            Self::Climb(goal) => goal.start(cx),
            Self::Faceplant(goal) => goal.start(cx),
            Self::Panic(goal) => goal.start(cx),
            Self::Breed(goal) => goal.start(cx),
            Self::Stalk(goal) => goal.start(cx),
            Self::Pounce(goal) => goal.start(cx),
            Self::SeekShelter(goal) => goal.start(cx),
            Self::Melee(goal) => goal.start(cx),
            Self::Sleep(goal) => goal.start(cx),
            Self::FollowParent(goal) => goal.start(cx),
            Self::StrollThroughVillage(goal) => goal.start(cx),
            Self::EatBerries(goal) => goal.start(cx),
            Self::SearchForItems(goal) => goal.start(cx),
            Self::LookAtPlayer(goal) => goal.start(cx),
            Self::PerchAndSearch(goal) => goal.start(cx),
            Self::DefendTrusted(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float(goal) => goal.stop(cx),
            Self::Climb(goal) => goal.stop(cx),
            Self::Faceplant(goal) => goal.stop(cx),
            Self::Panic(goal) => goal.stop(cx),
            Self::Breed(goal) => goal.stop(cx),
            Self::Stalk(goal) => goal.stop(cx),
            Self::Pounce(goal) => goal.stop(cx),
            Self::SeekShelter(goal) => goal.stop(cx),
            Self::Melee(goal) => goal.stop(cx),
            Self::Sleep(goal) => goal.stop(cx),
            Self::FollowParent(goal) => goal.stop(cx),
            Self::StrollThroughVillage(goal) => goal.stop(cx),
            Self::EatBerries(goal) => goal.stop(cx),
            Self::SearchForItems(goal) => goal.stop(cx),
            Self::LookAtPlayer(goal) => goal.stop(cx),
            Self::PerchAndSearch(goal) => goal.stop(cx),
            Self::DefendTrusted(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float(goal) => goal.tick(cx),
            Self::Climb(goal) => goal.tick(cx),
            Self::Faceplant(goal) => goal.tick(cx),
            Self::Panic(goal) => goal.tick(cx),
            Self::Breed(goal) => goal.tick(cx),
            Self::Stalk(goal) => goal.tick(cx),
            Self::Pounce(goal) => goal.tick(cx),
            Self::SeekShelter(goal) => goal.tick(cx),
            Self::Melee(goal) => goal.tick(cx),
            Self::Sleep(goal) => goal.tick(cx),
            Self::FollowParent(goal) => goal.tick(cx),
            Self::StrollThroughVillage(goal) => goal.tick(cx),
            Self::EatBerries(goal) => goal.tick(cx),
            Self::SearchForItems(goal) => goal.tick(cx),
            Self::LookAtPlayer(goal) => goal.tick(cx),
            Self::PerchAndSearch(goal) => goal.tick(cx),
            Self::DefendTrusted(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::Float(goal) => goal.requires_update_every_tick(),
            Self::Climb(goal) => goal.requires_update_every_tick(),
            Self::Faceplant(goal) => goal.requires_update_every_tick(),
            Self::Panic(goal) => goal.requires_update_every_tick(),
            Self::Breed(goal) => goal.requires_update_every_tick(),
            Self::Stalk(goal) => goal.requires_update_every_tick(),
            Self::Pounce(goal) => goal.requires_update_every_tick(),
            Self::SeekShelter(goal) => goal.requires_update_every_tick(),
            Self::Melee(goal) => goal.requires_update_every_tick(),
            Self::Sleep(goal) => goal.requires_update_every_tick(),
            Self::FollowParent(goal) => goal.requires_update_every_tick(),
            Self::StrollThroughVillage(goal) => goal.requires_update_every_tick(),
            Self::EatBerries(goal) => goal.requires_update_every_tick(),
            Self::SearchForItems(goal) => goal.requires_update_every_tick(),
            Self::LookAtPlayer(goal) => goal.requires_update_every_tick(),
            Self::PerchAndSearch(goal) => goal.requires_update_every_tick(),
            Self::DefendTrusted(goal) => goal.requires_update_every_tick(),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod alert_tests {
    use super::*;
    use crate::entity::ai::test_support::Harness;

    /// Only the `Monster` class makes a fox wary among the hostile mobs: not a slime.
    #[test]
    fn a_slime_does_not_alert_a_fox() {
        let at = plank_types::Vec3::new(8.5, 64.0, 8.5);
        let mut h = Harness::new("minecraft:fox", at);
        h.world.add_mob("minecraft:slime", at);
        h.mob(|cx| assert!(!alertable(cx)));
        h.world.add_mob("minecraft:zombie", at);
        h.mob(|cx| assert!(alertable(cx)));
    }
}
