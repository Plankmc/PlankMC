//! The bee's own goals (M11d BE): the base bee goal that stands down while the bee is angry,
//! the hive enter/locate/go goals, the flower pollinate/known-flower goals, the crop grow,
//! the wander, and the anger targets.
//!
//! The Java class names are the trace oracle's (`dt_brain:bee:4:U` lines), so each goal
//! reports its vanilla class even where this port folds a goal into another struct.

use plank_types::{BlockPos, Vec3};

use std::collections::HashMap;

use crate::entity::ai::AiCx;
use crate::entity::ai::goal::combat::MeleeAttackGoal;
use crate::entity::ai::goal::target::{HurtByTargetGoal, NearestAttackableTargetGoal};
use crate::entity::ai::goal::{Flags, MOVE, reduced_tick_delay};
use crate::entity::mob::anger;
use crate::entity::mob::kinds::bee::{
    self, BeeData, COOLDOWN_BEFORE_LOCATING_NEW_FLOWER, COOLDOWN_BEFORE_LOCATING_NEW_HIVE,
    DEFAULT_WANDER_DISTANCE_REDUCTION, HIVE_SEARCH_DISTANCE, MAX_CROPS_GROWABLE,
    RESTRICTED_WANDER_DISTANCE_REDUCTION, TICKS_BEFORE_GOING_TO_KNOWN_FLOWER, TOO_FAR_DISTANCE,
};
use crate::world::BlockWorld;

/// `Bee.BeeGoToHiveGoal.MAX_TRAVELLING_TICKS`.
const MAX_TRAVELLING_TICKS: i32 = 2400;
/// `Bee.BeeGoToHiveGoal.MAX_BLACKLISTED_TARGETS`.
const MAX_BLACKLISTED_TARGETS: usize = 3;
/// `Bee.BeeGoToHiveGoal.TICKS_BEFORE_HIVE_DROP`.
const TICKS_BEFORE_HIVE_DROP: i32 = 60;
/// `Bee.BeePollinateGoal.MIN_POLLINATION_TICKS`.
const MIN_POLLINATION_TICKS: i32 = 400;
/// `Bee.BeePollinateGoal.ARRIVAL_THRESHOLD`.
const ARRIVAL_THRESHOLD: f64 = 0.1;
/// `Bee.BeePollinateGoal.POSITION_CHANGE_CHANCE`.
const POSITION_CHANGE_CHANCE: i32 = 25;
/// `Bee.BeePollinateGoal.SPEED_MODIFIER`.
const POLLINATE_SPEED: f64 = 0.35;
/// `Bee.BeePollinateGoal.HOVER_HEIGHT_WITHIN_FLOWER`.
const HOVER_HEIGHT_WITHIN_FLOWER: f64 = 0.6;
/// `Bee.BeePollinateGoal.HOVER_POS_OFFSET`.
const HOVER_POS_OFFSET: f32 = 0.333_333_34;
/// `Bee.BeePollinateGoal.FLOWER_SEARCH_RADIUS`.
const FLOWER_SEARCH_RADIUS: i32 = 5;
/// `Bee.BeePollinateGoal.MAX_POLLINATING_TICKS`.
const MAX_POLLINATING_TICKS: i32 = 600;
/// How long `findNearbyFlower` remembers a flower whose path failed (its 600-tick cache).
const UNREACHABLE_FLOWER_TICKS: i64 = 600;
/// `Bee.BeeGrowCropGoal.GROW_CHANCE`.
const GROW_CHANCE: i32 = 30;

/// The bee's own goals.
#[derive(Debug, Clone, PartialEq)]
pub enum BeeGoal {
    /// `Bee.BeeAttackGoal`.
    Attack(MeleeAttackGoal),
    /// `Bee.BeeEnterHiveGoal`.
    EnterHive(EnterHiveGoal),
    /// `Bee.ValidateHiveGoal`.
    ValidateHive(ValidateHiveGoal),
    /// `Bee.ValidateFlowerGoal`.
    ValidateFlower(ValidateFlowerGoal),
    /// `Bee.BeePollinateGoal`.
    Pollinate(PollinateGoal),
    /// `Bee.BeeLocateHiveGoal`.
    LocateHive(LocateHiveGoal),
    /// `Bee.BeeGoToHiveGoal`.
    GoToHive(GoToHiveGoal),
    /// `Bee.BeeGoToKnownFlowerGoal`.
    GoToKnownFlower(GoToKnownFlowerGoal),
    /// `Bee.BeeGrowCropGoal`.
    GrowCrop(GrowCropGoal),
    /// `Bee.BeeWanderGoal`.
    Wander(WanderGoal),
    /// `Bee.BeeHurtByOtherGoal`.
    HurtByOther(HurtByTargetGoal),
    /// `Bee.BeeBecomeAngryTargetGoal`.
    BecomeAngryTarget(NearestAttackableTargetGoal),
}

