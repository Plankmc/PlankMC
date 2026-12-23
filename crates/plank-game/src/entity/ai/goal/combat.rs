//! Combat goals (M11a design §5 GL, A5): `MeleeAttackGoal` (with the zombie's, the
//! skeleton's and, since M11b, the spider's variants), `RangedBowAttackGoal`, `SpearUseGoal`
//! and `LeapAtTargetGoal` (M11b CS).
//!
//! Hits go through DR's [`crate::entity::mob::attack::do_hurt_target`], arrows through
//! [`crate::entity::mob::kinds::perform_ranged_attack`]. A hit swings the main hand first
//! (`Mob.swingForAttack`: the held item's attack animation, sent by the tracker as
//! `swing_animation`), then hurts, as vanilla's `checkAndPerformAttack` does.

use crate::entity::ai::brain::behaviors::spear::charge_speed_modifier;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_types::Vec3;

use super::target::dist_sqr;
use super::{Flags, JUMP, LOOK, MOVE, adjusted_tick_delay, reduced_tick_delay};
use crate::entity::ai::AiCx;
use crate::entity::ai::control::rotate_towards;
use crate::entity::mob::MobCtx;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::TargetReason;
use crate::interaction::place_context::Hand;

/// `Mob.setAggressive(flag)`: the mob flag bit 4, synched.
pub(crate) fn set_aggressive(mob: &mut MobCtx<'_>, aggressive: bool) {
    let id = mob.id;
    if let Some(entity) = mob.world.context().entities.get_mut(id)
        && let EntityKind::Mob(record) = &mut entity.kind
    {
        record.mob.aggressive = aggressive;
        crate::entity::mob::spawn::sync_data(entity);
    }
}

/// `Mob.lookAt(entity, yMax, xMax)`: the body yaw and pitch turned toward the entity's eyes
/// by at most the given steps (the head is left alone).
pub(crate) fn mob_look_at(mob: &mut MobCtx<'_>, quarry: EntityRef, yaw_step: f32, pitch_step: f32) {
    let Some(gaze) = gaze_angles_to(mob, quarry) else {
        return;
    };
    let frame = mob.base_mut();
    frame.pitch = rotate_towards(frame.pitch, gaze.pitch_goal, pitch_step);
    frame.yaw = rotate_towards(frame.yaw, gaze.yaw_goal, yaw_step);
}

/// The body facing angles that would aim the frame at the quarry's eyes.
struct GazeAngles {
    /// The yaw goal, from the forward-to-sideways angle scaled and shifted.
    yaw_goal: f32,
    /// The pitch goal, the negated rise angle over the ground span.
    pitch_goal: f32,
}

/// The facing angles toward a quarry's eyes, or `None` when it has no living facts.
/// The ground span is measured before the pitch angle, which is taken over it.
fn gaze_angles_to(mob: &MobCtx<'_>, quarry: EntityRef) -> Option<GazeAngles> {
    let quarry_facts = mob.living(quarry)?;
    let actor_ground = mob.base().pos;
    let actor_eye_level = mob.eye_pos().y;
    let sideways_gap = quarry_facts.pos.x - actor_ground.x;
    let forward_gap = quarry_facts.pos.z - actor_ground.z;
    let rise_gap = quarry_facts.eye_pos.y - actor_eye_level;
    let ground_span = (sideways_gap * sideways_gap + forward_gap * forward_gap).sqrt();
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the (float) casts of the angles"
    )]
    let yaw_goal = (crate::util::mth::atan2(forward_gap, sideways_gap) * 180.0
        / f64::from(std::f32::consts::PI)) as f32
        - 90.0;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the (float) casts of the angles"
    )]
    let pitch_goal = (-(crate::util::mth::atan2(rise_gap, ground_span) * 180.0
        / f64::from(std::f32::consts::PI))) as f32;
    Some(GazeAngles {
        yaw_goal,
        pitch_goal,
    })
}

/// `Mob.isWithinMeleeAttackRange(target)`: the mob's box grown sideways by the active item's
/// attack range (default `√2.04 − 0.6`) meets the target's box, and not the box grown by the
/// minimum range when there is one.
pub(crate) fn within_melee_range(mob: &MobCtx<'_>, target: EntityRef) -> bool {
    let Some(facts) = mob.living(target) else {
        return false;
    };
    let record = mob.mob();
    let active = if record.living.use_state.is_using() {
        record.living.use_state.item.clone()
    } else {
        record.mob.equipment.get(EquipmentSlot::Mainhand).clone()
    };
    let (max, min) = match active.get(ComponentType::ATTACK_RANGE) {
        Some(ComponentValue::AttackRange(range)) => (
            f64::from(range.max_reach * range.mob_factor),
            f64::from(range.min_reach * range.mob_factor),
        ),
        _ => (f64::from(2.04_f32).sqrt() - f64::from(0.6_f32), 0.0),
    };
    let own = mob.base().bounding_box();
    // M11c1 IP: `Ravager.getAttackBoundingBox` shrinks the grown box by 0.05 sideways.
    let shrink = if matches!(
        record.species,
        crate::entity::mob::species::Species::Ravager(_)
    ) {
        0.05
    } else {
        0.0
    };
    let grown = |by: f64| super::target::inflate(own, by - shrink, 0.0, by - shrink);
    let hit = facts.bounding_box;
    intersects(&grown(max), &hit) && (min <= 0.0 || !intersects(&grown(min), &hit))
}

