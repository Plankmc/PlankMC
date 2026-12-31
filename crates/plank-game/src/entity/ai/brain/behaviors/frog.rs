//! The frog's and tadpole's own brain behaviors (M11d FR): `Croak`, `TryFindLand`,
//! `TryFindLandNearLiquid`, `TryLaySpawnOnFluidNearLand`, `LongJumpMidJump`,
//! `LongJumpToPreferredBlock` and `ShootTongue`.
//!
//! Random sources (design D5): a timed leaf's duration and the long jump's pick and jump
//! vector draws come from `L`; nothing here draws from `E` except the pause of the long jump
//! (`body.setYRot(body.yBodyRot)` has no draw).

use plank_types::{BlockPos, Vec3};

use super::memory_ops::MobPredicate;
use super::panic::manhattan_box;
use super::set_walk_and_look;
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{
    Access, Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::data::{DataValue, index};
use crate::entity::mob::kinds::frog;
use crate::loot::random::RandomSource;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// `Pose.STANDING`'s enum id.
pub const POSE_STANDING: i32 = 0;
/// `Pose.LONG_JUMPING`'s enum id.
pub const POSE_LONG_JUMPING: i32 = 6;
/// `Pose.CROAKING`'s enum id.
pub const POSE_CROAKING: i32 = 8;
/// `Pose.USING_TONGUE`'s enum id.
pub const POSE_USING_TONGUE: i32 = 9;

/// The mob's pose (the `DATA_POSE` synched value, standing when unset).
pub fn pose(cx: &AiCx<'_, '_>) -> i32 {
    let type_id = cx.mob.type_id();
    index(type_id, "DATA_POSE")
        .and_then(|slot| match cx.mob.base().data.get(slot) {
            Some(DataValue::Int(pose)) => Some(*pose),
            _ => None,
        })
        .unwrap_or(POSE_STANDING)
}

/// `setPose(pose)`: the pose metadata.
pub fn set_pose(cx: &mut AiCx<'_, '_>, pose: i32) {
    let type_id = cx.mob.type_id();
    let Some(slot) = index(type_id, "DATA_POSE") else {
        return;
    };
    cx.mob
        .base_mut()
        .data
        .set_typed(type_id, slot, DataValue::Int(pose));
}

/// `Entity.onGround()` (a [`MobPredicate`] for `BehaviorBuilder.triggerIf`).
pub fn on_ground(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    cx.mob.base().on_ground
}

/// `Entity.isInWater()` (a [`MobPredicate`] for `BehaviorBuilder.triggerIf`).
pub fn in_water(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    cx.mob.base().physics.in_water
}

/// `BehaviorBuilder.triggerIf(Entity::onGround)`.
pub fn trigger_if_on_ground() -> BehaviorNode {
    BehaviorNode::OneShot(OneShotKind::TriggerIf(
        MobPredicate(on_ground),
        Box::new(OneShotKind::Always),
    ))
}

/// `BehaviorBuilder.triggerIf(Entity::isInWater)`.
pub fn trigger_if_in_water() -> BehaviorNode {
    BehaviorNode::OneShot(OneShotKind::TriggerIf(
        MobPredicate(in_water),
        Box::new(OneShotKind::Always),
    ))
}

// =============================================================================================
// Croak
// =============================================================================================

/// `Croak`: with no walk target and while standing, croaks for 60 ticks (pose `CROAKING`,
/// only when not in a liquid), within a 100-tick timeout.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Croak {
    /// `croakCounter`.
    pub croak_counter: i32,
}

/// `CROAK_TICKS`.
pub const CROAK_TICKS: i32 = 60;
/// `TIME_OUT_DURATION`.
pub const CROAK_TIMEOUT: i32 = 100;

impl Croak {
    /// The node: a leaf lasting 100 ticks.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::Croak(Self { croak_counter: 0 }),
            CROAK_TIMEOUT,
            CROAK_TIMEOUT,
        )
    }

    /// The behavior's memory requirements: no walk target.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)]
    }

    /// `checkExtraStartConditions`: standing.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        _: &mut Memories,
    ) -> bool {
        pose(cx) == POSE_STANDING
    }

    /// `start`: not in a liquid, the croaking pose and a fresh counter.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        let base = cx.mob.base();
        let in_liquid = base.physics.in_water
            || crate::fluids::state::fluid_state(cx.mob.world.state(base.block_pos())).is_lava();
        if !in_liquid {
            set_pose(cx, POSE_CROAKING);
            self.croak_counter = 0;
        }
    }

    /// `canStillUse`: the 60 ticks are not over.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        self.croak_counter < CROAK_TICKS
    }

    /// `tick`: counts.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        self.croak_counter += 1;
    }

    /// `stop`: standing again.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        set_pose(cx, POSE_STANDING);
    }
}

// =============================================================================================
// TryFindLand / TryFindLandNearLiquid
// =============================================================================================

/// `TryFindLand.create(range, speed)`: while in water with no attack or walk target, finds a
/// standable block within `range` (manhattan) and walks to it; a private 60-tick cooldown
/// between searches.
#[derive(Debug, Clone, PartialEq)]
pub struct TryFindLand {
    /// `range`.
    pub range: i32,
    /// `speedModifier`.
    pub speed: f32,
    /// `nextOkStartTime`.
    pub next_ok_start_time: i64,
}

const TRY_FIND_LAND: &[Access] = &[
    Access::Absent(MemoryId::AttackTarget),
    Access::Absent(MemoryId::WalkTarget),
    Access::Registered(MemoryId::LookTarget),
];

impl TryFindLand {
    /// The node.
    pub const fn node(range: i32, speed: f32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::TryFindLand(Self {
            range,
            speed,
            next_ok_start_time: 0,
        }))
    }

    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::AttackTarget,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ];

    /// `trigger` (`BehaviorBuilder`): whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        if !memories.accessors(TRY_FIND_LAND) {
            return false;
        }
        if !cx.mob.base().physics.in_water {
            return false;
        }
        if time < self.next_ok_start_time {
            self.next_ok_start_time = time + 60;
            return true;
        }
        let body = cx.mob.base().block_pos();
        let world = &*cx.mob.world;
        let found = manhattan_box(body, self.range, self.range, self.range)
            .into_iter()
            .filter(|pos| pos.x != body.x || pos.z != body.z)
            .filter(|&pos| crate::fluids::state::fluid_state(world.state(pos)).is_empty())
            .find(|&pos| {
                crate::blocks::support::collision_shape(world.state(pos)).is_empty()
                    && crate::blocks::support::is_face_sturdy_at(
                        world,
                        BlockPos::new(pos.x, pos.y - 1, pos.z),
                        plank_data::shapes::Face::Up,
                        plank_data::physics::SupportType::Full,
                    )
            });
        if let Some(pos) = found {
            set_walk_and_look(memories, PositionTracker::Block(pos), self.speed, 1);
        }
        self.next_ok_start_time = time + 60;
        true
    }
}

/// `TryFindLandNearLiquid.create(range, speed, fluidTag)`: while not in the tagged fluid with
/// no attack or walk target, finds a free block with a solid block below and an air
/// neighbour whose block below holds the tagged fluid, then walks to it; a private 40-tick
/// cooldown between searches.
#[derive(Debug, Clone, PartialEq)]
pub struct TryFindLandNearLiquid {
    /// `range`.
    pub range: i32,
    /// `speedModifier`.
    pub speed: f32,
    /// The fluid tag (registry path, `minecraft:` omitted).
    pub fluid_tag: &'static str,
    /// `nextOkStartTime`.
    pub next_ok_start_time: i64,
}