impl BeeGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Attack(goal) => goal.flags(),
            Self::EnterHive(goal) => goal.flags(),
            Self::ValidateHive(goal) => goal.flags(),
            Self::ValidateFlower(goal) => goal.flags(),
            Self::Pollinate(goal) => goal.flags(),
            Self::LocateHive(goal) => goal.flags(),
            Self::GoToHive(goal) => goal.flags(),
            Self::GoToKnownFlower(goal) => goal.flags(),
            Self::GrowCrop(goal) => goal.flags(),
            Self::Wander(goal) => goal.flags(),
            Self::HurtByOther(goal) => goal.flags(),
            Self::BecomeAngryTarget(goal) => goal.flags(),
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Attack(_) => "BeeAttackGoal",
            Self::EnterHive(_) => "BeeEnterHiveGoal",
            Self::ValidateHive(_) => "ValidateHiveGoal",
            Self::ValidateFlower(_) => "ValidateFlowerGoal",
            Self::Pollinate(_) => "BeePollinateGoal",
            Self::LocateHive(_) => "BeeLocateHiveGoal",
            Self::GoToHive(_) => "BeeGoToHiveGoal",
            Self::GoToKnownFlower(_) => "BeeGoToKnownFlowerGoal",
            Self::GrowCrop(_) => "BeeGrowCropGoal",
            Self::Wander(_) => "BeeWanderGoal",
            Self::HurtByOther(_) => "BeeHurtByOtherGoal",
            Self::BecomeAngryTarget(_) => "BeeBecomeAngryTargetGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Attack(goal) => goal.can_use(cx) && bee_can_target(cx),
            Self::EnterHive(goal) => goal.can_use(cx) && !is_angry(cx),
            Self::ValidateHive(goal) => goal.can_use(cx) && !is_angry(cx),
            Self::ValidateFlower(goal) => goal.can_use(cx) && !is_angry(cx),
            Self::Pollinate(goal) => goal.can_use(cx) && !is_angry(cx),
            Self::LocateHive(goal) => goal.can_use(cx) && !is_angry(cx),
            Self::GoToHive(goal) => goal.can_use(cx) && !is_angry(cx),
            Self::GoToKnownFlower(goal) => goal.can_use(cx) && !is_angry(cx),
            Self::GrowCrop(goal) => goal.can_use(cx) && !is_angry(cx),
            Self::Wander(goal) => goal.can_use(cx),
            Self::HurtByOther(goal) => goal.can_use(cx),
            Self::BecomeAngryTarget(goal) => bee_can_target(cx) && goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Attack(goal) => goal.can_continue(cx) && bee_can_target(cx),
            Self::EnterHive(goal) => goal.can_continue(cx) && !is_angry(cx),
            Self::ValidateHive(goal) => goal.can_continue(cx) && !is_angry(cx),
            Self::ValidateFlower(goal) => goal.can_continue(cx) && !is_angry(cx),
            Self::Pollinate(goal) => goal.can_continue(cx) && !is_angry(cx),
            Self::LocateHive(goal) => goal.can_continue(cx) && !is_angry(cx),
            Self::GoToHive(goal) => goal.can_continue(cx) && !is_angry(cx),
            Self::GoToKnownFlower(goal) => goal.can_continue(cx) && !is_angry(cx),
            Self::GrowCrop(goal) => goal.can_continue(cx) && !is_angry(cx),
            Self::Wander(goal) => goal.can_continue(cx),
            Self::HurtByOther(goal) => bee_can_target(cx) && goal.can_continue(cx),
            Self::BecomeAngryTarget(goal) => {
                if bee_can_target(cx) && cx.mob.target().is_some() {
                    goal.can_continue(cx)
                } else {
                    false
                }
            }
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::Attack(goal) => goal.is_interruptable(),
            Self::EnterHive(goal) => goal.is_interruptable(),
            Self::ValidateHive(goal) => goal.is_interruptable(),
            Self::ValidateFlower(goal) => goal.is_interruptable(),
            Self::Pollinate(goal) => goal.is_interruptable(),
            Self::LocateHive(goal) => goal.is_interruptable(),
            Self::GoToHive(goal) => goal.is_interruptable(),
            Self::GoToKnownFlower(goal) => goal.is_interruptable(),
            Self::GrowCrop(goal) => goal.is_interruptable(),
            Self::Wander(goal) => goal.is_interruptable(),
            Self::HurtByOther(goal) => goal.is_interruptable(),
            Self::BecomeAngryTarget(goal) => goal.is_interruptable(),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack(goal) => goal.start(cx),
            Self::EnterHive(goal) => goal.start(cx),
            Self::ValidateHive(goal) => goal.start(cx),
            Self::ValidateFlower(goal) => goal.start(cx),
            Self::Pollinate(goal) => goal.start(cx),
            Self::LocateHive(goal) => goal.start(cx),
            Self::GoToHive(goal) => goal.start(cx),
            Self::GoToKnownFlower(goal) => goal.start(cx),
            Self::GrowCrop(goal) => goal.start(cx),
            Self::Wander(goal) => goal.start(cx),
            Self::HurtByOther(goal) => goal.start(cx),
            Self::BecomeAngryTarget(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack(goal) => goal.stop(cx),
            Self::EnterHive(goal) => goal.stop(cx),
            Self::ValidateHive(goal) => goal.stop(cx),
            Self::ValidateFlower(goal) => goal.stop(cx),
            Self::Pollinate(goal) => goal.stop(cx),
            Self::LocateHive(goal) => goal.stop(cx),
            Self::GoToHive(goal) => goal.stop(cx),
            Self::GoToKnownFlower(goal) => goal.stop(cx),
            Self::GrowCrop(goal) => goal.stop(cx),
            Self::Wander(goal) => goal.stop(cx),
            Self::HurtByOther(goal) => goal.stop(cx),
            Self::BecomeAngryTarget(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack(goal) => goal.tick(cx),
            Self::EnterHive(goal) => goal.tick(cx),
            Self::ValidateHive(goal) => goal.tick(cx),
            Self::ValidateFlower(goal) => goal.tick(cx),
            Self::Pollinate(goal) => goal.tick(cx),
            Self::LocateHive(goal) => goal.tick(cx),
            Self::GoToHive(goal) => goal.tick(cx),
            Self::GoToKnownFlower(goal) => goal.tick(cx),
            Self::GrowCrop(goal) => goal.tick(cx),
            Self::Wander(goal) => goal.tick(cx),
            Self::HurtByOther(goal) => goal.tick(cx),
            Self::BecomeAngryTarget(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::Attack(goal) => goal.requires_update_every_tick(),
            Self::EnterHive(goal) => goal.requires_update_every_tick(),
            Self::ValidateHive(goal) => goal.requires_update_every_tick(),
            Self::ValidateFlower(goal) => goal.requires_update_every_tick(),
            Self::Pollinate(goal) => goal.requires_update_every_tick(),
            Self::LocateHive(goal) => goal.requires_update_every_tick(),
            Self::GoToHive(goal) => goal.requires_update_every_tick(),
            Self::GoToKnownFlower(goal) => goal.requires_update_every_tick(),
            Self::GrowCrop(goal) => goal.requires_update_every_tick(),
            Self::Wander(goal) => goal.requires_update_every_tick(),
            Self::HurtByOther(goal) => goal.requires_update_every_tick(),
            Self::BecomeAngryTarget(goal) => goal.requires_update_every_tick(),
        }
    }
}

/// The bee's data in `cx`.
fn bee_state(cx: &AiCx<'_, '_>) -> Option<BeeData> {
    bee::bee_data(cx.mob)
}

