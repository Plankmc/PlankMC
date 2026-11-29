//! `Path` (M11a design §3.5 PF): the nodes copied out of the arena and the walk along them.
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

use plank_types::{BlockPos, Vec3};

use super::types::PathType;

/// A node of a [`Path`], copied out of the arena.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PathNode {
    /// Block x.
    pub x: i32,
    /// Block y.
    pub y: i32,
    /// Block z.
    pub z: i32,
    /// `type`.
    pub ty: PathType,
    /// `costMalus`.
    pub cost_malus: f32,
    /// `walkedDistance`.
    pub walked_distance: f32,
    /// `g`.
    pub g: f32,
    /// `h`.
    pub h: f32,
    /// `f`.
    pub f: f32,
}

/// `Path`.
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    /// The nodes.
    pub nodes: Vec<PathNode>,
    /// `nextNodeIndex`.
    pub next: usize,
    /// `target`.
    pub target: BlockPos,
    /// `reached`.
    pub reached: bool,
    /// `distToTarget`.
    pub dist_to_target: f32,
}

impl Path {
    /// `advance()`.
    pub fn advance(&mut self) {}

    /// `isDone()`.
    pub fn is_done(&self) -> bool {
        self.next >= self.nodes.len()
    }

    /// `getEntityPosAtNode(entity, i)` for an entity `width` wide.
    pub fn entity_pos_at(&self, i: usize, width: f32) -> Vec3 {
        Vec3::default()
    }

    /// `sameAs(other)`.
    pub fn same_as(&self, other: &Self) -> bool {
        false
    }

    /// `truncateNodes(i)`.
    pub fn truncate(&mut self, i: usize) {}

    /// `replaceNode(i, node)`.
    pub fn replace(&mut self, i: usize, node: PathNode) {}
}
