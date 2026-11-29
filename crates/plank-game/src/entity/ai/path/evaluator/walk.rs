//! `WalkNodeEvaluator` (M11a design §3.5 PF, P6).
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
    reason = "SK stub: PF fills the bodies and drops this allow"
)]

use super::{EvalFlags, NodeEvaluator};
use crate::entity::ai::path::context::{PathMob, PathfindingContext};
use crate::entity::ai::path::node::{NodeArena, NodeId, Target};
use crate::entity::ai::path::types::PathType;
use crate::util::java_random::JavaRandom;
use plank_types::BlockPos;

/// `WalkNodeEvaluator`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WalkNodeEvaluator {
    /// The door, float and fence flags.
    pub flags: EvalFlags,
}

impl WalkNodeEvaluator {
    /// A walk evaluator (`amphibious`: the amphibious evaluator's walk part).
    pub fn new(amphibious: bool) -> Self {
        Self::default()
    }

    /// `getPathTypeStatic(context, x, y, z)` (P3.2).
    pub(crate) fn static_path_type(
        cx: &mut PathfindingContext<'_>,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        PathType::Blocked
    }

    /// `checkNeighbourBlocks(context, x, y, z, fallback)`.
    pub(crate) fn check_neighbour_blocks(
        cx: &mut PathfindingContext<'_>,
        x: i32,
        y: i32,
        z: i32,
        fallback: PathType,
    ) -> PathType {
        fallback
    }

    /// The type over the mob's box, each cell from `cell` (P3.3).
    pub(crate) fn box_type(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
        cell: &mut dyn FnMut(&mut PathfindingContext<'_>, i32, i32, i32) -> PathType,
    ) -> PathType {
        PathType::Blocked
    }

    /// `getFloorLevel(pos)`.
    pub(crate) fn floor_level(
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        pos: BlockPos,
        float_or_amph: bool,
    ) -> f64 {
        0.0
    }

    /// The walk evaluator's `getStart`.
    pub(crate) fn walk_start(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
    ) -> Option<NodeId> {
        None
    }

    /// The walk evaluator's `getNeighbors`.
    pub(crate) fn walk_neighbors(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        cur: NodeId,
        out: &mut [NodeId; 32],
    ) -> usize {
        0
    }
}

impl NodeEvaluator for WalkNodeEvaluator {
    fn prepare(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &mut PathMob,
        arena: &mut NodeArena,
    ) {
    }

    fn done(&mut self, mob: &mut PathMob) {}

    fn start(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        e: &mut JavaRandom,
    ) -> Option<NodeId> {
        None
    }

    fn target(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        arena: &mut NodeArena,
        x: f64,
        y: f64,
        z: f64,
    ) -> Target {
        Target::default()
    }

    fn neighbors(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        current: NodeId,
        out: &mut [NodeId; 32],
    ) -> usize {
        0
    }

    fn path_type(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        PathType::Blocked
    }

    fn path_type_of_mob(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        PathType::Blocked
    }

    fn flags(&self) -> EvalFlags {
        self.flags
    }

    fn flags_mut(&mut self) -> &mut EvalFlags {
        &mut self.flags
    }
}