/// The angry state (the base bee goal's guard is its negation).
fn is_angry(cx: &AiCx<'_, '_>) -> bool {
    anger::is_angry(cx.mob)
}

/// `Bee.canTarget`: angry and not stung.
fn bee_can_target(cx: &AiCx<'_, '_>) -> bool {
    is_angry(cx) && !has_stung(cx)
}

/// `hasStung`.
fn has_stung(cx: &AiCx<'_, '_>) -> bool {
    bee_state(cx).is_some_and(|data| data.has_stung)
}

/// Sets bee fields through the AI context.
fn set(cx: &mut AiCx<'_, '_>, f: impl FnOnce(&mut BeeData)) {
    bee::set_bee_fields(cx.mob, f);
}

/// `BEES_STAY_IN_HIVE` at the bee.
fn stay_in_hive(cx: &AiCx<'_, '_>) -> bool {
    crate::block_entity::beehive::bees_stay_in_hive(
        cx.mob.world.as_dyn(),
        cx.mob.base().block_pos(),
    )
}

/// `wantsToEnterHive`: the data part, no target, and not near fire.
fn wants_to_enter_hive(cx: &mut AiCx<'_, '_>) -> bool {
    if cx.mob.target().is_some() {
        return false;
    }
    let stay = stay_in_hive(cx);
    let Some(data) = bee_state(cx) else {
        return false;
    };
    if !data.wants_to_enter_hive(stay) {
        return false;
    }
    !data.hive_pos.is_some_and(|hive| {
        crate::block_entity::beehive::is_fire_nearby(cx.mob.world.as_dyn(), hive)
    })
}

/// `BlockPos.closerThan(mob.blockPosition(), distance)`.
fn closer_than(cx: &AiCx<'_, '_>, target: BlockPos, distance: i32) -> bool {
    let pos = cx.mob.base().block_pos();
    let (dx, dy, dz) = (
        i64::from(target.x - pos.x),
        i64::from(target.y - pos.y),
        i64::from(target.z - pos.z),
    );
    let distance = i64::from(distance);
    dx * dx + dy * dy + dz * dz < distance * distance
}

/// The centre of a block.
fn centre(pos: BlockPos) -> Vec3 {
    Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    )
}

/// The squared distance between two positions.
fn dist_sqr(a: Vec3, b: Vec3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}

// =============================================================================================
// Hive goals
// =============================================================================================

/// `Bee.BeeEnterHiveGoal`: at the hive, ask it to take the bee in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EnterHiveGoal;

impl EnterHiveGoal {
    /// The goal's flags (none).
    pub fn flags(&self) -> Flags {
        0
    }

    /// `canUse`: a hive position, wants to enter, within two blocks of the hive centre, and
    /// the hive has room (otherwise the hive position is dropped).
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = bee_state(cx) else {
            return false;
        };
        let Some(hive) = data.hive_pos else {
            return false;
        };
        if !wants_to_enter_hive(cx) {
            return false;
        }
        let pos = cx.mob.base().pos;
        if dist_sqr(pos, centre(hive)) >= 4.0 {
            return false;
        }
        if bee::hive_has_space(cx.mob.world.as_dyn_mut(), hive) {
            true
        } else {
            set(cx, |data| data.hive_pos = None);
            false
        }
    }

    /// `canContinueToUse`: false.
    pub fn can_continue(&mut self, _cx: &mut AiCx<'_, '_>) -> bool {
        false
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the hive takes the bee in.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(hive) = bee_state(cx).and_then(|data| data.hive_pos) else {
            return;
        };
        let id = cx.mob.id;
        crate::block_entity::beehive::add_occupant(cx.mob.world, hive, id);
    }

    /// `stop`: nothing.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: nothing.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Bee.ValidateHiveGoal`: drops a hive position that no longer holds a hive, every
/// `VALIDATE_HIVE_COOLDOWN` ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidateHiveGoal {
    /// `VALIDATE_HIVE_COOLDOWN` (drawn at construction).
    pub cooldown: i32,
    /// `lastValidateTick`.
    pub last_validate_tick: i64,
}

impl Default for ValidateHiveGoal {
    fn default() -> Self {
        Self {
            cooldown: 0,
            last_validate_tick: -1,
        }
    }
}

impl ValidateHiveGoal {
    /// The goal's flags (none).
    pub fn flags(&self) -> Flags {
        0
    }

    /// `canUse`: past the cooldown.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let time = cx.mob.game_time();
        time > self.last_validate_tick + i64::from(self.cooldown)
    }

    /// `canContinueToUse`: false.
    pub fn can_continue(&mut self, _cx: &mut AiCx<'_, '_>) -> bool {
        false
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: a loaded hive position that is no longer valid is dropped,
    /// and the validation stamp is taken last either way.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        if loaded_hive_turned_invalid(cx) {
            bee::drop_hive(cx.mob);
        }
        self.last_validate_tick = cx.mob.game_time();
    }

    /// `stop`: nothing.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: nothing.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// Whether the remembered hive sits in a loaded chunk but no longer holds a valid hive.
fn loaded_hive_turned_invalid(cx: &mut AiCx<'_, '_>) -> bool {
    let Some(hive) = bee_state(cx).and_then(|data| data.hive_pos) else {
        return false;
    };
    if !cx.mob.world.is_loaded(hive) {
        return false;
    }
    let pos = cx.mob.base().pos;
    !bee::is_hive_valid(cx.mob.world.as_dyn_mut(), pos, Some(hive))
}

/// `Bee.ValidateFlowerGoal`: drops a flower position that no longer holds a flower.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidateFlowerGoal {
    /// `validateFlowerCooldown` (drawn at construction).
    pub cooldown: i32,
    /// `lastValidateTick`.
    pub last_validate_tick: i64,
}

impl Default for ValidateFlowerGoal {
    fn default() -> Self {
        Self {
            cooldown: 0,
            last_validate_tick: -1,
        }
    }
}

impl ValidateFlowerGoal {
    /// The goal's flags (none).
    pub fn flags(&self) -> Flags {
        0
    }

