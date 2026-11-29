//! Path nodes (M11a design §3.5 PF, P1): the lossy node hash, the arena keyed by it and
//! the target node.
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

use std::collections::HashMap;

use super::types::PathType;

/// `Node.createHash(x, y, z)`: the lossy key of the arena (P1).
pub fn node_hash(x: i32, y: i32, z: i32) -> i32 {
    0
}

/// A node's index in the [`NodeArena`].
pub type NodeId = u32;

/// `Node`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Node {
    /// Block x.
    pub x: i32,
    /// Block y.
    pub y: i32,
    /// Block z.
    pub z: i32,
    /// `heapIdx` (−1 outside the heap).
    pub heap_idx: i32,
    /// `g`.
    pub g: f32,
    /// `h`.
    pub h: f32,
    /// `f`.
    pub f: f32,
    /// `cameFrom`.
    pub came_from: Option<NodeId>,
    /// `closed`.
    pub closed: bool,
    /// `walkedDistance`.
    pub walked_distance: f32,
    /// `costMalus`.
    pub cost_malus: f32,
    /// `type`.
    pub ty: PathType,
}

/// The nodes of one search, keyed by [`node_hash`]: cleared, not freed, per search.
#[derive(Debug, Clone, Default)]
pub struct NodeArena {
    /// The nodes.
    pub nodes: Vec<Node>,
    /// The node of each hash.
    pub by_hash: HashMap<i32, NodeId>,
}

impl NodeArena {
    /// `getNode(x, y, z)`: the node at the position, created when new.
    pub fn get(&mut self, x: i32, y: i32, z: i32) -> NodeId {
        0
    }

    /// The node `id`.
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    /// The node `id`, mutable.
    pub fn node_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[id as usize]
    }

    /// Forgets every node (the storage stays).
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.by_hash.clear();
    }
}

/// `Target`: a target node with its best heuristic and whether it was reached.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Target {
    /// The node.
    pub node: NodeId,
    /// `bestHeuristic`.
    pub best_heuristic: f32,
    /// `bestNode`.
    pub best_node: Option<NodeId>,
    /// `reached`.
    pub reached: bool,
}
