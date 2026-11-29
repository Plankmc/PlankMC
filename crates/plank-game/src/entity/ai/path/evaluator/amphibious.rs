//! `AmphibiousNodeEvaluator` (M11a design §3.5 PE, P6).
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
    reason = "SK stub: PE fills the bodies and drops this allow"
)]

use super::{EvalFlags, NodeEvaluator};
use crate::entity::ai::path::context::{PathMob, PathfindingContext};
use crate::entity::ai::path::node::{NodeArena, NodeId, Target};
use crate::entity::ai::path::types::PathType;
use crate::util::java_random::JavaRandom;

/// `AmphibiousNodeEvaluator`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AmphibiousNodeEvaluator {
    /// The door, float and fence flags.
    pub flags: EvalFlags,
}

impl NodeEvaluator for AmphibiousNodeEvaluator {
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