    /// `canUse`: past the cooldown.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let time = cx.mob.game_time();
        time > self.last_validate_tick + i64::from(self.cooldown)
    }

    /// `canContinueToUse`: false.
    pub fn can_continue(&mut self, _cx: &mut AiCx<'_, '_>) -> bool {
        false
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: a loaded flower position whose block no longer attracts bees is dropped.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let flower = bee_state(cx).and_then(|data| data.flower_pos);
        if let Some(flower) = flower
            && cx.mob.world.is_loaded(flower)
            && !attracts_bees(cx.mob.world.as_dyn(), flower)
        {
            bee::drop_flower(cx.mob);
        }
        self.last_validate_tick = cx.mob.game_time();
    }

    /// `stop`: nothing.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: nothing.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Bee.attractsBees`: the block is in `#minecraft:bee_attractive`, not waterlogged, and a
/// sunflower only in its upper half.
pub fn attracts_bees(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    use crate::blocks::families::state;
    let block = world.state(pos);
    if !state::in_static_tag(block, "minecraft:bee_attractive") {
        return false;
    }
    if state::get_bool(block, "waterlogged") {
        return false;
    }
    if state::name(block) == "minecraft:sunflower" {
        return state::get(block, "half") == Some("upper");
    }
    true
}

/// `Bee.BeeLocateHiveGoal`: picks a nearby hive with room and remembers it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocateHiveGoal;

impl LocateHiveGoal {
    /// The goal's flags (none).
    pub fn flags(&self) -> Flags {
        0
    }

