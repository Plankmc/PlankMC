//! `BinaryHeap` (M11a design §3.5 PF, P2): vanilla's open set, a strict sift with ties
//! going right on the down-heap.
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

use super::node::{NodeArena, NodeId};

/// `BinaryHeap` of node ids ordered by their `f`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BinaryHeap {
    /// The heap.
    pub heap: Vec<NodeId>,
}

impl BinaryHeap {
    /// `insert(node)`.
    pub fn insert(&mut self, arena: &mut NodeArena, node: NodeId) {}

    /// `pop()`.
    pub fn pop(&mut self, arena: &mut NodeArena) -> Option<NodeId> {
        None
    }

    /// `changeCost(node, f)`.
    pub fn change_cost(&mut self, arena: &mut NodeArena, node: NodeId, f: f32) {}

    /// `isEmpty()`.
    pub fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }

    /// `clear()`.
    pub fn clear(&mut self) {
        self.heap.clear();
    }
}
