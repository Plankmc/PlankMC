//! `minecraft:strider` (M11c1 NF): an `Animal` that walks on lava and shivers out of it.
//!
//! **Goals** (insertion order): panic 1.65 (1), breed 1.0 (2), tempt 1.4 with
//! `#strider_tempt_items` (3), [`StriderGoal::GoToLava`] (4), follow parent 1.0 (5), stroll
//! 1.0 every 60 ticks (7), look at players within 8 (8), random look around (8), look at striders
//! within 8 (9). The constructor gives water a malus of -1, lava 0, and fire and the fire
//! neighbour 0; its navigation is the ground one, whose stable destinations include lava.
//!
//! **Lava**: `canStandOnFluid(lava)`. The collision context of its moves, its path searches
//! and its travel treat a source lava block as a 0.5-high slab while its feet are above it and
//! no lava lies over it ([`crate::entity::physics::shapes`]); its travel is the air one while
//! it stands in lava ([`stands_on_lava_here`]); the path evaluator starts from the last lava
//! block of its column. `floatStrider` (after the tick) puts it on the ground at the surface
//! and otherwise buoys it (`motion = motion * 0.5 + (0, 0.05, 0)`); its fall distance is
//! reset instead of hurting it while it is in lava.
//!
//! **Shivering**: before each tick (not `NoAI`) it is suffocating unless its block, the block
//! it stands on (`getOnPos(0.2)`) is in `#strider_warm_blocks`, it touches lava (the height of
//! the previous tick's fluid update) or it rides a strider that is not suffocating. The flag
//! is synched and applies the transient speed modifier `-0.34` (`add_multiplied_base`). A
//! tempted strider makes a happy sound on `E.nextInt(140) == 0`, a panicking one a retreat
//! sound on `E.nextInt(60) == 0`, each tick; neither plays its ambient sound.
//!
//! **Spawning**: lava placement and air above the lava column. `finalizeSpawn` (an adult): with
//! `L.nextInt(30) == 0` outside peaceful a zombified piglin jockey (a baby with `L.nextFloat() <
//! 0.05`, finalized for `JOCKEY`, holding a warped fungus on a stick) on a saddled strider
//! whose saddle is always dropped; else with `L.nextInt(10) == 0` a baby strider jockey (age
//! -24000); else the ageable group of chance 0.5.
//!
//! Out of scope (M11d): riding by a player, the saddle's equip interaction and the steering
//! boost. Known difference: the step sound's cadence (`nextStep`) is the shared one.
use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::sounds::MobSoundSet;
use super::super::spawn::{AgeableGroup, Finalize, SpawnGroupData, ZombieGroup};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::attribute::{AttributeModifier, Operation};
use crate::entity::EntityKind;
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::goal::animal::{BreedGoal, FollowParentGoal, PanicGoal, TemptGoal};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::RandomStrollGoal;
use crate::entity::ai::goal::target::{EntityClass, within_home};
use crate::entity::ai::goal::{Flags, GoalKind, JUMP, MOVE, reduced_tick_delay};
use crate::entity::ai::path::types::{PathMode, PathType, is_pathfindable};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::fluids::state::fluid_state;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `SUFFOCATING_MODIFIER_ID`.
const SUFFOCATING_MODIFIER: &str = "minecraft:suffocating";
/// The tag of the blocks a strider is warm in.
const WARM_BLOCKS: &str = "minecraft:strider_warm_blocks";
/// A baby strider's age (`setAge(-24000)`).
const BABY_AGE: i32 = -24000;

/// `Strider`'s fields (nothing is saved).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StriderData {
    /// The on-a-stick boost (`ItemBasedSteering`; M11d RD).
    pub boost: super::super::steer::BoostState,
    /// `isSuffocating()`, as the last tick set it (M11d RD reads it for the cold speed).
    pub suffocating: bool,
    /// `getFluidHeight(LAVA)` as the last fluid update left it (the tick's own is made before
    /// the tick; the shivering test reads the previous one).
    pub lava_height: f64,
    /// A tempt goal is running (`isBeingTempted`), as the tick began.
    pub tempted: bool,
    /// A panic goal is running (`isPanicking`), as the tick began.
    pub panicking: bool,
}