    /// `canUse`: the locate cooldown is over, no hive yet, and the bee wants to enter one.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = bee_state(cx) else {
            return false;
        };
        data.remaining_cooldown_before_locating_new_hive == 0
            && data.hive_pos.is_none()
            && wants_to_enter_hive(cx)
    }

    /// `canContinueToUse`: false.
    pub fn can_continue(&mut self, _cx: &mut AiCx<'_, '_>) -> bool {
        false
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: cooldown 200; the nearest hive with room, skipping blacklisted ones (cleared
    /// when all are blacklisted).
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx, |data| {
            data.remaining_cooldown_before_locating_new_hive = COOLDOWN_BEFORE_LOCATING_NEW_HIVE;
        });
        let pos = cx.mob.base().pos;
        let block = cx.mob.base().block_pos();
        let mut hives = nearby_hives(cx.mob.world.as_dyn_mut(), block);
        hives.sort_by(|a, b| {
            dist_sqr(pos, centre(*a))
                .partial_cmp(&dist_sqr(pos, centre(*b)))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if hives.is_empty() {
            return;
        }
        let blacklist = bee_state(cx).map_or_else(Vec::new, |data| data.blacklisted_hives);
        if let Some(&hive) = hives.iter().find(|hive| !blacklist.contains(hive)) {
            set(cx, |data| data.hive_pos = Some(hive));
        } else {
            set(cx, |data| {
                data.blacklisted_hives.clear();
                data.hive_pos = hives.first().copied();
            });
        }
    }

    /// `stop`: nothing.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: nothing.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// The hives and nests within the search distance of `block` that have room, from the
/// level's point-of-interest index (never a block scan).
fn nearby_hives(world: &mut dyn BlockWorld, block: BlockPos) -> Vec<BlockPos> {
    let hives = world.bee_hives_in_square(block, HIVE_SEARCH_DISTANCE);
    let mut found = Vec::new();
    for hive in hives {
        if bee::hive_has_space(world, hive) {
            found.push(hive);
        }
    }
    found
}

/// `Bee.BeeGoToHiveGoal`: paths to the known hive.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GoToHiveGoal;

impl GoToHiveGoal {
    /// The goal's flags: MOVE.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// `canUse`: a hive close enough on a `#minecraft:beehives` block, no home, wants to
    /// enter, and not reached yet.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = bee_state(cx) else {
            return false;
        };
        let Some(hive) = data.hive_pos else {
            return false;
        };
        if bee::is_too_far_away(cx.mob.base().pos, hive) {
            return false;
        }
        if cx.mob.mob().mob.home.is_some() {
            return false;
        }
        if !wants_to_enter_hive(cx) {
            return false;
        }
        if has_reached_target(cx, hive) {
            return false;
        }
        crate::blocks::families::state::in_static_tag(
            cx.mob.world.state(hive),
            "minecraft:beehives",
        )
    }

    /// `canContinueToUse`: its `canUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the travelling and stuck counters reset.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx, |data| {
            data.go_to_hive_travelling_ticks = 0;
            data.go_to_hive_ticks_stuck = 0;
        });
    }

    /// `stop`: the counters reset, the navigation stopped and its visited-node multiplier
    /// reset.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx, |data| {
            data.go_to_hive_travelling_ticks = 0;
            data.go_to_hive_ticks_stuck = 0;
        });
        cx.nav.stop();
        cx.nav.reset_visited_nodes_multiplier();
    }

    /// `tick`: head for the hive. The journey is counted first and its cap
    /// drops and blacklists the hive before any navigation question; a busy
    /// navigation then holds the bee still. Far off it wanders toward the hive
    /// (or drops a too-far one); close in it presses a direct path and watches
    /// that path for a stall.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(state) = bee_state(cx) else {
            return;
        };
        let Some(hive) = state.hive_pos else {
            return;
        };
        if spend_hive_travel_tick(cx, &state) || !cx.nav.is_done() {
            return;
        }
        if closer_than(cx, hive, 16) {
            close_in_on_hive(cx, &state, hive);
        } else {
            seek_distant_hive(cx, hive);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// Count one hive-journey tick; past the cap the hive is dropped and blacklisted.
fn spend_hive_travel_tick(cx: &mut AiCx<'_, '_>, state: &BeeData) -> bool {
    let spent = state.go_to_hive_travelling_ticks + 1;
    set(cx, |data| data.go_to_hive_travelling_ticks = spent);
    if spent > reduced_tick_delay(MAX_TRAVELLING_TICKS) {
        drop_and_blacklist(cx);
        true
    } else {
        false
    }
}

/// Wander toward a hive that is not close, or drop it when it is too far away.
fn seek_distant_hive(cx: &mut AiCx<'_, '_>, hive: BlockPos) {
    if bee::is_too_far_away(cx.mob.base().pos, hive) {
        bee::drop_hive(cx.mob);
    } else {
        pathfind_randomly_towards(cx, hive);
    }
}

/// Press a direct path to a close hive, then watch the path for a stall.
fn close_in_on_hive(cx: &mut AiCx<'_, '_>, state: &BeeData, hive: BlockPos) {
    if !pathfind_directly_towards(cx, hive) {
        drop_and_blacklist(cx);
        return;
    }
    watch_hive_path_for_stall(cx, state);
}

/// Track the current path against the last one: an unchanged path counts stuck
/// ticks (past sixty the hive is dropped and the counter resets), a changed or
/// absent path becomes the one to compare against next.
fn watch_hive_path_for_stall(cx: &mut AiCx<'_, '_>, state: &BeeData) {
    let current = cx.nav.path().map(|path| (path.target, path.is_done()));
    if let (Some(previous), Some(now)) = (state.go_to_hive_last_path, current)
        && previous == now
    {
        let stuck = state.go_to_hive_ticks_stuck + 1;
        set(cx, |data| data.go_to_hive_ticks_stuck = stuck);
        if stuck > TICKS_BEFORE_HIVE_DROP {
            bee::drop_hive(cx.mob);
            set(cx, |data| data.go_to_hive_ticks_stuck = 0);
        }
    } else {
        set(cx, |data| data.go_to_hive_last_path = current);
    }
}

/// `dropAndBlacklistHive`: the hive is blacklisted (the list keeps three) and dropped.
fn drop_and_blacklist(cx: &mut AiCx<'_, '_>) {
    let hive = bee_state(cx).and_then(|data| data.hive_pos);
    if let Some(hive) = hive {
        set(cx, |data| {
            data.blacklisted_hives.push(hive);
            while data.blacklisted_hives.len() > MAX_BLACKLISTED_TARGETS {
                data.blacklisted_hives.remove(0);
            }
        });
    }
    bee::drop_hive(cx.mob);
}

/// `hasReachedTarget`: within two blocks, or a finished path to it.
fn has_reached_target(cx: &AiCx<'_, '_>, target: BlockPos) -> bool {
    if closer_than(cx, target, 2) {
        return true;
    }
    cx.nav
        .path()
        .is_some_and(|path| path.target == target && path.reached && path.is_done())
}

/// The search reach of one random air step: how far sideways and up the search
/// may wander, and the height shift toward the target.
struct AirStepReach {
    /// Horizontal reach of the search.
    horizontal: i32,
    /// Vertical reach of the search.
    vertical: i32,
    /// Height shift toward the target (past two blocks of vertical gap: four).
    height_shift: i32,
}

/// Work out the reach from the axis gaps: the Manhattan gap picks halved reaches
/// below fifteen and the defaults at or past it; the vertical gap past two picks
/// the height shift.
fn air_step_reach(from: BlockPos, target: BlockPos) -> AirStepReach {
    let gap_x = target.x - from.x;
    let gap_y = target.y - from.y;
    let gap_z = target.z - from.z;
    let manhattan = gap_x.abs() + gap_y.abs() + gap_z.abs();
    let (horizontal, vertical) = if manhattan < 15 {
        (manhattan / 2, manhattan / 2)
    } else {
        (6, 8)
    };
    let height_shift = if gap_y > 2 {
        4
    } else if gap_y < -2 {
        -4
    } else {
        0
    };
    AirStepReach {
        horizontal,
        vertical,
        height_shift,
    }
}

/// `pathfindRandomlyTowards`: pick a random air position toward the target and
/// step to it at speed 1, halving the visited-node multiplier first. All reach
/// figures are settled before the search runs, and the step is only taken (with
/// the halving) when the search found a position.
fn pathfind_randomly_towards(cx: &mut AiCx<'_, '_>, target: BlockPos) {
    let anchor = crate::entity::ai::navigation::bottom_center(target);
    let reach = air_step_reach(cx.mob.base().block_pos(), target);
    // Narrowed to a float first, then widened: the angle limit keeps that form.
    #[allow(clippy::cast_possible_truncation, reason = "the narrowing is pinned")]
    let heading_limit = f64::from((std::f64::consts::PI / 10.0) as f32);
    if let Some(next) = crate::entity::ai::goal::flying::air_pos_towards(
        cx.mob,
        &*cx.nav,
        reach.horizontal,
        reach.vertical,
        reach.height_shift,
        anchor,
        heading_limit,
    ) {
        cx.nav.set_visited_nodes_multiplier(0.5);
        cx.nav.move_to_pos(cx.mob, next.x, next.y, next.z, 1.0);
    }
}

/// `pathfindDirectlyTowards`: a direct path with the visited nodes multiplied by ten.
fn pathfind_directly_towards(cx: &mut AiCx<'_, '_>, target: BlockPos) -> bool {
    // `int closeEnough = this.closerThan(targetPos, 3) ? 1 : 2`.
    let reach = if closer_than(cx, target, 3) { 1 } else { 2 };
    cx.nav.set_visited_nodes_multiplier(10.0);
    let path = cx.nav.create_path_to_pos(cx.mob, target, reach);
    cx.nav.move_to_path(cx.mob, path, 1.0);
    cx.nav.path().is_some_and(|path| path.reached)
}

/// `Bee.BeeGoToKnownFlowerGoal`: paths to the remembered flower when nectar is long gone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GoToKnownFlowerGoal;

impl GoToKnownFlowerGoal {
    /// The goal's flags: MOVE.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// `canUse`: a saved flower, no home, more than 600 ticks without nectar, farther than
    /// two blocks.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = bee_state(cx) else {
            return false;
        };
        let Some(flower) = data.flower_pos else {
            return false;
        };
        if cx.mob.mob().mob.home.is_some() {
            return false;
        }
        if data.ticks_without_nectar_since_exiting_hive <= TICKS_BEFORE_GOING_TO_KNOWN_FLOWER {
            return false;
        }
        !closer_than(cx, flower, 2)
    }

    /// `canContinueToUse`: its `canUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the travelling counter resets.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx, |data| data.go_to_flower_travelling_ticks = 0);
    }

    /// `stop`: the counter resets, the navigation stopped and its multiplier reset.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx, |data| data.go_to_flower_travelling_ticks = 0);
        cx.nav.stop();
        cx.nav.reset_visited_nodes_multiplier();
    }

    /// `tick`: head for the remembered flower. The journey is counted first
    /// and its cap forgets the flower before any navigation question; a busy
    /// navigation then holds the bee still, and an idle one steps randomly
    /// toward the flower (forgetting one that is too far away).
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(state) = bee_state(cx) else {
            return;
        };
        let Some(flower) = state.flower_pos else {
            return;
        };
        if spend_flower_travel_tick(cx, &state) || !cx.nav.is_done() {
            return;
        }
        direct_flower_journey(cx, flower);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// Count one flower-journey tick; past the cap the flower is forgotten.
