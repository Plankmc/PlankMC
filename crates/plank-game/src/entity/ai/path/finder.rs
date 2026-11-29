//! `PathFinder` (M11a design §3.5 PF, P9.1): A* over an evaluator, with Paper's
//! caller-ordered target list.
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

use plank_types::BlockPos;

use super::context::PathMob;
use super::evaluator::Evaluator;
use super::path::Path;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `PathFinder`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PathFinder {
    /// `maxVisitedNodes`: `floor(base FOLLOW_RANGE * 16)` at construction.
    pub max_visited_nodes: i32,
}

impl PathFinder {
    /// `findPath(...)`: takes the level's path type cache and the node arena out for the
    /// search, then puts them back.
    pub fn find_path(
        &mut self,
        world: &mut dyn BlockWorld,
        eval: &mut Evaluator,
        mob: &mut PathMob,
        targets: &[BlockPos],
        max_path_length: f32,
        reach: i32,
        multiplier: f32,
        e: &mut JavaRandom,
    ) -> Option<Path> {
        None
    }
}