impl StriderData {
    /// `readAdditionalSaveData`'s species part: the on-a-stick boost (26.4).
    pub fn load(&mut self, nbt: &Compound) {
        super::super::steer::load(&mut self.boost, nbt);
    }

    /// `addAdditionalSaveData`'s species part: the on-a-stick boost (26.4).
    pub fn save(&self, out: &mut Compound) {
        super::super::steer::save(&self.boost, out);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// The strider's fields of a mob.
pub fn data(mob: &Mob) -> Option<&StriderData> {
    match &mob.species {
        Species::Strider(data) => Some(data),
        _ => None,
    }
}

/// The strider's fields of a mob, mutable.
pub fn data_mut(mob: &mut Mob) -> Option<&mut StriderData> {
    match &mut mob.species {
        Species::Strider(data) => Some(data),
        _ => None,
    }
}

// =============================================================================================
// Standing on lava
// =============================================================================================

/// Whether the mob can stand on lava (`canStandOnFluid`): a strider.
pub fn stands_on_lava_kind(mob: &Mob) -> bool {
    matches!(mob.species, Species::Strider(_))
}

/// [`stands_on_lava_kind`] of the stored entity `id`.
pub fn stands_on_lava(world: &dyn BlockWorld, id: i32) -> bool {
    world.context_ref().entities.get(id).is_some_and(
        |entity| matches!(&entity.kind, EntityKind::Mob(mob) if stands_on_lava_kind(mob)),
    )
}

/// Whether the stored mob `id` can stand on the lava of its own block
/// (`canStandOnFluid(level.getFluidState(blockPosition()))`): its travel is not the fluid's.
pub fn stands_on_lava_here(world: &dyn BlockWorld, id: i32) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    matches!(&entity.kind, EntityKind::Mob(mob) if stands_on_lava_kind(mob))
        && fluid_state(world.state(entity.base.block_pos())).is_lava()
}

/// `isInLava()` of the stored strider `id` from the last fluid update: lava over its box
/// bottom, not on its first tick. Any other mob answers false.
pub fn in_lava(world: &dyn BlockWorld, id: i32) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    data(mob).is_some_and(|data| data.lava_height > 0.0) && entity.base.tick_count > 1
}

/// `canStandOnFluid(fluid)`: the lava.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state_id: u16) -> bool {
    stands_on_lava_kind(mob) && fluid_state(fluid_state_id).is_lava()
}

/// `getWalkTargetValue(pos)`: lava 10, else unreachable while in lava, else 0. `None` for any
/// other mob.
pub fn walk_target_value(cx: &MobCtx<'_>, pos: BlockPos) -> Option<f32> {
    data(cx.mob())?;
    let world = cx.world.as_dyn();
    Some(if fluid_state(world.state(pos)).is_lava() {
        10.0
    } else if in_lava(world, cx.id) {
        f32::NEG_INFINITY
    } else {
        0.0
    })
}

/// `isSuffocating()`: the synched flag.
pub fn is_suffocating(world: &dyn BlockWorld, id: i32) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    index(entity.base.type_id, "DATA_SUFFOCATING")
        .and_then(|slot| entity.base.data.get(slot))
        .is_some_and(|value| *value == DataValue::Boolean(true))
}

/// `setSuffocating(flag)`: the synched flag and the transient speed modifier.
fn set_suffocating(cx: &mut MobCtx<'_>, flag: bool) {
    let Some(entity) = cx.world.context().entities.get_mut(cx.id) else {
        return;
    };
    if let Some(slot) = index(entity.base.type_id, "DATA_SUFFOCATING") {
        entity.base.data.set(slot, DataValue::Boolean(flag));
    }
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    if let Species::Strider(data) = &mut mob.species {
        data.suffocating = flag;
    }
    let attributes = &mut mob.living.attributes;
    if flag {
        attributes.add_modifier(
            "minecraft:movement_speed",
            AttributeModifier::new(
                SUFFOCATING_MODIFIER,
                f64::from(-0.34_f32),
                Operation::AddMultipliedBase,
            ),
            false,
        );
    } else {
        attributes.remove_modifier("minecraft:movement_speed", SUFFOCATING_MODIFIER);
    }
}

