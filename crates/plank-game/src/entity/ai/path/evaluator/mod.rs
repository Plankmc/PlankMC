//! Node evaluators (M11a design §3.5): the trait and the dispatch (SK), the walk evaluator
//! ([`walk`], PF) and the swim, fly and amphibious evaluators ([`swim`], [`fly`],
//! [`amphibious`], PE).

pub mod amphibious;
pub mod fly;
pub mod swim;
pub mod walk;

use super::context::{PathMob, PathfindingContext};
use super::node::{NodeArena, NodeId, Target};
use super::types::PathType;
use crate::util::java_random::JavaRandom;

/// The door, float and fence flags of an evaluator.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent evaluator flags"
)]
pub struct EvalFlags {
    /// `canPassDoors`.
    pub can_pass_doors: bool,
    /// `canOpenDoors`.
    pub can_open_doors: bool,
    /// `canFloat`.
    pub can_float: bool,
    /// `canWalkOverFences`.
    pub can_walk_over_fences: bool,
}

/// `NodeEvaluator`.
pub trait NodeEvaluator {
    /// `prepare(level, mob)`.
    fn prepare(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &mut PathMob,
        arena: &mut NodeArena,
    );

    /// `done()`.
    fn done(&mut self, mob: &mut PathMob);

    /// `getStart()`; the fly evaluator draws its candidates from `e` (design D5).
    fn start(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        e: &mut JavaRandom,
    ) -> Option<NodeId>;

    /// `getTarget(x, y, z)`.
    fn target(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        arena: &mut NodeArena,
        x: f64,
        y: f64,
        z: f64,
    ) -> Target;

    /// `getNeighbors(out, node)`: the number of neighbours written to `out`.
    fn neighbors(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        current: NodeId,
        out: &mut [NodeId; 32],
    ) -> usize;

    /// `getPathType(context, x, y, z)`.
    fn path_type(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType;

    /// `getPathTypeOfMob(context, x, y, z, mob)`: over the mob's box.
    fn path_type_of_mob(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType;

    /// The door, float and fence flags.
    fn flags(&self) -> EvalFlags;

    /// The door, float and fence flags, mutable.
    fn flags_mut(&mut self) -> &mut EvalFlags;
}

/// The evaluator of a navigation.
#[derive(Debug, Clone, PartialEq)]
pub enum Evaluator {
    /// `WalkNodeEvaluator`.
    Walk(walk::WalkNodeEvaluator),
    /// `SwimNodeEvaluator`.
    Swim(swim::SwimNodeEvaluator),
    /// `FlyNodeEvaluator`.
    Fly(fly::FlyNodeEvaluator),
    /// `AmphibiousNodeEvaluator`.
    Amphibious(amphibious::AmphibiousNodeEvaluator),
}

impl NodeEvaluator for Evaluator {
    fn prepare(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &mut PathMob,
        arena: &mut NodeArena,
    ) {
        match self {
            Self::Walk(eval) => eval.prepare(cx, mob, arena),
            Self::Swim(eval) => eval.prepare(cx, mob, arena),
            Self::Fly(eval) => eval.prepare(cx, mob, arena),
            Self::Amphibious(eval) => eval.prepare(cx, mob, arena),
        }
    }

    fn done(&mut self, mob: &mut PathMob) {
        match self {
            Self::Walk(eval) => eval.done(mob),
            Self::Swim(eval) => eval.done(mob),
            Self::Fly(eval) => eval.done(mob),
            Self::Amphibious(eval) => eval.done(mob),
        }
    }

    fn start(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        e: &mut JavaRandom,
    ) -> Option<NodeId> {
        match self {
            Self::Walk(eval) => eval.start(cx, mob, arena, e),
            Self::Swim(eval) => eval.start(cx, mob, arena, e),
            Self::Fly(eval) => eval.start(cx, mob, arena, e),
            Self::Amphibious(eval) => eval.start(cx, mob, arena, e),
        }
    }

    fn target(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        arena: &mut NodeArena,
        x: f64,
        y: f64,
        z: f64,
    ) -> Target {
        match self {
            Self::Walk(eval) => eval.target(cx, arena, x, y, z),
            Self::Swim(eval) => eval.target(cx, arena, x, y, z),
            Self::Fly(eval) => eval.target(cx, arena, x, y, z),
            Self::Amphibious(eval) => eval.target(cx, arena, x, y, z),
        }
    }

    fn neighbors(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        current: NodeId,
        out: &mut [NodeId; 32],
    ) -> usize {
        match self {
            Self::Walk(eval) => eval.neighbors(cx, mob, arena, current, out),
            Self::Swim(eval) => eval.neighbors(cx, mob, arena, current, out),
            Self::Fly(eval) => eval.neighbors(cx, mob, arena, current, out),
            Self::Amphibious(eval) => eval.neighbors(cx, mob, arena, current, out),
        }
    }

    fn path_type(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        match self {
            Self::Walk(eval) => eval.path_type(cx, mob, x, y, z),
            Self::Swim(eval) => eval.path_type(cx, mob, x, y, z),
            Self::Fly(eval) => eval.path_type(cx, mob, x, y, z),
            Self::Amphibious(eval) => eval.path_type(cx, mob, x, y, z),
        }
    }

    fn path_type_of_mob(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        match self {
            Self::Walk(eval) => eval.path_type_of_mob(cx, mob, x, y, z),
            Self::Swim(eval) => eval.path_type_of_mob(cx, mob, x, y, z),
            Self::Fly(eval) => eval.path_type_of_mob(cx, mob, x, y, z),
            Self::Amphibious(eval) => eval.path_type_of_mob(cx, mob, x, y, z),
        }
    }

    fn flags(&self) -> EvalFlags {
        match self {
            Self::Walk(eval) => eval.flags(),
            Self::Swim(eval) => eval.flags(),
            Self::Fly(eval) => eval.flags(),
            Self::Amphibious(eval) => eval.flags(),
        }
    }

    fn flags_mut(&mut self) -> &mut EvalFlags {
        match self {
            Self::Walk(eval) => eval.flags_mut(),
            Self::Swim(eval) => eval.flags_mut(),
            Self::Fly(eval) => eval.flags_mut(),
            Self::Amphibious(eval) => eval.flags_mut(),
        }
    }
}
