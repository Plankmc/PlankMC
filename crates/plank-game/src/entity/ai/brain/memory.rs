//! Brain memories (M11a design §3.4 BR, A6.7): the ids in registry order, the values, and
//! the fixed array with expiry.
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: BR fills the bodies and drops this allow"
)]

use plank_types::{BlockPos, Vec3};

use crate::entity::EntityRef;
use crate::living::damage::DamageSource;

/// A memory module type, in registry order (BR completes the list).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MemoryId {
    /// `nearest_living_entities`.
    NearestLivingEntities,
    /// `nearest_visible_living_entities`.
    NearestVisibleLivingEntities,
    /// `hurt_by`.
    HurtBy,
    /// `hurt_by_entity`.
    HurtByEntity,
    /// `tempting_player`.
    TemptingPlayer,
    /// `is_tempted`.
    IsTempted,
    /// `nearest_visible_adult`.
    NearestVisibleAdult,
    /// `danger_detected_recently`.
    DangerDetectedRecently,
    /// `is_panicking`.
    IsPanicking,
    /// `temptation_cooldown_ticks`.
    TemptationCooldownTicks,
    /// `gaze_cooldown_ticks`.
    GazeCooldownTicks,
    /// `walk_target`.
    WalkTarget,
    /// `look_target`.
    LookTarget,
    /// `cant_reach_walk_target_since`.
    CantReachWalkTargetSince,
    /// `breed_target`.
    BreedTarget,
}

impl MemoryId {
    /// The number of memory ids.
    pub const COUNT: usize = 15;
}

/// `NearestVisibleLivingEntities`: the visible entities, nearest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NearestVisible {
    /// The entities, nearest first.
    pub entities: Vec<EntityRef>,
}

/// `PositionTracker`: a block or an entity to look at or walk to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PositionTracker {
    /// `BlockPosTracker`.
    Block(BlockPos),
    /// `EntityTracker`, with `trackEyeHeight`.
    Entity(EntityRef, bool),
    /// A fixed point.
    Point(Vec3),
}

/// `WalkTarget`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WalkTarget {
    /// Where to walk.
    pub target: PositionTracker,
    /// The speed modifier.
    pub speed: f32,
    /// How close is close enough.
    pub close_enough: i32,
}

/// A memory's value.
#[derive(Debug, Clone, PartialEq)]
pub enum MemoryValue {
    /// A flag (`Unit` memories read as `true`).
    Bool(bool),
    /// An integer.
    Int(i32),
    /// A long.
    Long(i64),
    /// An entity.
    Entity(EntityRef),
    /// Entities.
    Entities(Vec<EntityRef>),
    /// The visible entities.
    Visible(NearestVisible),
    /// A walk target.
    WalkTarget(WalkTarget),
    /// A look target.
    Look(PositionTracker),
    /// A damage source.
    Damage(DamageSource),
}

/// `MemoryStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryStatus {
    /// `REGISTERED`.
    Registered,
    /// `VALUE_PRESENT`.
    ValuePresent,
    /// `VALUE_ABSENT`.
    ValueAbsent,
}

/// The memories of a brain: a fixed array indexed by [`MemoryId`] (design D15).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Memories {}

impl Memories {
    /// The value of `memory`, if present.
    pub fn get(&self, memory: MemoryId) -> Option<&MemoryValue> {
        None
    }

    /// Sets `memory` with no expiry.
    pub fn set(&mut self, memory: MemoryId, value: MemoryValue) {}

    /// Sets `memory`, expiring after `ttl` ticks.
    pub fn set_with_expiry(&mut self, memory: MemoryId, value: MemoryValue, ttl: i64) {}

    /// Erases `memory`.
    pub fn erase(&mut self, memory: MemoryId) {}

    /// The time to live of `memory`, `None` without expiry or value.
    pub fn ttl(&self, memory: MemoryId) -> Option<i64> {
        None
    }

    /// `checkMemory(memory, status)`.
    pub fn check(&self, memory: MemoryId, status: MemoryStatus) -> bool {
        false
    }

    /// Whether `memory` is registered.
    pub fn is_registered(&self, memory: MemoryId) -> bool {
        false
    }
}
