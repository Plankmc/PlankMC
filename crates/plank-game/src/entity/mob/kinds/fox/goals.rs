//! The fox's own goals (M11d FO), in the shape the goal selector needs: [`FoxGoal`] has one
//! variant per vanilla inner goal and the same method set as a `GoalKind` entry, so wiring
//! it into the shared selector is one wrapper variant.
//!
//! Ported here: `FaceplantGoal`, `FoxPounceGoal` (a `JumpGoal`), `StalkPreyGoal`,
//! `SleepGoal`, `PerchAndSearchGoal` and `SeekShelterGoal` (a `FleeSunGoal`).
//!
//! Draws are on the entity random `E` in vanilla's order. Known gaps, each marked at its
//! goal: the target direction check of the pounce (the living facts carry no motion or
//! rotation), the shared fox group data, the initial sleep countdown (drawn lazily), and the
//! alertable selector (an approximation: sleeping and discrete flags are not in the facts).

use plank_types::Vec3;

use super::super::super::super::ai::AiCx;
use super::super::super::super::ai::goal::{Flags, JUMP, LOOK, MOVE, adjusted_tick_delay};
use super::{FoxData, MAX_CROUCH_AMOUNT};
use crate::entity::EntityRef;
use crate::entity::ai::goal::target::inflate;
use crate::entity::mob::MobCtx;
use crate::hooks::TargetReason;
use crate::world::BlockWorld;

/// The fox fields of `cx`, cloned.
fn fox(cx: &MobCtx<'_>) -> Option<FoxData> {
    super::data(&cx.mob().species).cloned()
}

