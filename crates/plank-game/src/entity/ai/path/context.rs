//! The pathfinding context (M11a design §3.5 PF): what the evaluators read about the mob and
//! the level.
#![allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent mob facts"
)]

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::cache::PathTypeCache;
use super::types::Malus;
use crate::world::BlockWorld;

/// What the fall rules read (`getMaxFallDistance`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FallFacts {
    /// Health.
    pub health: f32,
    /// Max health.
    pub max_health: f32,
    /// Whether the mob has a target.
    pub has_target: bool,
    /// The difficulty id.
    pub difficulty: i32,
}

/// The mob as the evaluators see it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathMob {
    /// Feet position.
    pub pos: Vec3,
    /// The box.
    pub aabb: Aabb,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
    /// `blockPosition`.
    pub block_pos: BlockPos,
    /// `onGround`.
    pub on_ground: bool,
    /// `isInWater`.
    pub in_water: bool,
    /// `isInLava`.
    pub in_lava: bool,
    /// In a fluid it floats in.
    pub in_floatable: bool,
    /// `maxUpStep`.
    pub step_height: f32,
    /// The maluses.
    pub malus: Malus,
    /// The fall facts.
    pub fall: FallFacts,
    /// The level's sea level.
    pub sea_level: i32,
}

/// `PathfindingContext`: the level, the path type cache and the mob's position.
pub struct PathfindingContext<'a> {
    /// The level.
    pub world: &'a dyn BlockWorld,
    /// The cache.
    pub cache: &'a mut PathTypeCache,
    /// The mob's block position.
    pub mob_pos: BlockPos,
}