/// `AABB.intersects`: open on every side.
fn intersects(a: &[f64; 6], b: &[f64; 6]) -> bool {
    a[0] < b[3] && a[3] > b[0] && a[1] < b[4] && a[4] > b[1] && a[2] < b[5] && a[5] > b[2]
}

/// Which `MeleeAttackGoal` it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MeleeKind {
    /// `MeleeAttackGoal` itself.
    #[default]
    Plain,
    /// `ZombieAttackGoal`: raises the arms (the aggressive flag) while about to hit.
    Zombie,
    /// The skeleton's anonymous subclass: aggressive while it runs.
    Skeleton,
    /// `Spider.SpiderAttackGoal` (M11b CS): not while carrying a passenger, and in the light
    /// the target may be forgotten (see [`MeleeAttackGoal::can_continue`]).
    Spider,
    /// M11d GT: `PolarBear.PolarBearMeleeAttackGoal`, with the standing windup.
    PolarBear,
    /// M11d FO: `Fox.FoxMeleeAttackGoal`, whose attack plays the fox bite.
    Fox,
}

/// `MeleeAttackGoal`: chases the target and hits it in reach.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MeleeAttackGoal {
    /// The variant.
    pub kind: MeleeKind,
    /// `speedModifier`.
    pub speed: f64,
    /// `followingTargetEvenIfNotSeen`.
    pub follow_unseen: bool,
    /// `path`.
    pub path: Option<crate::entity::ai::path::path::Path>,
    /// `pathedTargetX`, `pathedTargetY`, `pathedTargetZ`.
    pub pathed_target: Vec3,
    /// `ticksUntilNextPathRecalculation`.
    pub ticks_until_repath: i32,
    /// `ticksUntilNextAttack`.
    pub ticks_until_attack: i32,
    /// `lastCanUseCheck` (game time).
    pub last_can_use_check: i64,
    /// `ZombieAttackGoal.raiseArmTicks`.
    pub raise_arm_ticks: i32,
    /// `ZombieAttackGoal.attackInterval` (20 unless a subclass passes another).
    pub attack_interval: i32,
}

/// Why the chase course is retraced on this tick, if it is.
enum RepathTrigger {
    /// The course stands: no retrace this tick.
    HoldCourse,
    /// No course has been laid yet.
    FreshCourse,
    /// The quarry shifted a block or more off the laid course.
    QuarryShifted,
    /// The standing quarry won the small chance roll.
    ChanceRoll,
}

impl MeleeAttackGoal {
    /// `new MeleeAttackGoal(mob, speed, followingTargetEvenIfNotSeen)` of the given variant.
    pub fn new(kind: MeleeKind, speed: f64, follow_unseen: bool) -> Self {
        Self {
            kind,
            speed,
            follow_unseen,
            attack_interval: 20,
            ..Self::default()
        }
    }

    /// The goal with another attack interval (`ZombieAttackGoal`'s new constructor).
    #[must_use]
    pub const fn with_attack_interval(mut self, attack_interval: i32) -> Self {
        self.attack_interval = attack_interval;
        self
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    /// The Java class name (trace lines; the skeleton's subclass is anonymous).
    pub fn java_name(&self) -> &'static str {
        match self.kind {
            MeleeKind::Plain => "MeleeAttackGoal",
            MeleeKind::Zombie => "ZombieAttackGoal",
            MeleeKind::Skeleton => "",
            MeleeKind::Spider => "SpiderAttackGoal",
            MeleeKind::PolarBear => "PolarBearMeleeAttackGoal",
            MeleeKind::Fox => "FoxMeleeAttackGoal",
        }
    }