impl TryFindLandNearLiquid {
    /// The node of the frog's `frog_tries_to_find_land_near`.
    pub const fn node(range: i32, speed: f32, fluid_tag: &'static str) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::TryFindLandNearLiquid(Self {
            range,
            speed,
            fluid_tag,
            next_ok_start_time: 0,
        }))
    }

    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::AttackTarget,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ];

    /// `trigger` (`BehaviorBuilder`): whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) -> bool {
        if !memories.accessors(TRY_FIND_LAND) {
            return false;
        }
        let here = cx.mob.base().block_pos();
        if fluid_in_tag(cx.mob.world.state(here), self.fluid_tag) {
            return false;
        }
        if time < self.next_ok_start_time {
            self.next_ok_start_time = time + 40;
            return true;
        }
        let body = cx.mob.base().block_pos();
        let world = &*cx.mob.world;
        let found = manhattan_box(body, self.range, self.range, self.range)
            .into_iter()
            .filter(|pos| pos.x != body.x || pos.z != body.z)
            .find(|&pos| {
                if !crate::blocks::support::collision_shape(world.state(pos)).is_empty() {
                    return false;
                }
                let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
                if crate::blocks::support::collision_shape(world.state(below)).is_empty() {
                    return false;
                }
                [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|&(dx, dz)| {
                    let side = BlockPos::new(pos.x + dx, pos.y, pos.z + dz);
                    let side_below = BlockPos::new(side.x, side.y - 1, side.z);
                    plank_data::blocks::is_air(world.state(side))
                        && fluid_in_tag(world.state(side_below), self.fluid_tag)
                })
            });
        if let Some(pos) = found {
            set_walk_and_look(memories, PositionTracker::Block(pos), self.speed, 0);
        }
        self.next_ok_start_time = time + 40;
        true
    }
}

/// `FluidState.is(TagKey<Fluid>)` of a block state.
fn fluid_in_tag(state: u16, tag: &str) -> bool {
    let fluid = crate::fluids::state::fluid_state(state).fluid;
    plank_data::tags::registry_tag("minecraft:fluid", tag).is_some_and(|tag| tag.contains(fluid))
}

// =============================================================================================
// TryLaySpawnOnFluidNearLand
// =============================================================================================

/// `TryLaySpawnOnFluidNearLand(spawnBlock)`: a pregnant frog on the ground out of water, with
/// a walk target, places the spawn block on the air above a `supports_frogspawn` fluid or block
/// next to it, plays `frog.lay_spawn` and forgets its pregnancy. It keeps running either way.
#[derive(Debug, Clone, PartialEq)]
pub struct TryLaySpawnOnFluidNearLand {
    /// The block placed (registry name).
    pub spawn_block: &'static str,
}

const LAY_SPAWN: &[Access] = &[
    Access::Absent(MemoryId::AttackTarget),
    Access::Present(MemoryId::WalkTarget),
    Access::Present(MemoryId::IsPregnant),
];

impl TryLaySpawnOnFluidNearLand {
    /// The node for `minecraft:frogspawn`.
    pub const fn node(spawn_block: &'static str) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::TryLaySpawnOnFluidNearLand(Self {
            spawn_block,
        }))
    }

    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::AttackTarget,
        MemoryId::WalkTarget,
        MemoryId::IsPregnant,
    ];

    /// `trigger` (`BehaviorBuilder`): whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(LAY_SPAWN) {
            return false;
        }
        let base = cx.mob.base();
        if base.physics.in_water || !base.on_ground {
            return false;
        }
        let below = BlockPos::new(
            base.block_pos().x,
            base.block_pos().y - 1,
            base.block_pos().z,
        );
        for (dx, dz) in [(0, -1), (0, 1), (-1, 0), (1, 0)] {
            let relative = BlockPos::new(below.x + dx, below.y, below.z + dz);
            let state = cx.mob.world.state(relative);
            let up_face_empty = crate::blocks::support::collision_shape(state)
                .iter()
                .all(|box_| box_[4] < 1.0);
            let supports = fluid_in_tag(state, "minecraft:supports_frogspawn")
                || crate::blocks::families::state::in_static_tag(
                    state,
                    "minecraft:supports_frogspawn",
                );
            if !up_face_empty || !supports {
                continue;
            }
            let spawn_pos = BlockPos::new(relative.x, relative.y + 1, relative.z);
            if !plank_data::blocks::is_air(cx.mob.world.state(spawn_pos)) {
                continue;
            }
            let Some(new_state) = plank_data::blocks::default_state(self.spawn_block) else {
                break;
            };
            cx.mob
                .set_block(spawn_pos, new_state, crate::world::flags::UpdateFlags::ALL);
            let context =
                GameEventContext::of_entity_and_state(EntityRef::Stored(cx.mob.id), new_state);
            cx.mob
                .world
                .post_game_event(GameEvent::BLOCK_PLACE, block_center(spawn_pos), &context);
            if let Some(sound) = crate::blocks::sign::sound_id("minecraft:entity.frog.lay_spawn") {
                cx.mob.sound(sound, 1.0, 1.0);
            }
            memories.erase(MemoryId::IsPregnant);
            return true;
        }
        true
    }
}

// =============================================================================================
// LongJumpMidJump
// =============================================================================================

/// `LongJumpMidJump`: while the `long_jump_mid_jump` memory is set, holds the frog in the air
/// (pose `LONG_JUMPING`); on landing plays the step sound, kills the horizontal motion,
/// erases the memory and draws the next cooldown from `L`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LongJumpMidJump {
    /// The cooldown bounds (`UniformInt`, inclusive).
    pub time_between_long_jumps: (i32, i32),
    /// The landing sound event (M11d GT: the goat uses its own step).
    pub step_sound: &'static str,
}

/// `LongJumpMidJump.TIME_OUT_DURATION`.
pub const MID_JUMP_TIMEOUT: i32 = 100;

impl LongJumpMidJump {
    /// The node for the frog's 100..=140 cooldown.
    pub const fn node(time_between_long_jumps: (i32, i32)) -> BehaviorNode {
        Self::node_with_sound(time_between_long_jumps, "minecraft:entity.frog.step")
    }

    /// The node of another mob's cooldown and landing sound (M11d GT: the goat).
    pub const fn node_with_sound(
        time_between_long_jumps: (i32, i32),
        step_sound: &'static str,
    ) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::LongJumpMidJump(Self {
                time_between_long_jumps,
                step_sound,
            }),
            MID_JUMP_TIMEOUT,
            MID_JUMP_TIMEOUT,
        )
    }

    /// The behavior's memory requirements: a look target registered, a mid jump set.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::LookTarget, MemoryStatus::Registered),
            (MemoryId::LongJumpMidJump, MemoryStatus::ValuePresent),
        ]
    }

    /// `checkExtraStartConditions`: always.
    pub fn check_extra_start_conditions(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
        true
    }

    /// `start`: no air drag and the long jumping pose.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        cx.mob.mob_mut().living.discard_friction = true;
        set_pose(cx, POSE_LONG_JUMPING);
    }

    /// `canStillUse`: still in the air.
    pub fn can_still_use(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        !cx.mob.base().on_ground
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `stop`: on the ground, the landing sound and a tenth of the horizontal motion; pose
    /// standing and the air drag back; the mid jump erased and the cooldown drawn from `L`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if cx.mob.base().on_ground {
            let motion = cx.mob.base().motion;
            cx.mob.base_mut().motion = Vec3::new(motion.x * 0.1, motion.y, motion.z * 0.1);
            if let Some(sound) = crate::blocks::sign::sound_id(self.step_sound) {
                cx.mob.sound(sound, 2.0, 1.0);
            }
        }
        cx.mob.mob_mut().living.discard_friction = false;
        set_pose(cx, POSE_STANDING);
        memories.erase(MemoryId::LongJumpMidJump);
        let (min, max) = self.time_between_long_jumps;
        let next = cx.mob.l().next_int_between_inclusive(min, max);
        memories.set(MemoryId::LongJumpCooldownTicks, MemoryValue::Int(next));
    }
}