fn spend_flower_travel_tick(cx: &mut AiCx<'_, '_>, state: &BeeData) -> bool {
    let spent = state.go_to_flower_travelling_ticks + 1;
    set(cx, |data| data.go_to_flower_travelling_ticks = spent);
    if spent > reduced_tick_delay(MAX_TRAVELLING_TICKS) {
        bee::drop_flower(cx.mob);
        true
    } else {
        false
    }
}

/// Step randomly toward the remembered flower, forgetting one that is too far.
fn direct_flower_journey(cx: &mut AiCx<'_, '_>, flower: BlockPos) {
    if bee::is_too_far_away(cx.mob.base().pos, flower) {
        bee::drop_flower(cx.mob);
    } else {
        pathfind_randomly_towards(cx, flower);
    }
}

// =============================================================================================
// Flower goal
// =============================================================================================

/// `Bee.BeePollinateGoal`: finds a flower, hovers over it and gathers nectar. The
/// flower-locate wait lives on the bee (`BeeData`), not on this goal.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PollinateGoal {}

impl PollinateGoal {
    /// The goal's flags: MOVE.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// `canUse`: the bee's locate wait is over, no nectar, not raining, and a reachable
    /// flower nearby (saved and navigated to); otherwise a new 20..60 wait is drawn into
    /// the bee's wait. The wait itself counts down in the bee step, not here.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = bee_state(cx) else {
            return false;
        };
        if data.remaining_cooldown_before_locating_new_flower > 0 {
            return false;
        }
        if data.has_nectar {
            return false;
        }
        if cx.mob.world.context_ref().environment.raining {
            return false;
        }
        if let Some(flower) = find_nearby_flower(cx) {
            set(cx, |data| data.flower_pos = Some(flower));
            cx.nav.move_to_pos(
                cx.mob,
                f64::from(flower.x) + 0.5,
                f64::from(flower.y) + 0.5,
                f64::from(flower.z) + 0.5,
                1.2,
            );
            true
        } else {
            let retry = bee::MIN_FIND_FLOWER_RETRY_COOLDOWN
                + cx.mob.e().next_int(
                    bee::MAX_FIND_FLOWER_RETRY_COOLDOWN - bee::MIN_FIND_FLOWER_RETRY_COOLDOWN + 1,
                );
            set(cx, |data| {
                data.remaining_cooldown_before_locating_new_flower = retry;
            });
            false
        }
    }

    /// `canContinueToUse`: pollinating, a saved flower, not raining, and after 400 successful
    /// ticks a one-in-five draw.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = bee_state(cx) else {
            return false;
        };
        if !data.pollinating {
            return false;
        }
        if data.flower_pos.is_none() {
            return false;
        }
        if cx.mob.world.context_ref().environment.raining {
            return false;
        }
        if data.successful_pollinating_ticks > MIN_POLLINATION_TICKS {
            cx.mob.e().next_float() < 0.2
        } else {
            true
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the counters reset and the bee starts pollinating, resetting its no-nectar
    /// counter.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        set(cx, |data| {
            data.successful_pollinating_ticks = 0;
            data.pollinating_ticks = 0;
            data.last_sound_played_tick = 0;
            data.pollinating = true;
            data.ticks_without_nectar_since_exiting_hive = 0;
        });
    }

    /// `stop`: long enough sets the nectar; the navigation stops and the locate cooldown is
    /// reset to 200.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        let long_enough = bee_state(cx)
            .is_some_and(|data| data.successful_pollinating_ticks > MIN_POLLINATION_TICKS);
        set(cx, |data| {
            if long_enough {
                data.set_has_nectar(true);
            }
            data.pollinating = false;
        });
        cx.nav.stop();
        set(cx, |data| {
            data.remaining_cooldown_before_locating_new_flower =
                COOLDOWN_BEFORE_LOCATING_NEW_FLOWER;
        });
    }

    /// `tick`: hover over the flower. The pollinating count advances first
    /// (past its limit the flower is forgotten); from far off the bee aims at
    /// the flower top and stops there for this tick; close in it tends the
    /// hover spot, now and then shifting it, gathers a successful tick and
    /// may sound.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(state) = bee_state(cx) else {
            return;
        };
        let Some(flower) = state.flower_pos else {
            return;
        };
        let flower_top = Vec3::new(
            f64::from(flower.x) + 0.5,
            f64::from(flower.y) + HOVER_HEIGHT_WITHIN_FLOWER,
            f64::from(flower.z) + 0.5,
        );
        if spend_pollinating_tick(cx, &state) || approach_flower_from_far(cx, flower_top) {
            return;
        }
        tend_arrived_hover(cx, flower_top, &state);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// Advance the pollinating count; past the limit forget the flower first, then clear the flag and set the long locate wait.
fn spend_pollinating_tick(cx: &mut AiCx<'_, '_>, state: &BeeData) -> bool {
    let spent = state.pollinating_ticks + 1;
    set(cx, |data| data.pollinating_ticks = spent);
    if spent <= MAX_POLLINATING_TICKS {
        return false;
    }
    bee::drop_flower(cx.mob);
    set(cx, |data| {
        data.pollinating = false;
        data.remaining_cooldown_before_locating_new_flower = COOLDOWN_BEFORE_LOCATING_NEW_FLOWER;
    });
    true
}

/// From more than a block away, aim straight at the flower top and stop for this tick.
fn approach_flower_from_far(cx: &mut AiCx<'_, '_>, flower_top: Vec3) -> bool {
    if dist_sqr(cx.mob.base().pos, flower_top) <= 1.0 {
        return false;
    }
    set(cx, |data| data.hover_pos = Some(flower_top));
    cx.moves
        .set_wanted_position(flower_top.x, flower_top.y, flower_top.z, POLLINATE_SPEED);
    true
}