// =============================================================================================
// Goals
// =============================================================================================

/// `registerGoals` and the constructor's maluses (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let goals = &mut ai.goals;
    goals.add(1, GoalKind::Panic(PanicGoal::new(1.65)));
    goals.add(2, GoalKind::Breed(BreedGoal::new(1.0)));
    goals.add(
        3,
        GoalKind::Tempt(TemptGoal::for_tag(
            1.4,
            "minecraft:strider_tempt_items",
            false,
        )),
    );
    goals.add(
        4,
        GoalKind::Strider(StriderGoal::GoToLava(StriderGoToLava::NEW)),
    );
    goals.add(5, GoalKind::FollowParent(FollowParentGoal::new(1.0)));
    let mut stroll = RandomStrollGoal::new(1.0);
    stroll.interval = 60;
    goals.add(7, GoalKind::RandomStroll(stroll));
    goals.add(
        8,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0)),
    );
    goals.add(
        8,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    goals.add(
        9,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Exact(type_id), 8.0)),
    );
    ai.navigation.set_malus(PathType::Water, -1.0);
    ai.navigation.set_malus(PathType::Lava, 0.0);
    ai.navigation.set_malus(PathType::FireInNeighbor, 0.0);
    ai.navigation.set_malus(PathType::Fire, 0.0);
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// The strider's goals.
#[derive(Debug, Clone, PartialEq)]
pub enum StriderGoal {
    /// `StriderGoToLavaGoal` (`MoveToBlockGoal` with a search range of 8 and a vertical range
    /// of 2).
    GoToLava(StriderGoToLava),
}

