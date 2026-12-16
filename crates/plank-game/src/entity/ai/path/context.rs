//! The pathfinding context (M11a design §3.5 PF): what the evaluators read about the mob and
//! the level.
#![allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent mob facts"
)]

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};
use rustc_hash::FxHashMap;

use super::cache::PathTypeCache;
use super::types::{Malus, PathType};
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
    /// A creeper (M11b CS): with a target it accepts `⌊health − 1 + 3⌋`.
    pub creeper: bool,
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
    /// `canStandOnFluid(lava)` (M11c1 NF: the strider).
    pub stands_on_lava: bool,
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
    /// The cell type per position of one search: a cell covered by the boxes of two nodes is
    /// typed once. Cleared by the evaluator's `prepare`, so it never spans two searches (the
    /// level cannot change inside one).
    pub cells: FxHashMap<i64, PathType>,
}

impl FallFacts {
    /// `Mob.getMaxFallDistance`: 3 without a target; with one, 3 plus the health the mob is
    /// willing to lose (above a third of its max health, less 4 per difficulty step below
    /// hard).
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's float to int casts"
    )]
    pub fn max_fall_distance(&self) -> i32 {
        if self.creeper {
            return crate::entity::mob::kinds::creeper::max_fall_distance(
                self.has_target,
                self.health,
            );
        }
        if !self.has_target {
            return 3;
        }
        let mut sacrifice = (self.health - self.max_health * 0.33) as i32;
        sacrifice -= (3 - self.difficulty) * 4;
        sacrifice.max(0) + 3
    }
}

impl PathMob {
    /// `getPathfindingMalus(t)`.
    pub fn malus(&self, t: super::types::PathType) -> f32 {
        self.malus.get(t)
    }
}

impl PathfindingContext<'_> {
    /// `getPathTypeFromState(x, y, z)` through the level's cache.
    pub fn raw(&mut self, x: i32, y: i32, z: i32) -> super::types::PathType {
        self.cache
            .get_or_compute(self.world, BlockPos::new(x, y, z))
    }

    /// The block state at `pos` (the region's read).
    pub fn state(&self, pos: BlockPos) -> u16 {
        self.world.state(pos)
    }

    /// The level's lowest block y.
    pub fn min_y(&self) -> i32 {
        self.world.min_y()
    }
}
