//! Path navigation (M11a design §5 NV, P7, P9): `PathNavigation` and its kinds, the
//! navigator seam's implementation, and the block-update hook of `world::set_block`.
//!
//! Modules (NV): [`ground`], [`water`], [`fly`], [`amphibious`], [`wall_climber`].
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
    reason = "SK stub: NV fills the bodies and drops this allow"
)]

pub mod amphibious;
pub mod fly;
pub mod ground;
pub mod wall_climber;
pub mod water;

use plank_types::{BlockPos, Vec3};

use super::Navigator;
use super::control::MoveControl;
use super::path::path::Path;
use super::path::types::PathType;
use crate::entity::EntityRef;
use crate::entity::mob::MobCtx;
use crate::world::BlockWorld;

/// The kind of a navigation and its own state.
#[derive(Debug, Clone, PartialEq)]
pub enum NavKind {
    /// `GroundPathNavigation`.
    Ground {
        /// `avoidSun`.
        avoid_sun: bool,
        /// `canPathToTargetsBelowSurface`.
        can_path_below_surface: bool,
    },
    /// `WaterBoundPathNavigation`.
    Water,
    /// `FlyingPathNavigation`.
    Fly,
    /// `AmphibiousPathNavigation`.
    Amphibious,
    /// `WallClimberNavigation`, with its pending target.
    WallClimber {
        /// The target position and speed it still walks to.
        pending: Option<(BlockPos, f64)>,
    },
}

impl Default for NavKind {
    fn default() -> Self {
        Self::Ground {
            avoid_sun: false,
            can_path_below_surface: false,
        }
    }
}

/// `PathNavigation`: the path, speed, timers, stuck state, finder and evaluator of a mob.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PathNavigation {
    /// The kind.
    pub kind: NavKind,
}

impl PathNavigation {
    /// The navigation of a fresh mob of type `type_id` whose base follow range is
    /// `base_follow_range`.
    pub fn for_type(type_id: i32, base_follow_range: f64) -> Self {
        Self::default()
    }

    /// `tick`.
    pub fn tick(&mut self, mob: &mut MobCtx<'_>, moves: &mut MoveControl) {}

    /// `shouldRecomputePath(pos)` for a mob at `mob_pos`.
    pub fn should_recompute_path(&self, mob_pos: Vec3, pos: BlockPos) -> bool {
        false
    }

    /// `recomputePath`.
    pub fn recompute_path(&mut self, mob: &mut MobCtx<'_>) {}
}

impl Navigator for PathNavigation {
    fn move_to_pos(&mut self, mob: &mut MobCtx<'_>, x: f64, y: f64, z: f64, speed: f64) -> bool {
        false
    }

    fn move_to_entity(&mut self, mob: &mut MobCtx<'_>, target: EntityRef, speed: f64) -> bool {
        false
    }

    fn create_path_to_pos(
        &mut self,
        mob: &mut MobCtx<'_>,
        pos: BlockPos,
        reach: i32,
    ) -> Option<Path> {
        None
    }

    fn create_path_to_entity(
        &mut self,
        mob: &mut MobCtx<'_>,
        target: EntityRef,
        reach: i32,
    ) -> Option<Path> {
        None
    }

    fn move_to_path(&mut self, mob: &mut MobCtx<'_>, path: Option<Path>, speed: f64) -> bool {
        false
    }

    fn is_done(&self) -> bool {
        true
    }

    fn stop(&mut self) {}

    fn path(&self) -> Option<&Path> {
        None
    }

    fn target_pos(&self) -> Option<BlockPos> {
        None
    }

    fn set_speed_modifier(&mut self, speed: f64) {}

    fn set_can_float(&mut self, value: bool) {}

    fn can_float(&self) -> bool {
        false
    }

    fn set_can_open_doors(&mut self, value: bool) {}

    fn set_avoid_sun(&mut self, value: bool) {}

    fn is_ground(&self) -> bool {
        matches!(self.kind, NavKind::Ground { .. })
    }

    fn is_stable_destination(&self, mob: &MobCtx<'_>, pos: BlockPos) -> bool {
        false
    }

    fn walkable_at(&mut self, mob: &MobCtx<'_>, x: i32, y: i32, z: i32) -> bool {
        false
    }

    fn malus(&self, path_type: PathType) -> f32 {
        0.0
    }
}

/// The block at `pos` changed from `old` to `state` with a client update
/// (`ServerLevel.sendBlockUpdated`'s navigation part): the path type cache forgets it (PF),
/// then the navigating mobs whose path it touches recompute (NV; the detached mob hears it
/// when its AI is back, design §3.1 rule 3).
pub fn on_block_updated(world: &mut dyn BlockWorld, pos: BlockPos, old: u16, state: u16) {
    super::path::cache::invalidate(world, pos);
}