/// Changes the fox fields of `cx` and writes their synched values.
fn set(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut FoxData)) {
    super::update(cx, f);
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
fn can_see_sky(world: &dyn BlockWorld, pos: plank_types::BlockPos) -> bool {
    crate::world::light::sky_light(world, pos) >= crate::world::light::MAX_LIGHT
}

/// `getWalkTargetValue(pos)` of the mob in `cx`.
fn walk_target_value(cx: &MobCtx<'_>, pos: plank_types::BlockPos) -> f32 {
    crate::entity::ai::random_pos::walk_target_value(cx, pos)
}

/// `BlockState.canBeReplaced()`: the block has no collision shape (an approximation: the
/// material rule is not modelled).
fn can_be_replaced(world: &dyn BlockWorld, pos: plank_types::BlockPos) -> bool {
    plank_data::physics::state(world.state(pos))
        .is_none_or(|physics| physics.collision_shape().is_empty())
}

/// `Fox.isPathClear(fox, target)`: six samples along the line from the fox to the target,
/// three blocks above each, every one replaceable.
fn is_path_clear(cx: &MobCtx<'_>, target: Vec3) -> bool {
    let fox = cx.base().pos;
    let (xdiff, zdiff) = (target.x - fox.x, target.z - fox.z);
    let slope = zdiff / xdiff;
    for i in 0..6 {
        let frac = f64::from(i) / 6.0;
        let z = if slope == 0.0 { 0.0 } else { zdiff * frac };
        let x = if slope == 0.0 {
            xdiff * frac
        } else {
            z / slope
        };
        for j in 1..4 {
            let pos = block_of(Vec3::new(fox.x + x, fox.y + f64::from(j), fox.z + z));
            if !can_be_replaced(cx.world.as_dyn(), pos) {
                return false;
            }
        }
    }
    true
}

/// `Mth.floor` of a position.
fn block_of(pos: Vec3) -> plank_types::BlockPos {
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a coordinate")]
    plank_types::BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// `Mth.rotLerp(part, from, to)`.
fn rot_lerp(part: f32, from: f32, to: f32) -> f32 {
    let delta = (to - from).rem_euclid(360.0);
    let delta = if delta > 180.0 { delta - 360.0 } else { delta };
    from + part * delta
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

/// `Fox.FoxPounceGoal` (a `JumpGoal`): leaps at the target once the fox is fully crouched.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PounceGoal {}

impl PounceGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        JUMP
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "FoxPounceGoal"
    }

    /// `canUse`: fully crouched, an alive target, a clear path to it (else the fox turns to
    /// the path and stops crouching).
    ///
    /// Gap: vanilla first refuses when the target's motion direction differs from its facing;
    /// the living facts carry neither motion nor rotation.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !fox(cx.mob).is_some_and(|data| data.crouch_amount == MAX_CROUCH_AMOUNT) {
            return false;
        }
        let Some(target) = cx.mob.target() else {
            return false;
        };
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        if !facts.alive {
            return false;
        }
        let clear = is_path_clear(cx.mob, facts.pos);
        if !clear {
            cx.nav.create_path_to_entity(cx.mob, target, 0);
            set(cx.mob, |data| {
                data.set_crouching(false);
                data.set_interested(false);
            });
        }
        clear
    }

    /// `canContinueToUse`: a target while rising, pitched or airborne.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(target) = cx.mob.target() else {
            return false;
        };
        let Some(_facts) = cx.mob.living(target) else {
            return false;
        };
        let base = cx.mob.base();
        let yd = base.motion.y;
        let airborne = yd * yd >= 0.05 || base.pitch.abs() >= 15.0 || !base.on_ground;
        airborne && !fox(cx.mob).is_some_and(|data| data.faceplanted())
    }

    /// `isInterruptable`: no.
    pub fn is_interruptable(&self) -> bool {
        false
    }

    /// `start`: jump, pounce, look at the target and add the target direction scaled by 0.8
    /// plus 0.9 up to the motion.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.mob.mob_mut().mob.body.jumping = true;
        set(cx.mob, |data| {
            data.set_pouncing(true);
            data.set_interested(false);
        });
        let target = cx.mob.target();
        if let Some(facts) = target.and_then(|target| cx.mob.living(target)) {
            cx.look.set_look_at(
                facts.eye_pos.x,
                facts.eye_pos.y,
                facts.eye_pos.z,
                60.0,
                30.0,
            );
            let base = cx.mob.base();
            let (dx, dy, dz) = (
                facts.pos.x - base.pos.x,
                facts.pos.y - base.pos.y,
                facts.pos.z - base.pos.z,
            );
            let len = (dx * dx + dy * dy + dz * dz).sqrt();
            if len > 0.0 {
                let motion = base.motion;
                cx.mob.base_mut().motion = Vec3::new(
                    motion.x + dx / len * 0.8,
                    motion.y + 0.9,
                    motion.z + dz / len * 0.8,
                );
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

    /// `tick`: the pitch follows the motion, then the bite or the snow faceplant.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let target = cx.mob.target();
        if let Some(facts) = target.and_then(|target| cx.mob.living(target)) {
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
        let motion = cx.mob.base().motion;
        let mut pitch = cx.mob.base().pitch;
        if motion.y * motion.y < 0.03 && pitch != 0.0 {
            pitch = rot_lerp(0.2, pitch, 0.0);
        } else {
            let direction = (motion.x * motion.x + motion.z * motion.z).sqrt();
            let jumping = cx.mob.mob().mob.body.jumping;
            let upwards_bias = if jumping && motion.y > 0.0 { 6.5 } else { 1.0 };
            let biased_y = motion.y * upwards_bias;
            let len = (direction * direction + biased_y * biased_y).sqrt();
            if len > 1.0e-5 {
                let acos = (direction / len).clamp(-1.0, 1.0).acos();
                #[allow(clippy::cast_possible_truncation, reason = "an angle in degrees")]
                let rotation = ((-biased_y).signum() * acos * 180.0 / std::f64::consts::PI) as f32;
                pitch = rotation;
            }
        }
        cx.mob.base_mut().pitch = pitch;
        let base = cx.mob.base();
        let close = target
            .and_then(|target| cx.mob.living(target))
            .is_some_and(|facts| dist_sqr(base.pos, facts.pos).sqrt() <= 2.0);
        if close {
            if let Some(target) = target {
                crate::entity::mob::attack::do_hurt_target(cx.mob, target);
            }
        } else if pitch > 0.0 {
            let base = cx.mob.base();
            let snow = plank_data::blocks::block_of_state(cx.mob.world.state(base.block_pos()))
                .is_some_and(|block| block.name == "minecraft:snow");
            if base.on_ground && base.motion.y != 0.0 && snow {
                cx.mob.base_mut().pitch = 60.0;
                cx.mob.set_target(None, TargetReason::Unknown);
                set(cx.mob, |data| data.set_faceplanted(true));
            }
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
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

    /// `canContinueToUse`: the default true.
    pub fn can_continue(&mut self, _cx: &mut AiCx<'_, '_>) -> bool {
        true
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

    /// `stop`: a visible target leaves the fox interested and crouched.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        let target = cx.mob.target();
        let clear = target
            .and_then(|target| cx.mob.living(target))
            .is_some_and(|facts| is_path_clear(cx.mob, facts.pos));
        if clear && let Some(target) = target {
            set(cx.mob, |data| {
                data.set_interested(true);
                data.set_crouching(true);
            });
            cx.nav.stop();
            look_at_target(cx, target);
        } else {
            set(cx.mob, |data| {
                data.set_interested(false);
                data.set_crouching(false);
            });
        }
    }

    /// `tick`: looks at the target and switches to the crouch within six blocks.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(target) = cx.mob.target() else {
            return;
        };
        look_at_target(cx, target);
        let Some(facts) = cx.mob.living(target) else {
            return;
        };
        if dist_sqr(cx.mob.base().pos, facts.pos) <= 36.0 {
            set(cx.mob, |data| {
                data.set_interested(true);
                data.set_crouching(true);
            });
            cx.nav.stop();
        } else {
            cx.nav.move_to_entity(cx.mob, target, 1.5);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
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
            self.countdown = cx
                .mob
                .e()
                .next_int(crate::entity::ai::goal::reduced_tick_delay(140));
        }
        self.can_sleep(cx) || fox(cx.mob).is_some_and(|data| data.sleeping())
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_sleep(cx)
    }

    /// `canSleep`: the countdown runs first; then day, shelter, nothing alertable and no
    /// powder snow.
    fn can_sleep(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if self.countdown > 0 {
            self.countdown -= 1;
            return false;
        }
        if !is_bright_outside(cx.mob) {
            return false;
        }
        let pos = block_of(Vec3::new(
            cx.mob.base().pos.x,
            cx.mob.base().bounding_box()[4],
            cx.mob.base().pos.z,
        ));
        if can_see_sky(cx.mob.world.as_dyn(), pos) || walk_target_value(cx.mob, pos) < 0.0 {
            return false;
        }
        if alertable(cx.mob) {
            return false;
        }
        // `isInPowderSnow`: the block at its feet (the inside check is not exposed here).
        crate::blocks::families::state::name(cx.mob.world.state(cx.mob.base().block_pos()))
            != "minecraft:powder_snow"
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `stop`: the next countdown from `E`, every state cleared.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.countdown = cx
            .mob
            .e()
            .next_int(crate::entity::ai::goal::reduced_tick_delay(140));
        if let Some(data) = super::data_mut(&mut cx.mob.mob_mut().species) {
            data.clear_states();
        }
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
        true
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

    /// `tick`: counts the look down and turns the head to the relative direction.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.look_time -= 1;
        if self.look_time <= 0 {
            self.looks_remaining -= 1;
            self.reset_look(cx);
        }
        let base = cx.mob.base().pos;
        let eye = cx.mob.eye_pos();
        let y_max = crate::entity::mob::kinds::max_head_yaw(cx.mob.mob());
        let x_max = crate::entity::mob::kinds::max_head_pitch(cx.mob.mob());
        cx.look.set_look_at(
            base.x + self.rel_x,
            eye.y,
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
        true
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
            interval: crate::entity::ai::goal::reduced_tick_delay(100),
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

    /// `canUse`: awake, no target; a thunderstorm under the sky hides at once; otherwise
    /// every 100 calls, by day under the sky (not in a village) with a hiding place.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if fox(cx.mob).is_some_and(|data| data.sleeping()) || cx.mob.target().is_some() {
            return false;
        }
        let pos = cx.mob.base().block_pos();
        if cx.mob.environment().thundering && can_see_sky(cx.mob.world.as_dyn(), pos) {
            return self.set_wanted_pos(cx);
        }
        if self.interval > 0 {
            self.interval -= 1;
            return false;
        }
        self.interval = 100;
        is_bright_outside(cx.mob)
            && can_see_sky(cx.mob.world.as_dyn(), pos)
            && self.set_wanted_pos(cx)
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
            let pos = plank_types::BlockPos::new(origin.x + dx, origin.y + dy, origin.z + dz);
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
        if let Some(data) = super::data_mut(&mut cx.mob.mob_mut().species) {
            data.clear_states();
        }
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

/// One fox goal: the method set a `GoalKind` entry needs.
#[derive(Debug, Clone, PartialEq)]
pub enum FoxGoal {
    /// `Fox.FaceplantGoal`.
    Faceplant(FaceplantGoal),
    /// `Fox.FoxPounceGoal`.
    Pounce(PounceGoal),
    /// `Fox.StalkPreyGoal`.
    Stalk(StalkGoal),
    /// `Fox.SleepGoal`.
    Sleep(SleepGoal),
    /// `Fox.PerchAndSearchGoal`.
    PerchAndSearch(PerchAndSearchGoal),
    /// `Fox.SeekShelterGoal`.
    SeekShelter(SeekShelterGoal),
}

impl FoxGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Faceplant(goal) => goal.flags(),
            Self::Pounce(goal) => goal.flags(),
            Self::Stalk(goal) => goal.flags(),
            Self::Sleep(goal) => goal.flags(),
            Self::PerchAndSearch(goal) => goal.flags(),
            Self::SeekShelter(goal) => goal.flags(),
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Faceplant(goal) => goal.java_name(),
            Self::Pounce(goal) => goal.java_name(),
            Self::Stalk(goal) => goal.java_name(),
            Self::Sleep(goal) => goal.java_name(),
            Self::PerchAndSearch(goal) => goal.java_name(),
            Self::SeekShelter(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Faceplant(goal) => goal.can_use(cx),
            Self::Pounce(goal) => goal.can_use(cx),
            Self::Stalk(goal) => goal.can_use(cx),
            Self::Sleep(goal) => goal.can_use(cx),
            Self::PerchAndSearch(goal) => goal.can_use(cx),
            Self::SeekShelter(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Faceplant(goal) => goal.can_continue(cx),
            Self::Pounce(goal) => goal.can_continue(cx),
            Self::Stalk(goal) => goal.can_continue(cx),
            Self::Sleep(goal) => goal.can_continue(cx),
            Self::PerchAndSearch(goal) => goal.can_continue(cx),
            Self::SeekShelter(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::Faceplant(goal) => goal.is_interruptable(),
            Self::Pounce(goal) => goal.is_interruptable(),
            Self::Stalk(goal) => goal.is_interruptable(),
            Self::Sleep(goal) => goal.is_interruptable(),
            Self::PerchAndSearch(goal) => goal.is_interruptable(),
            Self::SeekShelter(goal) => goal.is_interruptable(),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Faceplant(goal) => goal.start(cx),
            Self::Pounce(goal) => goal.start(cx),
            Self::Stalk(goal) => goal.start(cx),
            Self::Sleep(goal) => goal.start(cx),
            Self::PerchAndSearch(goal) => goal.start(cx),
            Self::SeekShelter(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Faceplant(goal) => goal.stop(cx),
            Self::Pounce(goal) => goal.stop(cx),
            Self::Stalk(goal) => goal.stop(cx),
            Self::Sleep(goal) => goal.stop(cx),
            Self::PerchAndSearch(goal) => goal.stop(cx),
            Self::SeekShelter(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Faceplant(goal) => goal.tick(cx),
            Self::Pounce(goal) => goal.tick(cx),
            Self::Stalk(goal) => goal.tick(cx),
            Self::Sleep(goal) => goal.tick(cx),
            Self::PerchAndSearch(goal) => goal.tick(cx),
            Self::SeekShelter(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::Faceplant(goal) => goal.requires_update_every_tick(),
            Self::Pounce(goal) => goal.requires_update_every_tick(),
            Self::Stalk(goal) => goal.requires_update_every_tick(),
            Self::Sleep(goal) => goal.requires_update_every_tick(),
            Self::PerchAndSearch(goal) => goal.requires_update_every_tick(),
            Self::SeekShelter(goal) => goal.requires_update_every_tick(),
        }
    }
}

#[cfg(test)]
mod tests;