    /// `canUse`: at most once per 20 game ticks (no draw); a live target; a path to it (reach
    /// 0) or already in melee range.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let now_tick = cx.mob.game_time();
        if now_tick - self.last_can_use_check < 20 {
            return false;
        }
        // The stamp is claimed before the quarry tests, so even a failed check
        // holds the next nineteen ticks.
        self.last_can_use_check = now_tick;
        let Some(quarry) = cx.mob.target() else {
            return false;
        };
        if !cx
            .mob
            .living(quarry)
            .is_some_and(|quarry_facts| quarry_facts.alive)
        {
            return false;
        }
        self.path = cx.nav.create_path_to_entity(cx.mob, quarry, 0);
        // A found course skips the reach test; only a reachable spider can be
        // turned away for carrying a passenger (`isVehicle`).
        let reachable = self.path.is_some() || within_melee_range(cx.mob, quarry);
        match (reachable, self.kind) {
            (false, _) => false,
            (true, MeleeKind::Spider) => !is_vehicle(cx.mob),
            (true, _) => true,
        }
    }

    /// `canContinueToUse`: a live target; unless following unseen targets, the navigation
    /// not done; else the target inside the home and not a creative or spectator player.
    /// The spider's variant first: at a light magic value of 0.5 or more, `E.nextInt(100) == 0`
    /// forgets the target and stops.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if self.kind == MeleeKind::Spider
            && crate::entity::mob::kinds::spider::light_magic_value(cx.mob) >= 0.5
            && cx.mob.e().next_int(100) == 0
        {
            cx.mob.set_target(None, TargetReason::Unknown);
            return false;
        }
        let Some(facts) = cx.mob.target().and_then(|target| cx.mob.living(target)) else {
            return false;
        };
        if !facts.alive {
            return false;
        }
        if !self.follow_unseen {
            return !cx.nav.is_done();
        }
        if !super::target::within_home(cx.mob, super::target::block_of(facts.pos)) {
            return false;
        }
        !(facts.is_player && (facts.spectator || facts.creative))
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: follows the path, aggressive, both timers 0.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.nav.move_to_path(cx.mob, self.path.clone(), self.speed);
        set_aggressive(cx.mob, true);
        self.ticks_until_repath = 0;
        self.ticks_until_attack = 0;
        match self.kind {
            MeleeKind::Zombie => self.raise_arm_ticks = 0,
            MeleeKind::Skeleton => set_aggressive(cx.mob, true),
            MeleeKind::Plain | MeleeKind::Spider | MeleeKind::PolarBear | MeleeKind::Fox => {}
        }
    }

    /// `stop`: a target that is a creative or spectator player would be dropped, but the
    /// test reads `getTarget()`, which already filters such players out (vanilla's dead
    /// branch, kept); not aggressive; the navigation stops.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        drop_phase_exempt_quarry(cx);
        set_aggressive(cx.mob, false);
        cx.nav.stop();
        self.clear_kind_traces(cx);
    }

    /// The variant's own stop steps, after the shared ones: the arm-raising
    /// variants settle their arms again, the bear stands down.
    fn clear_kind_traces(&self, cx: &mut AiCx<'_, '_>) {
        match self.kind {
            MeleeKind::Zombie | MeleeKind::Skeleton => set_aggressive(cx.mob, false),
            MeleeKind::PolarBear => {
                crate::entity::mob::kinds::polar_bear::set_standing(cx.mob, false);
            }
            MeleeKind::Plain | MeleeKind::Spider | MeleeKind::Fox => {}
        }
    }

    /// `tick`: looks at the target (30, 30); repaths when the delay ran out and the target
    /// moved a block, or never pathed, or `E.nextFloat() < 0.05` (the draw only when the
    /// earlier tests fail); the new delay `4 + E.nextInt(7)` (+10 beyond 32 blocks, +5 beyond
    /// 16, +15 when the path fails), adjusted; then the attack.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Some(target) = cx.mob.target() {
            self.tick_target(cx, target);
        }
        if self.kind == MeleeKind::Zombie {
            self.raise_arm_ticks += 1;
            let interval = adjusted_tick_delay(true, self.attack_interval);
            let raise = self.raise_arm_ticks >= 5 && self.ticks_until_attack < interval / 2;
            set_aggressive(cx.mob, raise);
        }
    }

    fn tick_target(&mut self, cx: &mut AiCx<'_, '_>, quarry: EntityRef) {
        let Some(quarry_facts) = cx.mob.living(quarry) else {
            return;
        };
        cx.look.set_look_at_entity(cx.mob, quarry, 30.0, 30.0);
        self.ticks_until_repath = (self.ticks_until_repath - 1).max(0);
        self.refresh_course_if_due(cx, quarry, quarry_facts.pos);
        self.ticks_until_attack = (self.ticks_until_attack - 1).max(0);
        self.check_and_perform_attack(cx, quarry);
    }

    /// The repath phase: only a seen quarry (or one followed unseen) whose pause
    /// has run out can trigger a fresh course.
    fn refresh_course_if_due(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        quarry: EntityRef,
        quarry_ground: Vec3,
    ) {
        let sight_flag = self.follow_unseen || cx.sensing.has_line_of_sight(cx.mob, quarry);
        if !sight_flag || self.ticks_until_repath > 0 {
            return;
        }
        match self.repath_trigger(cx, quarry_ground) {
            RepathTrigger::HoldCourse => {}
            RepathTrigger::FreshCourse
            | RepathTrigger::QuarryShifted
            | RepathTrigger::ChanceRoll => {
                self.retrace_course(cx, quarry, quarry_ground);
            }
        }
    }

    /// Why the course is retraced, if it is. Draw order matters: the chance is
    /// rolled only on a known course whose quarry stood still.
    fn repath_trigger(&self, cx: &mut AiCx<'_, '_>, quarry_ground: Vec3) -> RepathTrigger {
        if self.pathed_target == Vec3::ZERO {
            return RepathTrigger::FreshCourse;
        }
        if dist_sqr(quarry_ground, self.pathed_target) >= 1.0 {
            return RepathTrigger::QuarryShifted;
        }
        if cx.mob.e().next_float() < 0.05 {
            RepathTrigger::ChanceRoll
        } else {
            RepathTrigger::HoldCourse
        }
    }

    /// Retraces the course to the quarry: the snapshot is stored first, then the
    /// interval is drawn, the pause grows with the gap, and only then is the new
    /// course handed to the navigation.
    fn retrace_course(&mut self, cx: &mut AiCx<'_, '_>, quarry: EntityRef, quarry_ground: Vec3) {
        self.pathed_target = quarry_ground;
        self.ticks_until_repath = 4 + cx.mob.e().next_int(7);
        let gap_sqr = dist_sqr(cx.mob.base().pos, quarry_ground);
        match gap_sqr {
            gap if gap > 1024.0 => self.ticks_until_repath += 10,
            gap if gap > 256.0 => self.ticks_until_repath += 5,
            _ => {}
        }
        if !cx.nav.move_to_entity_reach(cx.mob, quarry, 0, self.speed) {
            self.ticks_until_repath += 15;
        }
        self.ticks_until_repath = adjusted_tick_delay(true, self.ticks_until_repath);
    }

    /// `checkAndPerformAttack`: when the cooldown is over, the target in melee range and in
    /// sight, the cooldown restarts and the mob hits.
    fn check_and_perform_attack(&mut self, cx: &mut AiCx<'_, '_>, quarry: EntityRef) {
        if self.kind == MeleeKind::PolarBear {
            self.check_and_perform_polar_bear_attack(cx, quarry);
            return;
        }
        // The three tests short-circuit in this order, before anything happens:
        // a due cooldown, the quarry in fist reach, the quarry in sight. Only
        // then does the cooldown restart, the swing go out and the hurt land.
        let cooldown_due = self.ticks_until_attack <= 0;
        let in_fist_reach = cooldown_due && within_melee_range(cx.mob, quarry);
        let strike_confirmed = in_fist_reach && cx.sensing.has_line_of_sight(cx.mob, quarry);
        if strike_confirmed {
            self.ticks_until_attack = adjusted_tick_delay(true, self.attack_interval);
            crate::entity::mob::attack::swing_for_attack(cx.mob);
            crate::entity::mob::attack::do_hurt_target(cx.mob, quarry);
            // `Fox.FoxMeleeAttackGoal.checkAndPerformAttack`: the bite after the hurt,
            // whatever it returned.
            if self.kind == MeleeKind::Fox {
                crate::entity::mob::kinds::fox::play_bite(cx.mob);
            }
        }
    }

    /// `PolarBear.PolarBearMeleeAttackGoal.checkAndPerformAttack`: in reach the hit stands the
    /// bear down; within `(target width + 3)²` a due attack stands it down and resets the
    /// cooldown, and with 10 or fewer ticks left it stands up and warns; further away the
    /// cooldown resets and it stands down.
    fn check_and_perform_polar_bear_attack(&mut self, cx: &mut AiCx<'_, '_>, target: EntityRef) {
        use crate::entity::mob::kinds::polar_bear;
        let Some(facts) = cx.mob.living(target) else {
            return;
        };
        let distance = super::target::dist_sqr(cx.mob.base().pos, facts.pos);
        if self.ticks_until_attack <= 0 && within_melee_range(cx.mob, target) {
            self.ticks_until_attack = adjusted_tick_delay(true, 20);
            crate::entity::mob::attack::do_hurt_target(cx.mob, target);
            polar_bear::set_standing(cx.mob, false);
            return;
        }
        let width = facts.bounding_box[3] - facts.bounding_box[0];
        if distance < (width + 3.0) * (width + 3.0) {
            if self.ticks_until_attack <= 0 {
                polar_bear::set_standing(cx.mob, false);
                self.ticks_until_attack = adjusted_tick_delay(true, 20);
            }
            if self.ticks_until_attack <= 10 {
                polar_bear::set_standing(cx.mob, true);
                polar_bear::play_warning_sound(cx.mob);
            }
        } else {
            self.ticks_until_attack = adjusted_tick_delay(true, 20);
            polar_bear::set_standing(cx.mob, false);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// Drops the quarry when it is a creative or spectator player; the read goes
/// through the filtered target, so this branch is normally dead.
fn drop_phase_exempt_quarry(cx: &mut AiCx<'_, '_>) {
    let Some(quarry_facts) = cx.mob.target().and_then(|quarry| cx.mob.living(quarry)) else {
        return;
    };
    if quarry_facts.is_player && (quarry_facts.creative || quarry_facts.spectator) {
        cx.mob.set_target(None, TargetReason::Unknown);
    }
}

/// `isVehicle`: the mob carries a passenger ([`crate::entity::mount`]).
fn is_vehicle(mob: &MobCtx<'_>) -> bool {
    mob.entity()
        .is_some_and(|entity| !crate::entity::mount::passengers(entity).is_empty())
}

/// `LeapAtTargetGoal` (M11b CS): from the ground, a target 2 to 4 blocks away is leapt at.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeapAtTargetGoal {
    /// `yd`: the leap's vertical motion.
    pub yd: f32,
    /// `target`: the one `canUse` found.
    pub target: Option<EntityRef>,
}

impl LeapAtTargetGoal {
    /// `new LeapAtTargetGoal(mob, yd)`.
    pub fn new(yd: f32) -> Self {
        Self { yd, target: None }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        JUMP | MOVE
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "LeapAtTargetGoal"
    }

    /// `canUse`: no controlling passenger; a target at a squared distance in [4, 16]; on the
    /// ground; then `E.nextInt(reducedTickDelay(5)) == 0` (the only draw, last).
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if is_vehicle(cx.mob) {
            return false;
        }
        // The quarry is stored before any test on it, so a failed check still
        // remembers who was being eyed.
        self.target = cx.mob.target();
        let Some(quarry_facts) = self.target.and_then(|quarry| cx.mob.living(quarry)) else {
            return false;
        };
        // The ground test comes before the only draw, which stays the last word.
        if !Self::leap_window_fits(cx, quarry_facts.pos) {
            return false;
        }
        cx.mob.e().next_int(reduced_tick_delay(5)) == 0
    }

    /// Whether the quarry stands in the leap window: a squared gap of two to
    /// four blocks, both ends inside it, with this mob on the ground.
    fn leap_window_fits(cx: &AiCx<'_, '_>, quarry_ground: Vec3) -> bool {
        let gap_sqr = dist_sqr(cx.mob.base().pos, quarry_ground);
        (4.0..=16.0).contains(&gap_sqr) && cx.mob.base().on_ground
    }

    /// `canContinueToUse`: while airborne.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !cx.mob.base().on_ground
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the lateral direction to the target, normalized and scaled by 0.4 plus a fifth
    /// of the current motion (unless the target is straight above or below), and `yd` up.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(facts) = self.target.and_then(|target| cx.mob.living(target)) else {
            return;
        };
        let base = cx.mob.base_mut();
        let movement = base.motion;
        let mut delta = Vec3::new(facts.pos.x - base.pos.x, 0.0, facts.pos.z - base.pos.z);
        let length_sqr = delta.x * delta.x + delta.z * delta.z;
        if length_sqr > 1.0e-7 {
            let length = length_sqr.sqrt();
            let (x, z) = if length < 1.0e-5 {
                (0.0, 0.0)
            } else {
                (delta.x / length, delta.z / length)
            };
            delta = Vec3::new(x * 0.4 + movement.x * 0.2, 0.0, z * 0.4 + movement.z * 0.2);
        }
        base.motion = Vec3::new(delta.x, f64::from(self.yd), delta.z);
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