// =============================================================================================
// LongJumpToPreferredBlock
// =============================================================================================

/// `LongJumpToPreferredBlock` (a `LongJumpToRandomPos`): with no cooldown and no mid jump,
/// picks a landing position around the frog (weighted by distance), computes a jump vector
/// that clears the way, and after 40 ticks launches it. With a chance it prefers positions
/// above the `frog_prefer_jump_to` block tag.
#[derive(Debug, Clone, PartialEq)]
pub struct LongJumpToPreferredBlock {
    /// The cooldown bounds (`UniformInt`, inclusive).
    pub time_between_long_jumps: (i32, i32),
    /// `maxLongJumpHeight`.
    pub max_long_jump_height: i32,
    /// `maxLongJumpWidth`.
    pub max_long_jump_width: i32,
    /// `maxJumpVelocityMultiplier`.
    pub max_jump_velocity_multiplier: f32,
    /// The jump sound event.
    pub jump_sound: &'static str,
    /// The preferred block tag.
    pub preferred_block_tag: &'static str,
    /// `preferredBlocksChance`.
    pub preferred_blocks_chance: f32,
    /// `jumpCandidates`.
    pub jump_candidates: Vec<(BlockPos, i32)>,
    /// `initialPosition`.
    pub initial_position: Option<Vec3>,
    /// `chosenJump`.
    pub chosen_jump: Option<Vec3>,
    /// `findJumpTries`.
    pub find_jump_tries: i32,
    /// `prepareJumpStart`.
    pub prepare_jump_start: i64,
    /// `notPrefferedJumpCandidates`.
    pub not_preferred_jump_candidates: Vec<BlockPos>,
    /// `currentlyWantingPreferredOnes`.
    pub currently_wanting_preferred_ones: bool,
}

/// `FIND_JUMP_TRIES`.
const FIND_JUMP_TRIES: i32 = 20;
/// `PREPARE_JUMP_DURATION`.
const PREPARE_JUMP_DURATION: i64 = 40;
/// `TIME_OUT_DURATION`.
const LONG_JUMP_TIMEOUT: i32 = 200;
/// `ALLOWED_ANGLES`.
const ALLOWED_ANGLES: [i32; 4] = [65, 70, 75, 80];

impl LongJumpToPreferredBlock {
    /// The frog's `LongJumpToPreferredBlock(UniformInt.of(100, 140), 2, 4, 3.5714288,
    /// FROG_LONG_JUMP, BlockTags.FROG_PREFER_JUMP_TO, 0.5, FrogAi::isAcceptableLandingSpot)`.
    pub const fn frog_node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::LongJumpToPreferredBlock(Self {
                time_between_long_jumps: (100, 140),
                max_long_jump_height: 2,
                max_long_jump_width: 4,
                max_jump_velocity_multiplier: 3.571_428_8,
                jump_sound: "minecraft:entity.frog.long_jump",
                preferred_block_tag: "minecraft:frog_prefer_jump_to",
                preferred_blocks_chance: 0.5,
                jump_candidates: Vec::new(),
                initial_position: None,
                chosen_jump: None,
                find_jump_tries: 0,
                prepare_jump_start: 0,
                not_preferred_jump_candidates: Vec::new(),
                currently_wanting_preferred_ones: false,
            }),
            LONG_JUMP_TIMEOUT,
            LONG_JUMP_TIMEOUT,
        )
    }

    /// The behavior's memory requirements: a look target registered, no cooldown, no mid
    /// jump.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::LookTarget, MemoryStatus::Registered),
            (MemoryId::LongJumpCooldownTicks, MemoryStatus::ValueAbsent),
            (MemoryId::LongJumpMidJump, MemoryStatus::ValueAbsent),
        ]
    }

    /// `checkExtraStartConditions`: on the ground, out of water and lava, not on honey. A
    /// failure halves the next cooldown into the memory.
    #[allow(
        clippy::manual_midpoint,
        reason = "vanilla's integer division of the sampled cooldown"
    )]
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        let base = cx.mob.base();
        let honey = plank_data::blocks::block_of_state(cx.mob.world.state(base.block_pos()))
            .is_some_and(|block| block.name == "minecraft:honey_block");
        let in_lava =
            crate::fluids::state::fluid_state(cx.mob.world.state(base.block_pos())).is_lava();
        let can_start = base.on_ground && !base.physics.in_water && !in_lava && !honey;
        if !can_start {
            let (min, max) = self.time_between_long_jumps;
            let next = (cx.mob.l().next_int_between_inclusive(min, max)) / 2;
            memories.set(MemoryId::LongJumpCooldownTicks, MemoryValue::Int(next));
        }
        can_start
    }

    /// `start`: 20 tries, the candidate list of the surrounding box, the preferred draw.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        self.chosen_jump = None;
        self.find_jump_tries = FIND_JUMP_TRIES;
        self.initial_position = Some(cx.mob.base().pos);
        self.not_preferred_jump_candidates.clear();
        self.currently_wanting_preferred_ones =
            cx.mob.e().next_float() < self.preferred_blocks_chance;
        let mob = cx.mob.base().block_pos();
        let (width, height) = (self.max_long_jump_width, self.max_long_jump_height);
        self.jump_candidates.clear();
        for x in (mob.x - width)..=(mob.x + width) {
            for y in (mob.y - height)..=(mob.y + height) {
                for z in (mob.z - width)..=(mob.z + width) {
                    let pos = BlockPos::new(x, y, z);
                    if pos == mob {
                        continue;
                    }
                    let (dx, dy, dz) = (
                        f64::from(x - mob.x),
                        f64::from(y - mob.y),
                        f64::from(z - mob.z),
                    );
                    #[allow(clippy::cast_possible_truncation, reason = "Mth.ceil to int")]
                    let weight = (dx * dx + dy * dy + dz * dz).ceil() as i32;
                    self.jump_candidates.push((pos, weight));
                }
            }
        }
    }

    /// `canStillUse`: the initial position (exact), tries left, not in water and a candidate
    /// or a chosen jump. When not, it halves the cooldown and erases the look target (unless a
    /// mid jump is already set).
    #[allow(
        clippy::manual_midpoint,
        reason = "vanilla's integer division of the sampled cooldown"
    )]
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        let valid = self.initial_position == Some(cx.mob.base().pos)
            && self.find_jump_tries > 0
            && !cx.mob.base().physics.in_water
            && (self.chosen_jump.is_some() || !self.jump_candidates.is_empty());
        if !valid && !memories.has(MemoryId::LongJumpMidJump) {
            let (min, max) = self.time_between_long_jumps;
            let next = (cx.mob.l().next_int_between_inclusive(min, max)) / 2;
            memories.set(MemoryId::LongJumpCooldownTicks, MemoryValue::Int(next));
            memories.erase(MemoryId::LookTarget);
        }
        valid
    }

    /// `stop`: nothing (vanilla does not override it).
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `tick`: the launch 40 ticks after the chosen jump, else one more candidate try.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        match self.chosen_jump {
            Some(chosen) if time - self.prepare_jump_start >= PREPARE_JUMP_DURATION => {
                self.launch_chosen(cx, memories, chosen);
            }
            // A chosen jump still in its prepare time: nothing happens this tick.
            Some(_) => {}
            None => {
                self.find_jump_tries -= 1;
                self.pick_candidate(cx, memories, time);
            }
        }
    }

    /// Sends the chosen jump: faces the body heading, replaces the motion with
    /// the shot scaled by the jump boost, then marks the mid jump and sounds.
    /// That write order stays as it is.
    fn launch_chosen(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, chosen: Vec3) {
        let heading = cx.mob.mob().mob.body.body_yaw;
        cx.mob.base_mut().yaw = heading;
        // The vector was solved for a flight without air drag.
        cx.mob.mob_mut().living.discard_friction = true;
        let shot_length = length(chosen);
        let boosted_length = shot_length + f64::from(jump_boost_power(cx));
        cx.mob.base_mut().motion = scale(chosen, boosted_length / shot_length);
        memories.set(MemoryId::LongJumpMidJump, MemoryValue::Bool(true));
        if let Some(sound) = crate::blocks::sign::sound_id(self.jump_sound) {
            cx.mob.sound(sound, 1.0, 1.0);
        }
    }

    /// `pickCandidate`: the first acceptable candidate with a reachable path and a jump
    /// vector.
    fn pick_candidate(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        while !self.jump_candidates.is_empty() {
            let Some(target) = self.get_jump_candidate(cx) else {
                continue;
            };
            let body = cx.mob.base().block_pos();
            if body.x == target.x && body.z == target.z {
                continue;
            }
            if !acceptable_landing_spot(cx, target) {
                continue;
            }
            let center = Vec3::new(
                f64::from(target.x) + 0.5,
                f64::from(target.y) + 0.5,
                f64::from(target.z) + 0.5,
            );
            let Some(jump_vector) = calculate_optimal_jump_vector(cx, center) else {
                continue;
            };
            memories.set(
                MemoryId::LookTarget,
                MemoryValue::Look(PositionTracker::Block(target)),
            );
            let path = cx.nav.create_path_to_pos(cx.mob, target, 8);
            if path.is_none_or(|path| !path.reached) {
                self.chosen_jump = Some(jump_vector);
                self.prepare_jump_start = time;
                return;
            }
        }
    }

    /// `getJumpCandidate`: a weighted draw from `L` (preferred blocks first when the start
    /// draw wanted them).
    fn get_jump_candidate(&mut self, cx: &mut AiCx<'_, '_>) -> Option<BlockPos> {
        if !self.currently_wanting_preferred_ones {
            return self.random_candidate(cx);
        }
        while !self.jump_candidates.is_empty() {
            let candidate = self.random_candidate(cx)?;
            if crate::blocks::families::state::in_tag(
                cx.mob
                    .world
                    .state(BlockPos::new(candidate.x, candidate.y - 1, candidate.z)),
                self.preferred_block_tag,
            ) {
                return Some(candidate);
            }
            self.not_preferred_jump_candidates.push(candidate);
        }
        if self.not_preferred_jump_candidates.is_empty() {
            None
        } else {
            Some(self.not_preferred_jump_candidates.remove(0))
        }
    }

    /// `WeightedRandom.getRandomItem(L, candidates, weight)`: one `nextInt(total)` draw, the
    /// first entry whose cumulative weight passes the roll, removed from the list.
    fn random_candidate(&mut self, cx: &mut AiCx<'_, '_>) -> Option<BlockPos> {
        let total: i32 = self.jump_candidates.iter().map(|(_, weight)| *weight).sum();
        if total == 0 {
            return None;
        }
        let mut roll = cx.mob.l().next_int_bounded(total);
        for index in 0..self.jump_candidates.len() {
            roll -= self.jump_candidates[index].1;
            if roll < 0 {
                return Some(self.jump_candidates.remove(index).0);
            }
        }
        None
    }
}