/// Close in: settle the hover spot, maybe shift it, aim at the spot, then count the success.
fn tend_arrived_hover(cx: &mut AiCx<'_, '_>, flower_top: Vec3, state: &BeeData) {
    let hover = state.hover_pos.unwrap_or(flower_top);
    set(cx, |data| data.hover_pos = Some(hover));
    let arrived = dist_sqr(cx.mob.base().pos, hover) <= ARRIVAL_THRESHOLD * ARRIVAL_THRESHOLD;
    if decide_hover_wanted(cx, flower_top, arrived) {
        let aimed = bee_state(cx)
            .and_then(|data| data.hover_pos)
            .unwrap_or(flower_top);
        cx.moves
            .set_wanted_position(aimed.x, aimed.y, aimed.z, POLLINATE_SPEED);
    }
    count_pollination_success_and_sound(cx);
}

/// Only on arrival draw for a fresh hover spot (two independent offset draws, navigation stopped) and look at the flower; a hold keeps the wanted spot unset.
fn decide_hover_wanted(cx: &mut AiCx<'_, '_>, flower_top: Vec3, arrived: bool) -> bool {
    if !arrived {
        return true;
    }
    let shifted = cx.mob.e().next_int(POSITION_CHANGE_CHANCE) == 0;
    if shifted {
        let offset_x = (cx.mob.e().next_float() * 2.0 - 1.0) * HOVER_POS_OFFSET;
        let offset_z = (cx.mob.e().next_float() * 2.0 - 1.0) * HOVER_POS_OFFSET;
        let fresh = Vec3::new(
            flower_top.x + f64::from(offset_x),
            flower_top.y,
            flower_top.z + f64::from(offset_z),
        );
        set(cx, |data| data.hover_pos = Some(fresh));
        cx.nav.stop();
    }
    cx.look
        .set_look_at_default(flower_top.x, flower_top.y, flower_top.z);
    shifted
}

/// Count one successful tick, then draw the sound chance: past sixty ticks since the last stamp, a passing draw stamps and sounds.
fn count_pollination_success_and_sound(cx: &mut AiCx<'_, '_>) {
    let successful = bee_state(cx).map_or(0, |data| data.successful_pollinating_ticks) + 1;
    set(cx, |data| data.successful_pollinating_ticks = successful);
    let last = bee_state(cx).map_or(0, |data| data.last_sound_played_tick);
    if cx.mob.e().next_float() < 0.05 && successful > last + 60 {
        set(cx, |data| data.last_sound_played_tick = successful);
        if let Some(sound) = crate::entity::mob::sounds::sound_id("minecraft:entity.bee.pollinate")
        {
            cx.mob.sound(sound, 1.0, 1.0);
        }
    }
}

/// `findNearbyFlower`: the first attracting block of the official box scan, whose
/// path reaches it. The box is every position within five on each axis, visited in
/// Manhattan-depth order (see [`box_by_manhattan_distance`]). A flower whose path
/// fails is remembered as unreachable for 600 ticks (`unreachableFlowerCache`): inside
/// that time it is skipped without a path attempt. Each search replaces the cache with
/// the entries it met, so an expired one is retried, a reachable flower is not kept, and
/// one no longer examined is dropped.
fn find_nearby_flower(cx: &mut AiCx<'_, '_>) -> Option<BlockPos> {
    let pos = cx.mob.base().block_pos();
    let now = cx.mob.world.game_time();
    let cached = bee_state(cx).map_or_else(HashMap::new, |data| data.unreachable_flower_cache);
    let mut kept = HashMap::new();
    let mut found = None;
    for flower in box_by_manhattan_distance(pos, FLOWER_SEARCH_RADIUS) {
        if !attracts_bees(cx.mob.world.as_dyn(), flower) {
            continue;
        }
        if let Some(&until) = cached.get(&flower)
            && now < until
        {
            kept.insert(flower, until);
            continue;
        }
        if cx
            .nav
            .create_path_to_pos(cx.mob, flower, 1)
            .is_some_and(|path| path.reached)
        {
            found = Some(flower);
            break;
        }
        kept.insert(flower, now + UNREACHABLE_FLOWER_TICKS);
    }
    set(cx, |data| data.unreachable_flower_cache = kept);
    found
}

/// The positions of the box around `origin` with every axis within `reach`, in the
/// official order (`BlockPos.withinBoxByManhattanDistance`): by Manhattan depth, then x
/// ascending, then y ascending, and for each the positive z before its mirror.
fn box_by_manhattan_distance(origin: BlockPos, reach: i32) -> Vec<BlockPos> {
    let mut positions = Vec::new();
    for depth in 0..=reach * 3 {
        let max_x = reach.min(depth);
        for x in -max_x..=max_x {
            let max_y = reach.min(depth - x.abs());
            for y in -max_y..=max_y {
                let z = depth - x.abs() - y.abs();
                if z > reach {
                    continue;
                }
                positions.push(BlockPos::new(origin.x + x, origin.y + y, origin.z + z));
                if z != 0 {
                    positions.push(BlockPos::new(origin.x + x, origin.y + y, origin.z - z));
                }
            }
        }
    }
    positions
}

// =============================================================================================
// Crop goal
// =============================================================================================

/// `Bee.BeeGrowCropGoal`: grows crops below the bee while it carries nectar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GrowCropGoal;

impl GrowCropGoal {
    /// The goal's flags (none).
    pub fn flags(&self) -> Flags {
        0
    }

