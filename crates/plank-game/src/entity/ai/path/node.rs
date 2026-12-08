//! Path nodes (M11a design §3.5 PF, P1): the lossy node hash, the arena keyed by it and
//! the target node.

use rustc_hash::FxHashMap;

use super::types::PathType;

/// `Node.createHash(x, y, z)`: the lossy key of the arena (P1).
pub fn node_hash(x: i32, y: i32, z: i32) -> i32 {
    (y & 0xff)
        | ((x & 0x7fff) << 8)
        | ((z & 0x7fff) << 24)
        | if x < 0 { i32::MIN } else { 0 }
        | if z < 0 { 0x8000 } else { 0 }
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

impl Node {
    /// A fresh node at a position: outside the heap, type `BLOCKED`, every cost 0.
    pub fn new(x: i32, y: i32, z: i32) -> Self {
        Self {
            x,
            y,
            z,
            heap_idx: -1,
            ..Self::default()
        }
    }

    /// `inOpenSet()`.
    pub fn in_open_set(&self) -> bool {
        self.heap_idx >= 0
    }

    /// `distanceTo(node)`: the euclidean distance in `f32`.
    pub fn distance_to(&self, other: &Self) -> f32 {
        distance(self.x, self.y, self.z, other.x, other.y, other.z)
    }

    /// `distanceManhattan(node)` in `f32`.
    pub fn distance_manhattan(&self, x: i32, y: i32, z: i32) -> f32 {
        manhattan(self.x, self.y, self.z, x, y, z)
    }
}

/// `Node.distanceTo`: each delta as `f32`, the sum of squares, `Mth.sqrt` (an `f64` square
/// root rounded back to `f32`).
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "vanilla's int to float conversions and float sqrt"
)]
pub fn distance(x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) -> f32 {
    let dx = x1.wrapping_sub(x0) as f32;
    let dy = y1.wrapping_sub(y0) as f32;
    let dz = z1.wrapping_sub(z0) as f32;
    (f64::from(dx * dx + dy * dy + dz * dz)).sqrt() as f32
}

/// `Node.distanceManhattan`: the absolute deltas as `f32`, summed in x, y, z order.
#[allow(
    clippy::cast_precision_loss,
    reason = "vanilla's int to float conversions"
)]
pub fn manhattan(x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) -> f32 {
    let dx = x1.wrapping_sub(x0).wrapping_abs() as f32;
    let dy = y1.wrapping_sub(y0).wrapping_abs() as f32;
    let dz = z1.wrapping_sub(z0).wrapping_abs() as f32;
    dx + dy + dz
}

/// The nodes of one search, keyed by [`node_hash`]: cleared, not freed, per search.
#[derive(Debug, Clone, Default)]
pub struct NodeArena {
    /// The nodes.
    pub nodes: Vec<Node>,
    /// The node of each hash.
    pub by_hash: FxHashMap<i32, NodeId>,
    /// The walk evaluator's floor level per position (`BlockPos.asLong`) for the search: the
    /// level does not change during a search, so each floor is read once. It lives here, with
    /// the nodes, rather than on every mob's evaluator.
    pub floors: FxHashMap<i64, f64>,
}

impl NodeArena {
    /// `getNode(x, y, z)`: the node at the position, created when new.
    pub fn get(&mut self, x: i32, y: i32, z: i32) -> NodeId {
        let next = NodeId::try_from(self.nodes.len()).unwrap_or(NodeId::MAX);
        let id = *self.by_hash.entry(node_hash(x, y, z)).or_insert(next);
        if id == next {
            self.nodes.push(Node::new(x, y, z));
        }
        id
    }

    /// The node `id`.
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    /// The node `id`, mutable.
    pub fn node_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[id as usize]
    }

    /// Forgets every node and floor level (the storage stays).
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.by_hash.clear();
        self.floors.clear();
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

impl Target {
    /// `getTargetNodeAt`'s target over arena node `node` (vanilla copies that node's
    /// position, so a hash collision moves the target to the first node's position).
    pub fn new(node: NodeId) -> Self {
        Self {
            node,
            best_heuristic: f32::MAX,
            best_node: None,
            reached: false,
        }
    }

    /// `updateBest(h, node)`: only a strictly smaller heuristic replaces the best node.
    pub fn update_best(&mut self, heuristic: f32, node: NodeId) {
        if heuristic < self.best_heuristic {
            self.best_heuristic = heuristic;
            self.best_node = Some(node);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_layout_and_sign_bits() {
        assert_eq!(node_hash(0, 0, 0), 0);
        assert_eq!(node_hash(1, 2, 3), 2 | (1 << 8) | (3 << 24));
        // Only z's low 8 bits survive; y wraps at 256.
        assert_eq!(node_hash(5, 70, 9), node_hash(5, 70 + 256, 9));
        assert_eq!(node_hash(5, 70, 9), node_hash(5, 70, 9 + 256));
        // The sign bits overlap x bit 7 and z bit 7... and x bit 23 (bit 31) is z's.
        assert_eq!(node_hash(-1, 0, 0), (0x7fff << 8) | i32::MIN);
        assert_eq!(node_hash(0, 0, -1), (0x7fff << 24) | 0x8000);
        // With z < 0, x and x + 128 collide (x bit 7 is the z sign bit).
        assert_eq!(node_hash(3, 64, -5), node_hash(3 + 128, 64, -5));
        assert_ne!(node_hash(3, 64, 5), node_hash(3 + 128, 64, 5));
    }

    #[test]
    fn colliding_positions_share_the_first_node() {
        let mut arena = NodeArena::default();
        let a = arena.get(3, 64, -5);
        let b = arena.get(131, 64, -5);
        assert_eq!(a, b);
        assert_eq!(
            (arena.node(b).x, arena.node(b).y, arena.node(b).z),
            (3, 64, -5)
        );
        let c = arena.get(4, 64, -5);
        assert_ne!(a, c);
        assert_eq!(arena.node(c).heap_idx, -1);
        assert_eq!(arena.node(c).ty, PathType::Blocked);
        arena.clear();
        assert_eq!(arena.get(131, 64, -5), 0);
        assert_eq!(arena.node(0).x, 131);
    }

    #[test]
    fn distances_are_f32() {
        let a = Node::new(0, 0, 0);
        let b = Node::new(1, 1, 0);
        assert_eq!(a.distance_to(&b).to_bits(), 2f32.sqrt().to_bits());
        assert_eq!(a.distance_manhattan(-2, 3, 1), 6.0);
    }
}