/// `LongJumpUtil.calculateOptimalJumpVector`: the first angle (65, 70, 75, 80) with a
/// possible jump. Vanilla shuffles the angles with an unseeded random; Plank keeps the list
/// order (known difference).
pub(crate) fn calculate_optimal_jump_vector(cx: &mut AiCx<'_, '_>, target: Vec3) -> Option<Vec3> {
    let max_jump_velocity = {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla's double to float cast"
        )]
        let strength = cx.mob.attribute("minecraft:jump_strength") as f32;
        strength * 3.571_428_8
    };
    ALLOWED_ANGLES.into_iter().find_map(|angle| {
        calculate_jump_vector_for_angle(cx, target, max_jump_velocity, angle, true)
    })
}

/// `LongJumpUtil.calculateJumpVectorForAngle`: the launch velocity of a projectile from the
/// frog to `target_pos` at `angle`, if it can hit it below `max_jump_velocity` and (when
/// `check_collision`) the way is clear.
fn calculate_jump_vector_for_angle(
    cx: &mut AiCx<'_, '_>,
    target_pos: Vec3,
    max_jump_velocity: f32,
    angle: i32,
    check_collision: bool,
) -> Option<Vec3> {
    let start = cx.mob.base().pos;
    let shot = measure_shot(start, target_pos);
    let gravity = if cx.mob.base().no_gravity {
        0.0
    } else {
        cx.mob.attribute("minecraft:gravity")
    };
    let arc = launch_arc(&shot, angle, gravity, max_jump_velocity)?;
    if check_collision && !arc_stays_clear(cx, start, &shot, &arc, gravity) {
        return None;
    }
    Some(scale(
        Vec3::new(
            arc.along * shot.heading_cosine,
            arc.up,
            arc.along * shot.heading_sine,
        ),
        0.95,
    ))
}

/// The shape of one shot: the ground reach and rise to a point half a unit short
/// of the goal (aiming short of the landing centre), and the ground heading.
struct ShotGeometry {
    /// The shortened ground reach, squared.
    reach_sqr: f64,
    /// The shortened ground reach.
    reach: f64,
    /// The height gain to the shortened goal.
    rise: f64,
    /// Sine of the ground heading.
    heading_sine: f64,
    /// Cosine of the ground heading.
    heading_cosine: f64,
}

/// Measures the shot from `start` to `goal`, aiming at a point half a unit short
/// of the goal along the ground plane.
fn measure_shot(start: Vec3, goal: Vec3) -> ShotGeometry {
    let groundward = Vec3::new(goal.x - start.x, 0.0, goal.z - start.z);
    let shortened_goal = sub(goal, scale(normalize(groundward), 0.5));
    let offset = sub(shortened_goal, start);
    let reach_sqr = length_sqr(Vec3::new(offset.x, 0.0, offset.z));
    let heading = offset.z.atan2(offset.x);
    ShotGeometry {
        reach_sqr,
        reach: reach_sqr.sqrt(),
        rise: offset.y,
        heading_sine: heading.sin(),
        heading_cosine: heading.cos(),
    }
}

/// One launch: the speed it needs, split into the ground and rising parts, with
/// the launch sines the arc walk later reuses.
struct LaunchArc {
    /// The needed speed, squared.
    speed_sqr: f64,
    /// The ground part of the needed speed.
    along: f64,
    /// The rising part of the needed speed.
    up: f64,
    /// Sine of the launch angle.
    sine: f64,
    /// Cosine of the launch angle.
    cosine: f64,
}