impl StriderGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[Self::GoToLava(StriderGoToLava::NEW)];

    /// The goal's flags.
    #[allow(clippy::match_same_arms, reason = "one arm per vanilla goal")]
    pub fn flags(&self) -> Flags {
        match self {
            Self::GoToLava(_) => MOVE | JUMP,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::GoToLava(_) => "StriderGoToLavaGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::GoToLava(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::GoToLava(goal) => {
                !in_lava(cx.mob.world.as_dyn(), cx.mob.id)
                    && StriderGoToLava::is_valid_target(cx.mob, goal.block_pos)
            }
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::GoToLava(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        let _ = (self, cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::GoToLava(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// `StriderGoToLavaGoal` (and `MoveToBlockGoal`'s state).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StriderGoToLava {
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
}

/// `speedModifier`.
const GO_TO_LAVA_SPEED: f64 = 1.0;
/// `searchRange`.
const SEARCH_RANGE: i32 = 8;
/// `verticalSearchRange`.
const VERTICAL_SEARCH_RANGE: i32 = 2;

impl StriderGoToLava {
    /// A fresh goal.
    pub const NEW: Self = Self {
        next_start_tick: 0,
        try_ticks: 0,
        max_stay_ticks: 0,
        block_pos: BlockPos::new(0, 0, 0),
        reached_target: false,
    };

    /// `isValidTarget`: a lava block with a block over it a land mob can enter.
    fn is_valid_target(mob: &MobCtx<'_>, pos: BlockPos) -> bool {
        let world = mob.world.as_dyn();
        let lava = plank_data::blocks::block_of_state(world.state(pos))
            .is_some_and(|block| block.name == "minecraft:lava");
        lava && is_pathfindable(
            world.state(BlockPos::new(pos.x, pos.y + 1, pos.z)),
            PathMode::Land,
        )
    }

    /// `canUse`: out of lava, the start delay counts down; else it is redrawn
    /// (`reducedTickDelay(200 + E.nextInt(200))`, before the search) and a block searched.
    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if in_lava(cx.mob.world.as_dyn(), cx.mob.id) {
            return false;
        }
        if self.next_start_tick > 0 {
            self.next_start_tick -= 1;
            return false;
        }
        self.next_start_tick = reduced_tick_delay(200 + cx.mob.e().next_int(200));
        self.find_nearest_block(cx.mob)
    }

    /// `findNearestBlock`: layers `0, 1, -1, 2, ...` (the block below the mob's is layer 0),
    /// rings of growing radius, `x` and `z` alternating outward; the first valid target inside
    /// the home.
    fn find_nearest_block(&mut self, mob: &MobCtx<'_>) -> bool {
        let origin = mob.base().block_pos();
        let mut y = 0;
        while y <= VERTICAL_SEARCH_RANGE {
            for r in 0..SEARCH_RANGE {
                let mut x = 0;
                while x <= r {
                    let mut z = if x < r && x > -r { r } else { 0 };
                    while z <= r {
                        let pos = BlockPos::new(origin.x + x, origin.y + y - 1, origin.z + z);
                        if within_home(mob, pos) && Self::is_valid_target(mob, pos) {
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

    /// `start`: walks to the block above the lava, the give-up bookkeeping
    /// (`E.nextInt(E.nextInt(1200) + 1200) + 1200`).
    fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let lava_block = self.block_pos;
        // The destination is the centre of the block above the lava; the walk there
        // starts before any of the give-up bookkeeping below.
        let destination = (
            f64::from(lava_block.x) + 0.5,
            f64::from(lava_block.y + 1),
            f64::from(lava_block.z) + 0.5,
        );
        cx.nav.move_to_pos(
            cx.mob,
            destination.0,
            destination.1,
            destination.2,
            GO_TO_LAVA_SPEED,
        );
        self.try_ticks = 0;
        // Draw order matters: the first draw widens the bound of the second, and the
        // second result is raised again to give the stay limit.
        let draw_stay_limit = |cx: &mut AiCx<'_, '_>| {
            let widened_bound = cx.mob.e().next_int(1200) + 1200;
            cx.mob.e().next_int(widened_bound) + 1200
        };
        self.max_stay_ticks = draw_stay_limit(cx);
    }

    /// `MoveToBlockGoal.tick` with the lava block itself as the target
    /// (`getMoveToTarget`): within 1 block of its centre the goal counts down, else it counts
    /// up and every 20 ticks walks to it again.
    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let target = self.block_pos;
        let pos = cx.mob.base().pos;
        let (dx, dy, dz) = (
            f64::from(target.x) + 0.5 - pos.x,
            f64::from(target.y) + 0.5 - pos.y,
            f64::from(target.z) + 0.5 - pos.z,
        );
        if dx * dx + dy * dy + dz * dz < 1.0 {
            self.reached_target = true;
            self.try_ticks -= 1;
        } else {
            self.reached_target = false;
            self.try_ticks += 1;
            if self.try_ticks % 20 == 0 {
                cx.nav.move_to_pos(
                    cx.mob,
                    f64::from(target.x) + 0.5,
                    f64::from(target.y),
                    f64::from(target.z) + 0.5,
                    GO_TO_LAVA_SPEED,
                );
            }
        }
    }
}

// =============================================================================================
// Spawning
// =============================================================================================

/// `Strider.finalizeSpawn` (see the module documentation).
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    if fin.mob.is_baby() {
        fin.generic(group);
        return;
    }
    // `ServerLevel.isSpawningMonsters`: the game rules `spawn_mobs` and `spawn_monsters`.
    let rules = &fin.world.context_ref().rules;
    let spawning_monsters = rules.spawn_mobs && rules.spawn_monsters;
    let jockey_chance = fin.l().next_int_bounded(30) == 0 && spawning_monsters;
    let piglin = crate::entity::types::type_id("minecraft:zombified_piglin");
    let strider = crate::entity::types::type_id("minecraft:strider");
    if let (true, Some(piglin)) = (jockey_chance, piglin) {
        let rider = super::super::spawn::create(fin.world, piglin, pos);
        let baby = fin.l().next_float() < 0.05;
        let mut rider_group = SpawnGroupData {
            zombie: Some(ZombieGroup {
                baby,
                can_spawn_jockey: false,
                tried_camel_husk: false,
            }),
            ..SpawnGroupData::default()
        };
        fin.finalize_jockey(rider, &mut rider_group, (pos, yaw), |rider| {
            if let EntityKind::Mob(mob) = &mut rider.kind
                && let Some(item) = ItemId::from_name("minecraft:warped_fungus_on_a_stick")
            {
                mob.mob
                    .equipment
                    .set(EquipmentSlot::Mainhand, ItemStack::of(item, 1));
            }
        });
        fin.equip(EquipmentSlot::Saddle, "minecraft:saddle");
        fin.mob.mob.drop_chances.set(EquipmentSlot::Saddle, 2.0);
        *group = ageable_group(0.0);
    } else if let (true, Some(strider)) = (fin.l().next_int_bounded(10) == 0, strider) {
        let mut rider = super::super::spawn::create(fin.world, strider, pos);
        super::super::breeding::set_age_of(&mut rider, BABY_AGE);
        let mut none = SpawnGroupData::default();
        fin.finalize_jockey(rider, &mut none, (pos, yaw), |_| {});
        *group = ageable_group(0.0);
    } else {
        *group = ageable_group(0.5);
    }
    fin.generic(group);
}

/// `new AgeableMob.AgeableMobGroupData(chance)`.
fn ageable_group(chance: f32) -> SpawnGroupData {
    SpawnGroupData {
        ageable: Some(AgeableGroup {
            size: 0,
            should_spawn_baby: true,
            baby_chance: chance,
        }),
        ..SpawnGroupData::default()
    }
}

/// `Strider.checkStriderSpawnRules`: the first position above the lava column holds air.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = (type_id, reason, l);
    let mut check = pos;
    loop {
        check = BlockPos::new(check.x, check.y + 1, check.z);
        if !fluid_state(world.state(check)).is_lava() {
            break;
        }
    }
    plank_data::blocks::is_air(world.state(check))
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &StriderData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}

// =============================================================================================
// Ticking
// =============================================================================================

/// `customServerAiStep`.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (cx, brain);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// `Strider.tick` before `super.tick()`: the happy and retreat sounds, the shivering, and the
/// lava the coming fluid update will measure (the height is read by the next tick).
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    let (tempted, panicking) = cx.mob().ai.as_ref().map_or_else(
        || data(cx.mob()).map_or((false, false), |data| (data.tempted, data.panicking)),
        |ai| {
            let running =
                |wanted: fn(&GoalKind) -> bool| ai.goals.running().any(|(_, goal)| wanted(goal));
            (
                running(|goal| matches!(goal, GoalKind::Tempt(_))),
                running(|goal| matches!(goal, GoalKind::Panic(_))),
            )
        },
    );
    if let Some(data) = data_mut(cx.mob_mut()) {
        data.tempted = tempted;
        data.panicking = panicking;
    }
    if tempted && cx.e().next_int(140) == 0 {
        make_sound(cx, "minecraft:entity.strider.happy");
    } else if panicking && cx.e().next_int(60) == 0 {
        make_sound(cx, "minecraft:entity.strider.retreat");
    }
    if !cx.mob().mob.no_ai {
        let world = cx.world.as_dyn();
        let base = cx.base();
        let inside = world.state(base.block_pos());
        let on = world.state(crate::entity::physics::support::on_pos(
            world,
            base.pos,
            base.physics.support.block,
            0.2,
        ));
        let warm_lava = data(cx.mob()).is_some_and(|data| data.lava_height > 0.0);
        let in_warm = crate::blocks::families::state::in_static_tag(inside, WARM_BLOCKS)
            || crate::blocks::families::state::in_static_tag(on, WARM_BLOCKS)
            || warm_lava;
        let on_warm_strider = base.vehicle.is_some_and(|vehicle| {
            matches!(
                world.context_ref().entities.get(vehicle).map(|e| &e.kind),
                Some(EntityKind::Mob(mob)) if data(mob).is_some()
            ) && !is_suffocating(world, vehicle)
        });
        set_suffocating(cx, !in_warm && !on_warm_strider);
    }
    // The fluid update of the coming base tick measures the lava at this position.
    let height = crate::entity::physics::fluid::lava_height(cx.world.as_dyn(), cx.id);
    if let Some(data) = data_mut(cx.mob_mut()) {
        data.lava_height = height.unwrap_or(0.0);
    }
    false
}

/// `Entity.makeSound(sound)`: the sound at the mob's volume and voice pitch.
fn make_sound(cx: &mut MobCtx<'_>, name: &str) {
    let Some(sound) = super::super::sounds::sound_id(name) else {
        return;
    };
    let volume = super::super::living::sound_volume(cx.type_id());
    let pitch = super::super::sounds::voice_pitch(cx);
    cx.sound(sound, volume, pitch);
}

/// `floatStrider` after the living tick: in lava it stands on the surface (above the 0.5-high
/// slab with no lava over its block) or is buoyed.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    if cx.entity().is_none() || !in_lava(cx.world.as_dyn(), cx.id) {
        return;
    }
    let block = cx.base().block_pos();
    let above = BlockPos::new(block.x, block.y + 1, block.z);
    let surface = cx.base().pos.y > f64::from(block.y) + 0.5 - f64::from(1.0e-5_f32)
        && !fluid_state(cx.world.state(above)).is_lava();
    let base = cx.base_mut();
    if surface {
        base.on_ground = true;
    } else {
        base.motion = Vec3::new(
            base.motion.x * 0.5,
            base.motion.y * 0.5 + 0.05,
            base.motion.z * 0.5,
        );
    }
}

/// `checkFallDamage` in lava resets the fall distance instead of hurting: whether the landing
/// of the stored mob `id` is voided (its fall distance reset).
pub fn voids_landing(world: &mut dyn BlockWorld, id: i32) -> bool {
    if !in_lava(world.as_dyn(), id) {
        return false;
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.fall_distance = 0.0;
    }
    true
}

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` after the living one.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` before the living one: `Some` answers the hurt.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = (world, id, source, amount);
    None
}