/// Whether the mob holds `item` in either hand (`isHolding`).
fn holding(mob: &MobCtx<'_>, item: ItemId) -> bool {
    let record = mob.mob();
    record.item_id(EquipmentSlot::Mainhand) == item
        || record.item_id(EquipmentSlot::Offhand) == item
}

fn bow() -> ItemId {
    ItemId::from_name("minecraft:bow").unwrap_or(ItemId::AIR)
}

/// `startUsingItem(hand)` on the mob: its use duration, nothing for an empty stack or when
/// already using.
fn start_using(mob: &mut MobCtx<'_>, hand: Hand) {
    let slot = match hand {
        Hand::Main => EquipmentSlot::Mainhand,
        Hand::Off => EquipmentSlot::Offhand,
    };
    let record = mob.mob_mut();
    let stack: ItemStack = record.mob.equipment.get(slot).clone();
    let duration = crate::interaction::item_use::use_duration(&stack).unwrap_or(0);
    record.living.use_state.start(hand, stack, duration);
}

/// `stopUsingItem` on the mob.
fn stop_using(mob: &mut MobCtx<'_>) {
    mob.mob_mut().living.use_state.stop();
}

/// `getTicksUsingItem`: the use duration minus the remaining ticks, 0 when not using.
fn ticks_using(mob: &MobCtx<'_>) -> i32 {
    let state = &mob.mob().living.use_state;
    if !state.is_using() {
        return 0;
    }
    crate::interaction::item_use::use_duration(&state.item).unwrap_or(0) - state.remaining
}