/// The speed a shot over `shot` at `angle_degrees` needs, split ground/rise, or
/// `None` when it is impossible or over `speed_cap`. The grouping of both
/// formulas is float behaviour: keep them exactly as written.
fn launch_arc(
    shot: &ShotGeometry,
    angle_degrees: i32,
    gravity: f64,
    speed_cap: f32,
) -> Option<LaunchArc> {
    #[allow(clippy::cast_precision_loss, reason = "an int degree")]
    let radians = (angle_degrees as f32) * std::f32::consts::PI / 180.0;
    let sine = f64::from(radians.sin());
    let cosine = f64::from(radians.cos());
    let double_sine = f64::from(2.0 * radians).sin();
    let speed_sqr =
        shot.reach_sqr * gravity / (shot.reach * double_sine - 2.0 * shot.rise * cosine.powi(2));
    if speed_sqr < 0.0 || speed_sqr.is_nan() {
        return None;
    }
    let speed = speed_sqr.sqrt();
    if speed > f64::from(speed_cap) {
        return None;
    }
    Some(LaunchArc {
        speed_sqr,
        along: speed * cosine,
        up: speed * sine,
        sine,
        cosine,
    })
}

/// Whether the arc of `arc` from `start` over `shot` stays clear. The radius
/// advances by accumulated steps (not recomputed per sample) and the height
/// formula keeps its grouping; the first blocked stretch ends the walk.
fn arc_stays_clear(
    cx: &mut AiCx<'_, '_>,
    start: Vec3,
    shot: &ShotGeometry,
    arc: &LaunchArc,
    gravity: f64,
) -> bool {
    if arc.along <= 0.0 {
        return true;
    }
    #[allow(clippy::cast_possible_truncation, reason = "Mth.ceil to int")]
    let sample_count = (shot.reach / arc.along).ceil() as i32 * 2;
    let radius_step = shot.reach / f64::from(sample_count);
    let mob = cx.mob.mob();
    let (width, height, _) = crate::entity::mob::scaled_dimensions(
        cx.mob.type_id(),
        &mob.species,
        mob.is_baby(),
        crate::entity::mob::scale_of(mob),
    );
    let mut advanced = 0.0;
    let mut previous: Option<Vec3> = None;
    for _ in 0..sample_count - 1 {
        advanced += radius_step;
        let height_gain = arc.sine / arc.cosine * advanced
            - advanced.powi(2) * gravity / (2.0 * arc.speed_sqr * arc.cosine.powi(2));
        let point = Vec3::new(
            start.x + advanced * shot.heading_cosine,
            start.y + height_gain,
            start.z + advanced * shot.heading_sine,
        );
        if let Some(previous) = previous
            && !is_clear_transition(cx, width, height, previous, point)
        {
            return false;
        }
        previous = Some(point);
    }
    true
}

/// `LongJumpUtil.isClearTransition`: no block collision along the segment, sampled every
/// `min(width, height)`.
fn is_clear_transition(
    cx: &mut AiCx<'_, '_>,
    width: f32,
    height: f32,
    from: Vec3,
    to: Vec3,
) -> bool {
    // The walk accumulates step by step (never recomputes from the origin) and
    // its last point is the target itself; the step width keeps its float width.
    let span = sub(to, from);
    let narrowest_side = width.min(height);
    if narrowest_side <= 0.0 {
        return true;
    }
    #[allow(clippy::cast_possible_truncation, reason = "Mth.ceil to int")]
    let step_count = (length(span) / f64::from(narrowest_side)).ceil() as i32;
    let stride = scale(normalize(span), f64::from(narrowest_side * 0.9));
    let mut cursor = from;
    (0..step_count).all(|step| {
        cursor = if step == step_count - 1 {
            to
        } else {
            add(cursor, stride)
        };
        let half_width = f64::from(width) / 2.0;
        let body_box = [
            cursor.x - half_width,
            cursor.y,
            cursor.z - half_width,
            cursor.x + half_width,
            cursor.y + f64::from(height),
            cursor.z + half_width,
        ];
        crate::entity::physics::collide::no_collision(
            cx.mob.world.as_dyn(),
            &body_box,
            &crate::entity::physics::shapes::CollisionContext::empty(),
        )
    })
}

/// `FrogAi.isAcceptableLandingSpot`: the free target with a prefer-jump block (or a normal
/// landing) around it.
pub(crate) fn acceptable_landing_spot(cx: &mut AiCx<'_, '_>, target: BlockPos) -> bool {
    let below = BlockPos::new(target.x, target.y - 1, target.z);
    let above = BlockPos::new(target.x, target.y + 1, target.z);
    let fluid_empty = |state| crate::fluids::state::fluid_state(state).is_empty();
    if !fluid_empty(cx.mob.world.state(target))
        || !fluid_empty(cx.mob.world.state(below))
        || !fluid_empty(cx.mob.world.state(above))
    {
        return false;
    }
    let target_state = cx.mob.world.state(target);
    let below_state = cx.mob.world.state(below);
    let prefer = |state| {
        crate::blocks::families::state::in_static_tag(state, "minecraft:frog_prefer_jump_to")
    };
    if prefer(target_state) || prefer(below_state) {
        return true;
    }
    let mob_pos = cx.mob.base().block_pos();
    let path_type =
        crate::entity::ai::random_pos::static_path_type(&mut *cx.mob.world, mob_pos, target);
    let path_type_below =
        crate::entity::ai::random_pos::static_path_type(&mut *cx.mob.world, mob_pos, below);
    if path_type != crate::entity::ai::path::types::PathType::Trapdoor
        && (!plank_data::blocks::is_air(target_state)
            || path_type_below != crate::entity::ai::path::types::PathType::Trapdoor)
    {
        default_acceptable_landing_spot(cx, target)
    } else {
        true
    }
}

/// `LongJumpToRandomPos.defaultAcceptableLandingSpot`: a solid-render block below and no
/// pathfinding malus at the target.
fn default_acceptable_landing_spot(cx: &mut AiCx<'_, '_>, target: BlockPos) -> bool {
    let below = BlockPos::new(target.x, target.y - 1, target.z);
    let solid = plank_data::light::properties(cx.mob.world.state(below))
        .is_some_and(|properties| properties.flags & plank_data::light::SOLID_RENDER != 0);
    if !solid {
        return false;
    }
    let mob_pos = cx.mob.base().block_pos();
    let path_type =
        crate::entity::ai::random_pos::static_path_type(&mut *cx.mob.world, mob_pos, target);
    cx.nav.malus(path_type) == 0.0
}

/// `Mob.getJumpBoostPower`: `0.1 * (amplifier + 1)` for an active jump boost.
fn jump_boost_power(cx: &AiCx<'_, '_>) -> f32 {
    let living = &cx.mob.mob().living;
    if living.effects.is_empty() {
        return 0.0;
    }
    plank_data::effects::mob_effect_id("minecraft:jump_boost")
        .and_then(|id| living.effects.amplifier(u32::from(id)))
        .map_or(0.0, |amplifier| {
            #[allow(clippy::cast_precision_loss, reason = "a small amplifier")]
            {
                0.1 * (amplifier as f32 + 1.0)
            }
        })
}

// =============================================================================================
// ShootTongue
// =============================================================================================