/// `mobInteract`'s species part: a saddle mounts its player, a saddle item equips into the
/// saddle slot; the breeding core decides the rest (M11d RD).
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let held = super::super::steer::held_item(cx.world.as_dyn(), player, hand);
    let food = is_food(held);
    let saddled = super::super::saddle::is_saddled(cx.mob());
    let riding = !cx.base().passenger_ids.is_empty();
    let sneaking =
        super::super::steer::player_facts(cx.world.as_dyn(), player).is_some_and(|p| p.sneaking);
    if !food && saddled && !riding && !sneaking {
        if crate::entity::mount::mount_player(cx.world, cx.players, player, cx.id) {
            return InteractionResult::Success(crate::interaction::use_on::SwingSource::Server);
        }
        return InteractionResult::Pass;
    }
    if super::super::saddle::try_equip_from_use(cx, player, hand) {
        return InteractionResult::Success(crate::interaction::use_on::SwingSource::Server);
    }
    InteractionResult::Pass
}

/// `Saddleable.isSaddleable`: a strider can wear a saddle.
pub fn can_use_saddle(mob: &Mob) -> bool {
    matches!(mob.species, Species::Strider(_))
}

/// `getRiddenInput`: forward only.
pub fn ridden_input(_mob: &Mob, _input: crate::entity::riding::RideInput) -> Vec3 {
    Vec3::new(0.0, 0.0, 1.0)
}