/// One tick's sighting of the quarry for the bow goal: whether it was seen and
/// the squared gap between the feet.
struct BowSighting {
    /// Whether the quarry was in sight this tick.
    visible: bool,
    /// The squared feet gap to the quarry.
    gap_sqr: f64,
}

/// `RangedBowAttackGoal`: strafes around the target and shoots fully drawn arrows.
#[derive(Debug, Clone, PartialEq)]
pub struct RangedBowAttackGoal {
    /// `speedModifier`.
    pub speed: f64,
    /// `attackIntervalMin`.
    pub attack_interval_min: i32,
    /// `attackRadiusSqr`.
    pub attack_radius_sqr: f32,
    /// `attackTime`.
    pub attack_time: i32,
    /// `seeTime`.
    pub see_time: i32,
    /// `strafingClockwise`.
    pub strafing_clockwise: bool,
    /// `strafingBackwards`.
    pub strafing_backwards: bool,
    /// `strafingTime`.
    pub strafing_time: i32,
}

impl Default for RangedBowAttackGoal {
    fn default() -> Self {
        Self::new(1.0, 20, 15.0)
    }
}

impl RangedBowAttackGoal {
    /// `new RangedBowAttackGoal(mob, speed, attackIntervalMin, attackRadius)`.
    pub fn new(speed: f64, attack_interval_min: i32, attack_radius: f32) -> Self {
        Self {
            speed,
            attack_interval_min,
            attack_radius_sqr: attack_radius * attack_radius,
            attack_time: -1,
            see_time: 0,
            strafing_clockwise: false,
            strafing_backwards: false,
            strafing_time: -1,
        }
    }