/// `ShootTongue.State`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TongueState {
    /// Moving to the target.
    #[default]
    MoveToTarget,
    /// The catch animation.
    CatchAnimation,
    /// The eat animation.
    EatAnimation,
    /// Done.
    Done,
}

/// `ShootTongue`: pulls the attack target in with the tongue, eats it, and gives up on targets
/// the navigation cannot reach (remembered for 100 ticks).
#[derive(Debug, Clone, PartialEq)]
pub struct ShootTongue {
    /// `eatAnimationTimer`.
    pub eat_animation_timer: i32,
    /// `calculatePathCounter`.
    pub calculate_path_counter: i32,
    /// The tongue sound event.
    pub tongue_sound: &'static str,
    /// The eat sound event.
    pub eat_sound: &'static str,
    /// The state.
    pub state: TongueState,
}

/// `ShootTongue.TIME_OUT_DURATION`.
pub const TONGUE_TIMEOUT: i32 = 100;
/// `CATCH_ANIMATION_DURATION`.
pub const CATCH_ANIMATION_DURATION: i32 = 6;
/// `TONGUE_ANIMATION_DURATION`.
pub const TONGUE_ANIMATION_DURATION: i32 = 10;
/// `EATING_DISTANCE`.
pub const EATING_DISTANCE: f64 = 1.75;
/// `EATING_MOVEMENT_FACTOR`.
pub const EATING_MOVEMENT_FACTOR: f64 = 0.75;
/// `UNREACHABLE_TONGUE_TARGETS_COOLDOWN_DURATION`.
pub const UNREACHABLE_TONGUE_TARGETS_COOLDOWN_DURATION: i64 = 100;
/// `MAX_UNREACHBLE_TONGUE_TARGETS_IN_MEMORY`.
pub const MAX_UNREACHABLE_TONGUE_TARGETS: usize = 5;

impl ShootTongue {
    /// The node for the frog's sounds.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::ShootTongue(Self {
                eat_animation_timer: 0,
                calculate_path_counter: 0,
                tongue_sound: "minecraft:entity.frog.tongue",
                eat_sound: "minecraft:entity.frog.eat",
                state: TongueState::Done,
            }),
            TONGUE_TIMEOUT,
            TONGUE_TIMEOUT,
        )
    }

    /// The behavior's memory requirements.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::WalkTarget, MemoryStatus::ValueAbsent),
            (MemoryId::LookTarget, MemoryStatus::Registered),
            (MemoryId::AttackTarget, MemoryStatus::ValuePresent),
            (MemoryId::IsPanicking, MemoryStatus::ValueAbsent),
        ]
    }

    /// `checkExtraStartConditions`: a reachable target, not croaking and eatable. A target
    /// the path cannot reach is erased and remembered.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return false;
        };
        let can_pathfind = can_pathfind_to_target(cx, target);
        if !can_pathfind {
            memories.erase(MemoryId::AttackTarget);
            add_unreachable_target(memories, target);
        }
        let eatable = cx
            .mob
            .living(target)
            .is_some_and(|facts| frog::can_eat(&*cx.mob, &facts));
        can_pathfind && pose(cx) != POSE_CROAKING && eatable
    }

    /// `canStillUse`: a target, not done and not panicking.
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        memories.has(MemoryId::AttackTarget)
            && self.state != TongueState::Done
            && !memories.has(MemoryId::IsPanicking)
    }

    /// `start`: looks at the target, sets the tongue target, walks to it.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return;
        };
        if let Some(facts) = cx.mob.living(target) {
            let eye = facts.eye_pos;
            cx.look
                .set_look_at(facts.pos.x, eye.y, facts.pos.z, 30.0, 30.0);
        }
        set_tongue_target(cx, Some(target));
        walk_to_target(cx, memories, target);
        self.calculate_path_counter = 10;
        self.state = TongueState::MoveToTarget;
    }

    /// `stop`: the attack target erased, the tongue target cleared, the pose standing.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        memories.erase(MemoryId::AttackTarget);
        set_tongue_target(cx, None);
        set_pose(cx, POSE_STANDING);
    }

    /// `tick`: the tongue states (see the module documentation).
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return;
        };
        // The tongue points at the prey before any state work, whatever follows.
        set_tongue_target(cx, Some(target));
        match self.state {
            TongueState::MoveToTarget => self.move_toward_prey(cx, memories, target),
            TongueState::CatchAnimation => self.run_catch_animation(cx, target),
            TongueState::EatAnimation => self.run_eat_animation(),
            TongueState::Done => {}
        }
    }

    /// Closing in: inside eating range the catch starts; otherwise the walk to
    /// the prey is refreshed when the path counter runs out and the counter
    /// itself counts down while it has not.
    fn move_toward_prey(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        target: EntityRef,
    ) {
        let Some(prey) = cx.mob.living(target) else {
            return;
        };
        let gap = length(sub(prey.pos, cx.mob.base().pos));
        if gap < EATING_DISTANCE {
            self.begin_catch(cx, target, prey.pos);
        } else if self.calculate_path_counter <= 0 {
            walk_to_target(cx, memories, target);
            self.calculate_path_counter = 10;
        } else {
            self.calculate_path_counter -= 1;
        }
    }

    /// The catch itself, in order: the tongue sound, the using-tongue pose, the
    /// pull written onto the prey, then the animation timer reset.
    fn begin_catch(&mut self, cx: &mut AiCx<'_, '_>, target: EntityRef, prey_pos: Vec3) {
        if let Some(sound) = crate::blocks::sign::sound_id(self.tongue_sound) {
            cx.mob.sound(sound, 2.0, 1.0);
        }
        set_pose(cx, POSE_USING_TONGUE);
        let pull_direction = normalize(sub(cx.mob.base().pos, prey_pos));
        let pull_motion = scale(pull_direction, EATING_MOVEMENT_FACTOR);
        if let EntityRef::Stored(id) = target
            && let Some(record) = cx.mob.world.context().entities.get_mut(id)
        {
            record.base.motion = pull_motion;
        }
        self.eat_animation_timer = 0;
        self.state = TongueState::CatchAnimation;
    }

    /// Counts one tick of the current animation; true once the count has reached
    /// `duration`. The increment/threshold split runs on every tick.
    fn animation_expired(&mut self, duration: i32) -> bool {
        if self.eat_animation_timer >= duration {
            true
        } else {
            self.eat_animation_timer += 1;
            false
        }
    }

    /// The catch animation: on expiry the prey is eaten.
    fn run_catch_animation(&mut self, cx: &mut AiCx<'_, '_>, target: EntityRef) {
        if self.animation_expired(CATCH_ANIMATION_DURATION) {
            self.state = TongueState::EatAnimation;
            eat_entity(cx, target, self.eat_sound);
        }
    }

    /// The eat animation: on expiry the behaviour is done.
    fn run_eat_animation(&mut self) {
        if self.animation_expired(TONGUE_ANIMATION_DURATION) {
            self.state = TongueState::Done;
        }
    }
}

/// `canPathfindToTarget`: a path to the target that gets within the eating distance.
fn can_pathfind_to_target(cx: &mut AiCx<'_, '_>, target: EntityRef) -> bool {
    cx.nav
        .create_path_to_entity(cx.mob, target, 0)
        .is_some_and(|path| f64::from(path.dist_to_target) < EATING_DISTANCE)
}