    /// `canUse`: fewer than ten grown, a one-in-three draw passes, nectar and a valid hive.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(data) = bee_state(cx) else {
            return false;
        };
        if data.crops_grown_since_pollination >= MAX_CROPS_GROWABLE {
            return false;
        }
        if cx.mob.e().next_float() < 0.3 {
            return false;
        }
        if !data.has_nectar {
            return false;
        }
        let pos = cx.mob.base().pos;
        bee::is_hive_valid(cx.mob.world.as_dyn_mut(), pos, data.hive_pos)
    }

    /// `canContinueToUse`: its `canUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: nothing.
    pub fn start(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `stop`: nothing.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: one draw in thirty; then the two blocks below, each growable one aged by one
    /// (a crop, a stem, a sweet berry bush) with a level event and the grown counter.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if cx.mob.e().next_int(reduced_tick_delay(GROW_CHANCE)) != 0 {
            return;
        }
        let base = cx.mob.base().block_pos();
        for i in 1..=2 {
            let below = BlockPos::new(base.x, base.y - i, base.z);
            let state = cx.mob.world.state(below);
            if !crate::blocks::families::state::in_static_tag(state, "minecraft:bee_growables") {
                continue;
            }
            if let Some(grown) = grow_one(cx.mob.world.as_dyn_mut(), state, below) {
                cx.mob
                    .world
                    .context()
                    .events
                    .push(crate::world::events::WorldEvent::LevelEvent {
                        event: 2011,
                        pos: below,
                        data: 15,
                        global: false,
                        except: None,
                    });
                cx.mob
                    .world
                    .set_block_default(below, grown, crate::world::flags::UpdateFlags::ALL);
                set(cx, |data| data.crops_grown_since_pollination += 1);
            }
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// The next state of a `#minecraft:bee_growables` block under a bee, from the class checks of
/// `Bee.BeeGrowCropGoal.tick`: a `CropBlock`'s age conversion (a torchflower crop becomes the
/// flower), a stem's or a sweet berry bush's next age, or cave vines' bone meal (written
/// here, the caller reads the state back). `None` when it is fully grown or no class matches
/// (a pitcher crop is tagged but is a double plant, not a `CropBlock`).
fn grow_one(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> Option<u16> {
    use crate::blocks::families::state;
    let class = plank_data::physics::block_of_state(state).map_or("", |block| block.class);
    match class {
        "CropBlock" | "CarrotBlock" | "PotatoBlock" | "BeetrootBlock" | "TorchflowerCropBlock" => {
            let age = state::get_int(state, "age")?;
            (age < crate::growth::crops::crop_max_age(class))
                .then(|| crate::growth::crops::crop_state_for_age(state, age + 1))
        }
        "StemBlock" => {
            let age = state::get_int(state, "age")?;
            (age < crate::growth::crops::CROP_MAX_AGE)
                .then(|| state::with_int(state, "age", age + 1))
        }
        "SweetBerryBushBlock" => {
            let age = state::get_int(state, "age")?;
            (age < crate::growth::berries::MAX_AGE).then(|| state::with_int(state, "age", age + 1))
        }
        "CaveVinesBlock" | "CaveVinesPlantBlock" => {
            if state::get_bool(state, "berries") {
                return None;
            }
            crate::growth::growing::perform_bonemeal(world, state, pos);
            Some(world.state(pos))
        }
        _ => None,
    }
}

// =============================================================================================
// Wander goal
// =============================================================================================

/// `Bee.BeeWanderGoal`: a random hover position, drawn one time in ten when the navigation
/// is idle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WanderGoal;

impl WanderGoal {
    /// The goal's flags: MOVE.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// `canUse`: navigation done and a one-in-ten draw.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        cx.nav.is_done() && cx.mob.e().next_int(10) == 0
    }

    /// `canContinueToUse`: navigation in progress.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !cx.nav.is_done()
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: a random hover position towards the hive (when valid and far) or the view
    /// vector, navigated to at speed 1.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(target) = Self::find_pos(cx) else {
            return;
        };
        #[allow(
            clippy::cast_possible_truncation,
            reason = "Mth.floor of a coordinate in the world's range"
        )]
        let block = BlockPos::new(
            target.x.floor() as i32,
            target.y.floor() as i32,
            target.z.floor() as i32,
        );
        let path = cx.nav.create_path_to_pos(cx.mob, block, 1);
        cx.nav.move_to_path(cx.mob, path, 1.0);
    }

    /// `stop`: nothing.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: nothing.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

impl WanderGoal {
    /// `findPos`: towards the hive when it is valid and farther than the threshold, else the
    /// view vector; a hover position at 8 by 7 towards it, or an air position at 8, 4.
    fn find_pos(cx: &mut AiCx<'_, '_>) -> Option<Vec3> {
        let pos = cx.mob.base().pos;
        let hive = bee_state(cx).and_then(|data| data.hive_pos);
        let has_flower = bee_state(cx).is_some_and(|data| data.flower_pos.is_some());
        let reduction = if hive.is_none() && !has_flower {
            DEFAULT_WANDER_DISTANCE_REDUCTION
        } else {
            RESTRICTED_WANDER_DISTANCE_REDUCTION
        };
        let threshold = TOO_FAR_DISTANCE - reduction;
        let direction = if let Some(hive) = hive {
            let valid = bee::is_hive_valid(cx.mob.world.as_dyn_mut(), pos, Some(hive));
            if valid && !closer_than(cx, hive, threshold) {
                let hive_vec = centre(hive);
                Vec3::new(hive_vec.x - pos.x, hive_vec.y - pos.y, hive_vec.z - pos.z)
            } else {
                view_vector(cx.mob.base().yaw, cx.mob.base().pitch)
            }
        } else {
            view_vector(cx.mob.base().yaw, cx.mob.base().pitch)
        };
        let towards = normalize(direction);
        // `HoverRandomPos.getPos(this, 8, 7, dir.x, dir.z, PI/2, 3, 1)`.
        if let Some(found) = crate::entity::ai::goal::flying::hover_pos(
            cx.mob, &*cx.nav, 8, 7, towards.x, towards.z, 3, 1,
        ) {
            return Some(found);
        }
        // `AirAndWaterRandomPos.getPos(this, 8, 4, -2, dir.x, dir.z, PI/2)`.
        crate::entity::ai::goal::flying::air_and_water_pos(
            cx.mob,
            &*cx.nav,
            8,
            4,
            -2,
            towards.x,
            towards.z,
            f64::from(std::f32::consts::FRAC_PI_2),
        )
    }
}

/// `Entity.getViewVector(0)` without partial ticks.
fn view_vector(yaw: f32, pitch: f32) -> Vec3 {
    let yaw = f64::from(yaw) * std::f64::consts::PI / 180.0;
    let pitch = f64::from(pitch) * std::f64::consts::PI / 180.0;
    let xz = pitch.cos();
    Vec3::new(-(yaw.sin()) * xz, -pitch.sin(), yaw.cos() * xz)
}

/// `Vec3.normalize`, zero kept.
fn normalize(v: Vec3) -> Vec3 {
    let length = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if length < 1.0e-4 {
        return Vec3::ZERO;
    }
    Vec3::new(v.x / length, v.y / length, v.z / length)
}