    /// `setMinAttackInterval`.
    pub fn set_min_attack_interval(&mut self, ticks: i32) {
        self.attack_interval_min = ticks;
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "RangedBowAttackGoal"
    }

    /// `canUse`: a target and a bow in hand.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        cx.mob.target().is_some() && holding(cx.mob, bow())
    }

    /// `canContinueToUse`: (`canUse` or the navigation still going) and a bow in hand.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        (self.can_use(cx) || !cx.nav.is_done()) && holding(cx.mob, bow())
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: aggressive.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        set_aggressive(cx.mob, true);
    }

    /// `stop`: not aggressive, the timers reset, the bow lowered.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        set_aggressive(cx.mob, false);
        self.see_time = 0;
        self.attack_time = -1;
        stop_using(cx.mob);
    }

    /// `tick`: the sight counter, approach or strafe (two `E.nextFloat() < 0.3` flips every
    /// 20 strafing ticks), the look, then drawing and shooting.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(quarry) = cx.mob.target() else {
            return;
        };
        let Some(quarry_facts) = cx.mob.living(quarry) else {
            return;
        };
        let sighting = self.advance_sight_counter(cx, quarry, quarry_facts.pos);
        self.steer_around_quarry(cx, quarry, &sighting);
        self.handle_bow_draw(cx, quarry, sighting.visible);
    }

    /// The sight phase: how far the quarry is and whether it is seen this tick,
    /// with the sight streak restarted through zero whenever seeing flips.
    fn advance_sight_counter(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        quarry: EntityRef,
        quarry_ground: Vec3,
    ) -> BowSighting {
        let gap_sqr = dist_sqr(cx.mob.base().pos, quarry_ground);
        let visible = cx.sensing.has_line_of_sight(cx.mob, quarry);
        if visible != (self.see_time > 0) {
            self.see_time = 0;
        }
        if visible {
            self.see_time += 1;
        } else {
            self.see_time -= 1;
        }
        BowSighting { visible, gap_sqr }
    }

    /// The steering phase: close in while the quarry is unseen or out of the
    /// shooting radius, otherwise circle it, flipping the circling senses on two
    /// chances every twenty circling ticks.
    fn steer_around_quarry(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        quarry: EntityRef,
        sighting: &BowSighting,
    ) {
        let in_shooting_radius = sighting.gap_sqr <= f64::from(self.attack_radius_sqr);
        if let (true, true) = (in_shooting_radius, self.see_time >= 20) {
            cx.nav.stop();
            self.strafing_time += 1;
        } else {
            cx.nav.move_to_entity(cx.mob, quarry, self.speed);
            self.strafing_time = -1;
        }
        if self.strafing_time >= 20 {
            // Draw order matters: the clockwise chance first, then backwards.
            if cx.mob.e().next_float() < 0.3 {
                self.strafing_clockwise = !self.strafing_clockwise;
            }
            if cx.mob.e().next_float() < 0.3 {
                self.strafing_backwards = !self.strafing_backwards;
            }
            self.strafing_time = 0;
        }
        if self.strafing_time > -1 {
            self.circle_and_watch(cx, quarry, sighting.gap_sqr);
        } else {
            cx.look.set_look_at_entity(cx.mob, quarry, 30.0, 30.0);
        }
    }

    /// The circling itself: back off past three quarters of the radius, press in
    /// inside a quarter, sidle around the quarry watching it the while.
    fn circle_and_watch(&mut self, cx: &mut AiCx<'_, '_>, quarry: EntityRef, gap_sqr: f64) {
        match gap_sqr {
            gap if gap > f64::from(self.attack_radius_sqr * 0.75) => {
                self.strafing_backwards = false;
            }
            gap if gap < f64::from(self.attack_radius_sqr * 0.25) => {
                self.strafing_backwards = true;
            }
            _ => {}
        }
        let (forward_step, sideways_step) = match (self.strafing_backwards, self.strafing_clockwise)
        {
            (false, false) => (0.5, -0.5),
            (false, true) => (0.5, 0.5),
            (true, false) => (-0.5, -0.5),
            (true, true) => (-0.5, 0.5),
        };
        cx.moves.strafe(forward_step, sideways_step);
        mob_look_at(cx.mob, quarry, 30.0, 30.0);
    }

    /// The draw phase, after the look: a drawn bow held on an unseen quarry for
    /// over sixty ticks is lowered; a seen quarry is shot once the draw is full,
    /// the bow lowered before the shot goes out. While not drawing, the attack
    /// pause counts down and the bow is raised again in time.
    fn handle_bow_draw(&mut self, cx: &mut AiCx<'_, '_>, quarry: EntityRef, visible: bool) {
        if cx.mob.mob().living.use_state.is_using() {
            if !visible && self.see_time < -60 {
                stop_using(cx.mob);
            } else if visible {
                let draw_ticks = ticks_using(cx.mob);
                if draw_ticks >= 20 {
                    stop_using(cx.mob);
                    let launch_power = crate::interaction::shoot::power_for_time(draw_ticks);
                    crate::entity::mob::kinds::perform_ranged_attack(cx, quarry, launch_power);
                    self.attack_time = self.attack_interval_min;
                }
            }
        } else {
            self.attack_time -= 1;
            if self.attack_time <= 0 && self.see_time >= -60 {
                let draw_hand = if cx.mob.mob().item_id(EquipmentSlot::Mainhand) == bow() {
                    Hand::Main
                } else {
                    Hand::Off
                };
                start_using(cx.mob, draw_hand);
            }
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// `SpearUseGoal.MAX_FLEEING_TIME`: `reducedTickDelay(100)`.
fn max_fleeing_time() -> i32 {
    reduced_tick_delay(100)
}

/// `LandRandomPos.getPosAway(mob, min, max, vertical, away)`.
fn land_pos_away(
    cx: &mut AiCx<'_, '_>,
    min: f64,
    max: f64,
    vertical: i32,
    away: Vec3,
) -> Option<Vec3> {
    crate::entity::ai::random_pos::land_pos_away(cx.mob, &*cx.nav, (min, max), vertical, away)
}

/// `SpearUseGoal.SpearUseState`.
#[derive(Debug, Clone, PartialEq)]
pub struct SpearUseState {
    /// `engageTime`.
    pub engage_time: i32,
    /// `fleeingTime`.
    pub fleeing_time: i32,
    /// `awayPos`.
    pub away_pos: Option<Vec3>,
    /// `done`.
    pub done: bool,
}

impl Default for SpearUseState {
    fn default() -> Self {
        Self {
            engage_time: -1,
            fleeing_time: -1,
            away_pos: None,
            done: false,
        }
    }
}

impl SpearUseState {
    fn tick_and_check_engagement(&mut self) -> bool {
        if self.engage_time > 0 {
            self.engage_time -= 1;
            if self.engage_time == 0 {
                return true;
            }
        }
        false
    }

    fn tick_and_check_fleeing(&mut self) -> bool {
        if self.fleeing_time > 0 {
            self.fleeing_time += 1;
            if self.fleeing_time > max_fleeing_time() {
                self.done = true;
                return true;
            }
        }
        false
    }
}

/// Where the opening phase of a spear tick leaves the charge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApproachOutcome {
    /// Still outside the approach distance: the tick ends after closing in.
    StillClosing,
    /// Engaging (or already engaged): the rest of the tick runs.
    Engaging,
}

/// How much farther a passenger repositions: 2 blocks.
fn mounted_reach(cx: &AiCx<'_, '_>) -> f64 {
    if cx.mob.base().vehicle.is_some() {
        2.0
    } else {
        0.0
    }
}

/// `SpearUseGoal`: charges the target with a kinetic weapon, then backs off.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpearUseGoal {
    /// `speedModifierWhenCharging`.
    pub charging_speed: f64,
    /// `speedModifierWhenRepositioning`.
    pub repositioning_speed: f64,
    /// `approachDistanceSq`.
    pub approach_distance_sqr: f32,
    /// `targetInRangeRadiusSq`.
    pub target_in_range_sqr: f32,
    /// `state`.
    pub state: Option<SpearUseState>,
}