/// `addUnreachableTargetToMemory`: the target appended (the oldest dropped at 5), kept for
/// 100 ticks.
fn add_unreachable_target(memories: &mut Memories, target: EntityRef) {
    let remembered = memories.entities(MemoryId::UnreachableTongueTargets);
    // Membership comes first: an already remembered target changes nothing but
    // the expiry. A newcomer at the cap pushes the oldest entry out; the next
    // list is built from the old one, then written back with its expiry.
    let already_remembered = remembered.contains(&target);
    let drop_oldest = remembered.len() == MAX_UNREACHABLE_TONGUE_TARGETS && !already_remembered;
    let mut next_list: Vec<EntityRef> = remembered
        .iter()
        .copied()
        .skip(usize::from(drop_oldest))
        .collect();
    if !already_remembered {
        next_list.push(target);
    }
    memories.set_with_expiry(
        MemoryId::UnreachableTongueTargets,
        MemoryValue::Entities(next_list),
        UNREACHABLE_TONGUE_TARGETS_COOLDOWN_DURATION,
    );
}

/// The entity id of a reference (players have one too).
fn entity_id(entity: EntityRef) -> i32 {
    match entity {
        EntityRef::Stored(id) | EntityRef::Player(id) => id,
    }
}

/// `setTongueTarget(entity)` / `eraseTongueTarget()`.
fn set_tongue_target(cx: &mut AiCx<'_, '_>, target: Option<EntityRef>) {
    frog::set_tongue_target(cx.mob, target.map(entity_id));
}

/// `new WalkTarget(target.position(), 2.0, 0)`: a point tracker on the target.
fn walk_to_target(cx: &mut AiCx<'_, '_>, memories: &mut Memories, target: EntityRef) {
    let Some(facts) = cx.mob.living(target) else {
        return;
    };
    memories.set(
        MemoryId::WalkTarget,
        MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Point(facts.pos),
            speed: 2.0,
            close_enough: 0,
        }),
    );
}

/// `eatEntity`: the eat sound and the target hurt by the frog. An eaten magma cube's
/// froglight is a death-loot entry (conditioned on the frog's variant), so the ordinary
/// mob-loot path drops it, and `doMobLoot` off drops nothing.
fn eat_entity(cx: &mut AiCx<'_, '_>, target: EntityRef, eat_sound: &str) {
    if let Some(sound) = crate::blocks::sign::sound_id(eat_sound) {
        cx.mob.sound(sound, 2.0, 1.0);
    }
    let Some(facts) = cx.mob.living(target) else {
        return;
    };
    if !facts.alive {
        return;
    }
    crate::entity::mob::attack::do_hurt_target(cx.mob, target);
}

/// `Vec3` helpers (vanilla's own arithmetic on `plank_types::Vec3`).
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z)
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

fn scale(a: Vec3, factor: f64) -> Vec3 {
    Vec3::new(a.x * factor, a.y * factor, a.z * factor)
}

fn length_sqr(a: Vec3) -> f64 {
    a.x * a.x + a.y * a.y + a.z * a.z
}

fn length(a: Vec3) -> f64 {
    length_sqr(a).sqrt()
}