/// `getRiddenSpeed`: `movement_speed * (suffocating ? 0.35 : 0.55) * boostFactor`.
pub fn ridden_speed(mob: &Mob) -> f32 {
    let speed = mob.living.attributes.value("minecraft:movement_speed");
    let cold = data(mob).is_some_and(|data| data.suffocating);
    // Java's `0.35F` and `0.55F` are floats promoted to double: keep their exact value.
    let factor = if cold {
        f64::from(0.35_f32)
    } else {
        f64::from(0.55_f32)
    };
    #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
    {
        (speed * factor * f64::from(super::super::steer::boost_factor(mob))) as f32
    }
}

/// `tickRidden`: the rider's yaw and half its pitch, the body and head turned with it, then
/// the boost ticks.
pub fn tick_ridden(cx: &mut MobCtx<'_>, rider: i32, _input: Vec3) {
    let Some(rider_living) = cx.players.living(rider) else {
        return;
    };
    let yaw = rider_living.yaw;
    let pitch = rider_living.pitch * 0.5;
    {
        let base = cx.base_mut();
        base.yaw = yaw;
        base.pitch = pitch;
        base.old_yaw = yaw;
    }
    {
        let body = &mut cx.mob_mut().mob.body;
        body.head_yaw = yaw;
        body.old_head_yaw = yaw;
        body.body_yaw = yaw;
        body.old_body_yaw = yaw;
    }
    super::super::steer::tick_boost_synced(cx);
}