impl SpearUseGoal {
    /// `new SpearUseGoal(mob, charging, repositioning, approachDistance, targetInRangeRadius)`.
    pub fn new(
        charging_speed: f64,
        repositioning_speed: f64,
        approach_distance: f32,
        target_in_range_radius: f32,
    ) -> Self {
        Self {
            charging_speed,
            repositioning_speed,
            approach_distance_sqr: approach_distance * approach_distance,
            target_in_range_sqr: target_in_range_radius * target_in_range_radius,
            state: None,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "SpearUseGoal"
    }

    /// `ableToAttack`: a target and a main-hand item with `minecraft:kinetic_weapon`.
    fn able_to_attack(cx: &AiCx<'_, '_>) -> bool {
        cx.mob.target().is_some()
            && cx
                .mob
                .mob()
                .mob
                .equipment
                .get(EquipmentSlot::Mainhand)
                .has(ComponentType::KINETIC_WEAPON)
    }

    /// `getKineticWeaponUseDuration`: `reducedTickDelay(delay + damage condition duration)`.
    fn use_duration(cx: &AiCx<'_, '_>) -> i32 {
        let stack = cx.mob.mob().mob.equipment.get(EquipmentSlot::Mainhand);
        let ticks = match stack.get(ComponentType::KINETIC_WEAPON) {
            Some(ComponentValue::KineticWeapon(weapon)) => {
                weapon.delay_ticks
                    + weapon
                        .damage_conditions
                        .as_ref()
                        .map_or(0, |condition| condition.max_duration_ticks)
            }
            _ => 0,
        };
        reduced_tick_delay(ticks)
    }

    /// `canUse`: able to attack and not using an item.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        Self::able_to_attack(cx) && !cx.mob.mob().living.use_state.is_using()
    }