fn normalize(a: Vec3) -> Vec3 {
    let length = length(a);
    if length < 1.0e-4 {
        Vec3::ZERO
    } else {
        scale(a, 1.0 / length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::Harness;

    const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

    fn stone_at(h: &mut Harness, x: i32, y: i32, z: i32) {
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        h.world.put(BlockPos::new(x, y, z), stone);
    }

    /// The launch arithmetic keeps its operation grouping: the vector for a level
    /// four-block shot at 70 degrees is pinned bit for bit, the speed cap and the
    /// impossible-velocity case reject, and a wall on the arc rejects only when the
    /// collision check runs.
    #[test]
    fn frog_ai6_jump_vector_pins_the_launch_arithmetic() {
        let mut h = Harness::new("minecraft:frog", AT);
        let gravity = h.mob(|cx| cx.attribute("minecraft:gravity"));
        assert_eq!(gravity, 0.08, "the scenario gravity");
        let target = Vec3::new(12.5, 64.0, 8.5);
        let open = h.run(|cx| calculate_jump_vector_for_angle(cx, target, 100.0, 70, false));
        let open = open.expect("a level shot");
        assert_eq!(
            (open.x.to_bits(), open.y.to_bits(), open.z.to_bits()),
            (4_596_894_296_674_731_527, 4_603_482_164_017_080_697, 0),
            "launch vector {open:?}"
        );
        let capped = h.run(|cx| calculate_jump_vector_for_angle(cx, target, 0.1, 70, false));
        assert_eq!(capped, None, "over the speed cap");
        let overhead = h.run(|cx| {
            calculate_jump_vector_for_angle(cx, Vec3::new(8.5, 70.0, 8.5), 100.0, 70, false)
        });
        assert_eq!(
            overhead,
            Some(Vec3::ZERO),
            "straight up: zero level distance gives a zero launch"
        );
        let clear = h.run(|cx| calculate_jump_vector_for_angle(cx, target, 100.0, 70, true));
        assert_eq!(clear, Some(open), "an empty level does not change the shot");
        for y in 64..=67 {
            stone_at(&mut h, 10, y, 8);
        }
        let blocked = h.run(|cx| calculate_jump_vector_for_angle(cx, target, 100.0, 70, true));
        assert_eq!(blocked, None, "a wall on the arc");
        let unchecked = h.run(|cx| calculate_jump_vector_for_angle(cx, target, 100.0, 70, false));
        assert_eq!(unchecked, Some(open), "the same wall is ignored unchecked");
    }

    /// The sampled walk along a segment: intermediate points step by the smallest
    /// dimension, the last point checked is the target itself, and a non-positive
    /// dimension skips the walk.
    #[test]
    fn frog_ai6_clear_transition_checks_the_final_point() {
        let mut h = Harness::new("minecraft:frog", AT);
        let from = Vec3::new(8.5, 64.5, 8.5);
        let to = Vec3::new(12.5, 64.5, 8.5);
        let clear = h.run(|cx| is_clear_transition(cx, 0.5, 0.5, from, to));
        assert!(clear, "open air");
        stone_at(&mut h, 10, 64, 8);
        let blocked = h.run(|cx| is_clear_transition(cx, 0.5, 0.5, from, to));
        assert!(!blocked, "a stone on an intermediate sample");
        let mut h = Harness::new("minecraft:frog", AT);
        stone_at(&mut h, 13, 64, 8);
        let far_to = Vec3::new(13.0, 64.5, 8.5);
        let at_target = h.run(|cx| is_clear_transition(cx, 0.5, 0.5, from, far_to));
        assert!(
            !at_target,
            "only the final point (the target) touches the stone"
        );
        let skipped = h.run(|cx| is_clear_transition(cx, 0.0, 0.5, from, far_to));
        assert!(skipped, "a zero dimension skips the walk");
    }

    /// The unreachable list: membership is tested before eviction, the oldest entry
    /// drops only when a new target arrives at the cap, and every write refreshes
    /// the 100-tick expiry.
    #[test]
    fn frog_ai6_unreachable_targets_evict_only_for_newcomers() {
        let mut memories = Memories::default();
        memories.register(MemoryId::UnreachableTongueTargets);
        let stored = |id: i32| EntityRef::Stored(id);
        for id in 1..=5 {
            add_unreachable_target(&mut memories, stored(id));
        }
        assert_eq!(
            memories.entities(MemoryId::UnreachableTongueTargets),
            [stored(1), stored(2), stored(3), stored(4), stored(5)],
            "filled to the cap"
        );
        assert_eq!(
            memories.ttl(MemoryId::UnreachableTongueTargets),
            Some(UNREACHABLE_TONGUE_TARGETS_COOLDOWN_DURATION)
        );
        memories.set_with_expiry(
            MemoryId::UnreachableTongueTargets,
            MemoryValue::Entities(vec![stored(1), stored(2), stored(3), stored(4), stored(5)]),
            7,
        );
        add_unreachable_target(&mut memories, stored(3));
        assert_eq!(
            memories.entities(MemoryId::UnreachableTongueTargets),
            [stored(1), stored(2), stored(3), stored(4), stored(5)],
            "an existing target evicts nobody and duplicates nothing"
        );
        assert_eq!(
            memories.ttl(MemoryId::UnreachableTongueTargets),
            Some(UNREACHABLE_TONGUE_TARGETS_COOLDOWN_DURATION),
            "the expiry is refreshed"
        );
        add_unreachable_target(&mut memories, stored(9));
        assert_eq!(
            memories.entities(MemoryId::UnreachableTongueTargets),
            [stored(2), stored(3), stored(4), stored(5), stored(9)],
            "the oldest drops for the newcomer"
        );
    }

    /// The launch tick: before the prepare time passes nothing moves; at the prepare
    /// time the chosen vector becomes the motion (unboosted here, so the scale is
    /// one) and the mid-jump memory is set. Without a chosen jump the tick spends
    /// one find try.
    #[test]
    fn frog_ai6_long_jump_tick_waits_then_launches() {
        let mut h = Harness::new("minecraft:frog", AT);
        let mut memories = Memories::default();
        for memory in [MemoryId::LongJumpMidJump, MemoryId::LookTarget] {
            memories.register(memory);
        }
        let chosen = Vec3::new(0.3, 0.6, 0.0);
        let BehaviorNode::Leaf(leaf) = LongJumpToPreferredBlock::frog_node() else {
            panic!("a timed leaf");
        };
        let BehaviorKind::LongJumpToPreferredBlock(mut jumper) = leaf.behavior else {
            panic!("a long jump");
        };
        jumper.chosen_jump = Some(chosen);
        jumper.prepare_jump_start = 1000;
        jumper.find_jump_tries = 5;
        h.run(|cx| jumper.tick(cx, &mut memories, 1039));
        assert_eq!(h.mob(|cx| cx.base().motion), Vec3::ZERO, "not yet launched");
        assert!(!memories.has(MemoryId::LongJumpMidJump), "no mid jump yet");
        assert_eq!(jumper.find_jump_tries, 5, "no try spent while waiting");
        h.run(|cx| jumper.tick(cx, &mut memories, 1040));
        assert_eq!(
            h.mob(|cx| cx.base().motion),
            chosen,
            "launched one prepare duration after the pick"
        );
        assert!(memories.has(MemoryId::LongJumpMidJump), "mid jump set");
        jumper.chosen_jump = None;
        h.run(|cx| jumper.tick(cx, &mut memories, 1041));
        assert_eq!(jumper.find_jump_tries, 4, "one try spent looking");
    }

    /// The launched jump flies without air drag, so it lands on the target it was computed
    /// for; the drag is back once the jump ends.
    #[test]
    fn a_long_jump_reaches_the_target_it_was_computed_for() {
        use crate::entity::physics::fluid::FluidHeights;
        use crate::living::travel::{Drive, TravelInput, travel_stored};
        use crate::world::BlockWorld;

        let mut h = Harness::new("minecraft:frog", AT);
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for x in 0..=20 {
            for z in 4..=12 {
                h.world.put(BlockPos::new(x, 63, z), stone);
            }
        }
        let target = Vec3::new(AT.x + 4.0, AT.y, AT.z);
        let chosen = h
            .run(|cx| calculate_optimal_jump_vector(cx, target))
            .expect("a jump to four blocks away");
        let mut memories = Memories::default();
        for memory in [
            MemoryId::LongJumpMidJump,
            MemoryId::LongJumpCooldownTicks,
            MemoryId::LookTarget,
        ] {
            memories.register(memory);
        }
        let BehaviorNode::Leaf(leaf) = LongJumpToPreferredBlock::frog_node() else {
            panic!("a timed leaf");
        };
        let BehaviorKind::LongJumpToPreferredBlock(mut jumper) = leaf.behavior else {
            panic!("a long jump");
        };
        jumper.chosen_jump = Some(chosen);
        jumper.prepare_jump_start = 0;
        h.mob(|cx| cx.base_mut().on_ground = true);
        h.run(|cx| jumper.tick(cx, &mut memories, PREPARE_JUMP_DURATION));
        assert!(
            h.mob(|cx| cx.mob().living.discard_friction),
            "set by the launch"
        );
        let mut mid_jump = LongJumpMidJump::default();
        h.mob(|cx| cx.mob_mut().living.discard_friction = false);
        h.run(|cx| mid_jump.start(cx, &mut memories, 0));
        assert!(
            h.mob(|cx| cx.mob().living.discard_friction),
            "set by the mid jump's start"
        );
        let id = h.id;
        for tick in 0..100 {
            let entity = h.world.context_ref().entities.get(id).unwrap();
            let input = TravelInput::for_mob(entity, FluidHeights::default(), Drive::default());
            travel_stored(&mut h.world, id, &input).unwrap();
            if tick > 0 && h.mob(|cx| cx.base().on_ground) {
                break;
            }
        }
        let landed = h.mob(|cx| cx.base().pos);
        assert!(
            h.mob(|cx| cx.base().on_ground),
            "still in the air: {landed:?}"
        );
        assert!(
            (landed.x - target.x).abs() < 0.75,
            "landed at {landed:?}, aimed at {target:?}"
        );
        h.run(|cx| mid_jump.stop(cx, &mut memories, 0));
        assert!(!h.mob(|cx| cx.mob().living.discard_friction));
    }

    /// The tongue tick away from eating range: the path counter runs down, then a
    /// walk target is set and the counter resets; a target exactly at the eating
    /// distance is not yet eaten.
    #[test]
    fn frog_ai6_tongue_tick_counts_down_then_walks() {
        let mut h = Harness::new("minecraft:frog", AT);
        let prey = h
            .world
            .add_mob("minecraft:magma_cube", Vec3::new(10.25, 64.0, 8.5));
        let mut memories = Memories::default();
        for memory in [MemoryId::WalkTarget, MemoryId::AttackTarget] {
            memories.register(memory);
        }
        memories.set(
            MemoryId::AttackTarget,
            MemoryValue::Entity(EntityRef::Stored(prey)),
        );
        let mut tongue = ShootTongue {
            eat_animation_timer: 0,
            calculate_path_counter: 2,
            tongue_sound: "minecraft:entity.frog.tongue",
            eat_sound: "minecraft:entity.frog.eat",
            state: TongueState::MoveToTarget,
        };
        h.run(|cx| tongue.tick(cx, &mut memories, 0));
        assert_eq!(
            tongue.state,
            TongueState::MoveToTarget,
            "exactly 1.75 is not eaten"
        );
        assert_eq!(tongue.calculate_path_counter, 1, "counting down");
        assert!(!memories.has(MemoryId::WalkTarget), "no walk target yet");
        h.run(|cx| tongue.tick(cx, &mut memories, 0));
        assert_eq!(tongue.calculate_path_counter, 0);
        h.run(|cx| tongue.tick(cx, &mut memories, 0));
        assert_eq!(
            tongue.calculate_path_counter, 10,
            "reset after the walk order"
        );
        assert!(memories.has(MemoryId::WalkTarget), "walking to the prey");
    }
}