/// `getControllingPassenger() instanceof Player`: saddled and holding a warped fungus on a
/// stick.
pub fn player_controls(mob: &Mob, hands: &[ItemId]) -> bool {
    super::super::saddle::is_saddled(mob) && super::super::steer::holds_steering_item(mob, hands)
}

/// The mob's sound events: no ambient sound while panicking or tempted; the lava step in
/// lava.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    let sound = super::super::sounds::sound_id;
    let quiet = data(mob).is_some_and(|data| data.panicking || data.tempted);
    let in_lava = data(mob).is_some_and(|data| data.lava_height > 0.0);
    MobSoundSet {
        ambient: if quiet {
            None
        } else {
            sound("minecraft:entity.strider.ambient")
        },
        hurt: sound("minecraft:entity.strider.hurt"),
        death: sound("minecraft:entity.strider.death"),
        step: sound(if in_lava {
            "minecraft:entity.strider.step_lava"
        } else {
            "minecraft:entity.strider.step"
        }),
    }
}

/// `playEatingSound` after a feeding: `STRIDER_EAT` at pitch `1 + (E.nextFloat() -
/// E.nextFloat()) * 0.2`.
pub fn play_eating_sound(cx: &mut MobCtx<'_>) {
    let Some(sound) = super::super::sounds::sound_id("minecraft:entity.strider.eat") else {
        return;
    };
    let first = cx.e().next_float();
    let second = cx.e().next_float();
    cx.sound(sound, 1.0, 1.0 + (first - second) * 0.2);
}

/// `getBaseExperienceReward`: an animal's 1 to 3 (none for a baby).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = (cx, target, power);
}

/// The species' own move control: whether it ran instead of the default one.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (cx, moves, jump, nav_done);
    false
}

/// `isFood`: `#minecraft:strider_food` (warped fungus).
pub fn is_food(item: ItemId) -> bool {
    super::cow::item_tagged(item, "minecraft:strider_food")
}

/// `canAttack(target)`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    crate::entity::ai::targeting::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    let _ = stack;
    false
}

/// `thunderHit`: the base `Entity.thunderHit`.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity` with this mob as the killer: whether the victim's death drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// Whether the kind replaces the ground `travel` ([`travel`]).
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel` of the stored mob `id`; the landing with a fall it made.
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let _ = (world, id);
    None
}

/// `isSensitiveToWater`'s damage at the tail of `aiStep`.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    super::enderman::hurt_by_water(cx);
}

/// The kind's part of `setTarget` once the target changed.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `remove`, before the record leaves.
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}

/// `removeWhenFarAway`: `None` keeps the shared rule.
pub fn remove_when_far_away(species: &Species, named: bool) -> Option<bool> {
    let _ = (species, named);
    None
}