    /// `canContinueToUse`: a state not done, still able to attack.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.state.as_ref().is_some_and(|state| !state.done) && Self::able_to_attack(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: aggressive, a fresh state.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        set_aggressive(cx.mob, true);
        self.state = Some(SpearUseState::default());
    }

    /// `stop`: the navigation stops, not aggressive, no state, the item lowered.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.nav.stop();
        set_aggressive(cx.mob, false);
        self.state = None;
        stop_using(cx.mob);
    }

    /// `tick`: approach until within the approach distance, then lower the spear for its
    /// use duration, then back off and charge again.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(mut state) = self.state.take() else {
            return;
        };
        self.tick_state(cx, &mut state);
        self.state = Some(state);
    }

    fn tick_state(&self, cx: &mut AiCx<'_, '_>, state: &mut SpearUseState) {
        let Some(quarry) = cx.mob.target() else {
            return;
        };
        let Some(quarry_facts) = cx.mob.living(quarry) else {
            return;
        };
        let gap_sqr = dist_sqr(cx.mob.base().pos, quarry_facts.pos);
        mob_look_at(cx.mob, quarry, 30.0, 30.0);
        cx.look.set_look_at_entity(cx.mob, quarry, 30.0, 30.0);
        if self.begin_approach_or_charge(cx, state, quarry, gap_sqr)
            == ApproachOutcome::StillClosing
        {
            return;
        }
        Self::finish_engagement(cx, state, quarry_facts.pos, gap_sqr);
        if state.tick_and_check_fleeing() {
            return;
        }
        self.reposition_or_charge(cx, state, quarry, quarry_facts.pos, gap_sqr);
    }

    /// The opening phase: still outside the approach distance, keep closing in
    /// at the repositioning pace; inside it, start the engage count and raise
    /// the spear in the main hand.
    fn begin_approach_or_charge(
        &self,
        cx: &mut AiCx<'_, '_>,
        state: &mut SpearUseState,
        quarry: EntityRef,
        gap_sqr: f64,
    ) -> ApproachOutcome {
        if state.engage_time >= 0 {
            return ApproachOutcome::Engaging;
        }
        if gap_sqr > f64::from(self.approach_distance_sqr) {
            let speed = charge_speed_modifier(cx.mob) * self.repositioning_speed;
            cx.nav.move_to_entity(cx.mob, quarry, speed);
            return ApproachOutcome::StillClosing;
        }
        state.engage_time = Self::use_duration(cx);
        start_using(cx.mob, Hand::Main);
        ApproachOutcome::Engaging
    }

    /// The engagement finish: when the count runs out, the spear is lowered
    /// before the escape spot is picked out, and the fleeing count starts.
    fn finish_engagement(
        cx: &mut AiCx<'_, '_>,
        state: &mut SpearUseState,
        quarry_ground: Vec3,
        gap_sqr: f64,
    ) {
        if !state.tick_and_check_engagement() {
            return;
        }
        stop_using(cx.mob);
        let gap_len = gap_sqr.sqrt();
        let mounted_reach = mounted_reach(cx);
        state.away_pos = land_pos_away(
            cx,
            (9.0 + mounted_reach - gap_len).max(0.0),
            (11.0 + mounted_reach - gap_len).max(1.0),
            7,
            quarry_ground,
        );
        state.fleeing_time = 1;
    }

    /// The closing phase: reposition to the escape spot while fleeing (done
    /// once there with the fleeing count running, ready again once it spent),
    /// otherwise charge the quarry, and once in range or arrived pick the next
    /// escape spot.
    fn reposition_or_charge(
        &self,
        cx: &mut AiCx<'_, '_>,
        state: &mut SpearUseState,
        quarry: EntityRef,
        quarry_ground: Vec3,
        gap_sqr: f64,
    ) {
        let mounted_reach = mounted_reach(cx);
        let modifier = charge_speed_modifier(cx.mob);
        if let Some(escape_spot) = state.away_pos {
            cx.nav.move_to_pos(
                cx.mob,
                escape_spot.x,
                escape_spot.y,
                escape_spot.z,
                modifier * self.repositioning_speed,
            );
            if cx.nav.is_done() {
                if state.fleeing_time > 0 {
                    state.done = true;
                } else {
                    state.away_pos = None;
                }
            }
        } else {
            cx.nav
                .move_to_entity(cx.mob, quarry, modifier * self.charging_speed);
            if gap_sqr < f64::from(self.target_in_range_sqr) || cx.nav.is_done() {
                let gap_len = gap_sqr.sqrt();
                state.away_pos = land_pos_away(
                    cx,
                    6.0 + mounted_reach - gap_len,
                    7.0 + mounted_reach - gap_len,
                    7,
                    quarry_ground,
                );
            }
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

#[cfg(test)]
#[path = "combat_tests.rs"]
mod tests;
