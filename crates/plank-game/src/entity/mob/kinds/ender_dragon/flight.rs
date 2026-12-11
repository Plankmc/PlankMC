//! The ender dragon's flight: its history of past positions, the 24-node graph
//! around the exit portal, and the small A* the phases fly along (`EnderDragon.findClosestNode`,
//! `EnderDragon.findPath`, `DragonFlightHistory`).
//!
//! The node graph is built once, lazily, from the podium-relative island: three rings of
//! 12, 8 and 4 nodes at radii 60, 40 and 20, every Y at least 73 and above the column's
//! motion-blocking height. The adjacency is the fixed vanilla bit mask.
//!
//! Draws: none.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::suboptimal_flops,
    reason = "vanilla's float layout math rounds every operation"
)]

use crate::entity::multipart::{FlightHistory, FlightSample};
use crate::world::BlockWorld;

/// `DragonFlightHistory.LENGTH`.
pub const HISTORY_LENGTH: usize = 64;
/// The number of nodes of the island graph.
pub const NODE_COUNT: usize = 24;
/// The lowest Y a node takes (`Math.max(73, height)`).
const NODE_MIN_Y: i32 = 73;
/// The fixed adjacency of the 24 nodes (`EnderDragon.nodeAdjacency`), a bit mask per node.
pub const NODE_ADJACENCY: [u32; NODE_COUNT] = [
    6_146, 8_197, 8_202, 16_404, 32_808, 32_848, 65_696, 131_392, 131_712, 263_424, 526_848,
    525_313, 1_581_057, 3_166_214, 2_138_120, 6_373_424, 4_358_208, 12_910_976, 9_044_480,
    9_706_496, 15_216_640, 13_688_832, 11_763_712, 8_257_536,
];

/// One sample of the dragon's past flight (`DragonFlightHistory.Sample`): the Y it had and
/// the yaw it faced.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HistorySample {
    /// The Y position.
    pub y: f64,
    /// The yaw, in degrees.
    pub yaw: f32,
}

/// `DragonFlightHistory`: a ring of the dragon's last 64 Y positions and yaws, read by age
/// (0 = this tick) when the parts are placed.
#[derive(Debug, Clone, PartialEq)]
pub struct DragonFlightHistory {
    samples: [HistorySample; HISTORY_LENGTH],
    head: i32,
}

impl Default for DragonFlightHistory {
    fn default() -> Self {
        Self {
            samples: [HistorySample::default(); HISTORY_LENGTH],
            head: -1,
        }
    }
}

impl DragonFlightHistory {
    /// `record(y, yRot)`: the first record fills the whole ring.
    pub fn record(&mut self, y: f64, yaw: f32) {
        let sample = HistorySample { y, yaw };
        if self.head < 0 {
            self.samples = [sample; HISTORY_LENGTH];
        }
        let length = i32::try_from(HISTORY_LENGTH).unwrap_or(i32::MAX);
        self.head = (self.head + 1) % length;
        self.samples[usize::try_from(self.head).unwrap_or(0)] = sample;
    }

    /// `get(delay)`: the sample `delay` ticks ago.
    pub fn get(&self, delay: usize) -> HistorySample {
        // Java's `head - delay & 63` on two's-complement ints.
        let length = i32::try_from(HISTORY_LENGTH).unwrap_or(i32::MAX);
        let idx = self
            .head
            .wrapping_sub(i32::try_from(delay).unwrap_or(i32::MAX))
            & (length - 1);
        self.samples[usize::try_from(idx).unwrap_or(0)]
    }
}

/// The history as the multipart layout reads it, with the sitting head drop.
pub struct PartsHistory<'a> {
    /// The history.
    pub history: &'a DragonFlightHistory,
    /// Whether the current phase is sitting (`getHeadYOffset` answers -1).
    pub sitting: bool,
}

impl FlightHistory for PartsHistory<'_> {
    fn sample(&self, age: usize) -> FlightSample {
        let sample = self.history.get(age);
        FlightSample {
            y: sample.y,
            yaw: sample.yaw,
        }
    }

    fn sitting(&self) -> bool {
        self.sitting
    }
}

/// One node of the island graph (`net.minecraft.world.level.pathfinder.Node`), with the
/// pathfinder's bookkeeping.
#[derive(Debug, Clone, PartialEq)]
pub struct DragonNode {
    /// Block coordinates.
    pub x: i32,
    /// Block Y.
    pub y: i32,
    /// Block Z.
    pub z: i32,
    /// `heapIdx` (`-1` outside the open set).
    pub heap_idx: i32,
    /// `g`.
    pub g: f32,
    /// `h`.
    pub h: f32,
    /// `f`.
    pub f: f32,
    /// `cameFrom`, as an index of the node array.
    pub came_from: Option<usize>,
    /// `closed`.
    pub closed: bool,
}

impl DragonNode {
    /// A node at `(x, y, z)`.
    pub fn new(x: i32, y: i32, z: i32) -> Self {
        Self {
            x,
            y,
            z,
            heap_idx: -1,
            g: 0.0,
            h: 0.0,
            f: 0.0,
            came_from: None,
            closed: false,
        }
    }

    /// `distanceTo(Node)`: `Mth.sqrt` of the squared distance in `f32`.
    pub fn distance_to(&self, to: &Self) -> f32 {
        mth_sqrt(self.distance_to_sqr(to))
    }

    /// `distanceToSqr(Node)`.
    pub fn distance_to_sqr(&self, to: &Self) -> f32 {
        #[allow(clippy::cast_precision_loss, reason = "small block coordinates")]
        let (xd, yd, zd) = (
            (to.x - self.x) as f32,
            (to.y - self.y) as f32,
            (to.z - self.z) as f32,
        );
        xd * xd + yd * yd + zd * zd
    }
}

/// `Mth.sqrt(float)`: the `f32` value of the `f64` square root (Java widens and rounds).
pub fn mth_sqrt(x: f32) -> f32 {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
    let root = f64::from(x).sqrt() as f32;
    root
}

/// The 24 nodes and the pathfinder's reusable state (`EnderDragon.nodes` and `openSet`).
#[derive(Debug, Clone, PartialEq)]
pub struct DragonNodes {
    /// The nodes, built from the world's heightmap.
    pub nodes: [DragonNode; NODE_COUNT],
    /// Whether the nodes were built.
    pub built: bool,
}

impl Default for DragonNodes {
    fn default() -> Self {
        Self {
            nodes: std::array::from_fn(|i| {
                DragonNode::new(i32::try_from(i).unwrap_or(i32::MAX), NODE_MIN_Y, 0)
            }),
            built: false,
        }
    }
}

impl DragonNodes {
    /// Builds the nodes from the island's shape (`findClosestNode`'s first call): the three
    /// rings, each Y from the column's motion-blocking height plus the ring's offset.
    #[allow(
        clippy::suboptimal_flops,
        reason = "vanilla rounds each float operation separately, no fused multiply-add"
    )]
    pub fn build(&mut self, world: &dyn BlockWorld) {
        if self.built {
            return;
        }
        for (i, node) in self.nodes.iter_mut().enumerate() {
            let (radius, y_adjustment, divisions) = if i < 12 {
                (60.0_f32, 5, 12)
            } else if i < 20 {
                (40.0_f32, 15, 8)
            } else {
                (20.0_f32, 5, 4)
            };
            let multiplier = if i < 12 {
                i
            } else if i < 20 {
                i - 12
            } else {
                i - 20
            };
            let angle = 2.0_f32
                * (-std::f32::consts::PI
                    + (std::f32::consts::PI / divisions as f32) * multiplier as f32);
            let x =
                mth_floor(radius * crate::interaction::place_context::mth_cos(f64::from(angle)));
            let z =
                mth_floor(radius * crate::interaction::place_context::mth_sin(f64::from(angle)));
            let height = crate::world::weather::motion_blocking_height(world, x, z);
            *node = DragonNode::new(x, NODE_MIN_Y.max(height + y_adjustment), z);
        }
        self.built = true;
    }

    /// `findClosestNode(x, y, z)`: the node nearest the point from index `minimum` up (the
    /// fight's crystals decide it: 12 without a fight or with every crystal gone), the first
    /// on a tie.
    pub fn find_closest(&self, x: f64, y: f64, z: f64, minimum: usize) -> usize {
        let current = DragonNode::new(
            mth_floor_double(x),
            mth_floor_double(y),
            mth_floor_double(z),
        );
        let mut closest = 10000.0_f32;
        let mut closest_index = 0;
        for (i, node) in self.nodes.iter().enumerate().skip(minimum) {
            let dist = node.distance_to_sqr(&current);
            if dist < closest {
                closest = dist;
                closest_index = i;
            }
        }
        closest_index
    }

    /// `findPath(startIndex, endIndex, finalNode)`: the vanilla A* over the adjacency, with
    /// the open set's tie rules. `None` when no node is reachable.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "vanilla's float costs"
    )]
    pub fn find_path(
        &mut self,
        start: usize,
        end: usize,
        final_node: Option<DragonNode>,
        minimum: usize,
    ) -> Option<DragonPath> {
        for node in &mut self.nodes {
            node.closed = false;
            node.f = 0.0;
            node.g = 0.0;
            node.h = 0.0;
            node.came_from = None;
            node.heap_idx = -1;
        }
        let mut heap = NodeHeap::default();
        let mut final_node = final_node;
        self.nodes[start].g = 0.0;
        self.nodes[start].h = self.nodes[start].distance_to(&self.nodes[end]);
        self.nodes[start].f = self.nodes[start].h;
        heap.insert(&mut self.nodes, start);
        let mut closest = start;
        while !heap.is_empty() {
            let open = heap.pop(&mut self.nodes);
            if open == end {
                if let Some(final_node) = final_node.take() {
                    // The final node hangs after the graph node, as a path entry of its own;
                    // the path's target is the final node's position.
                    let mut path = self.reconstruct(start, open);
                    path.target = (final_node.x, final_node.y, final_node.z);
                    path.nodes.push(final_node);
                    return Some(path);
                }
                return Some(self.reconstruct(start, open));
            }
            if self.nodes[open].distance_to(&self.nodes[end])
                < self.nodes[closest].distance_to(&self.nodes[end])
            {
                closest = open;
            }
            self.nodes[open].closed = true;
            let adjacency = NODE_ADJACENCY[open];
            for i in minimum..NODE_COUNT {
                if adjacency & (1 << i) == 0 || self.nodes[i].closed {
                    continue;
                }
                let tentative = self.nodes[open].g + self.nodes[open].distance_to(&self.nodes[i]);
                if self.nodes[i].heap_idx < 0 || tentative < self.nodes[i].g {
                    self.nodes[i].came_from = Some(open);
                    self.nodes[i].g = tentative;
                    self.nodes[i].h = self.nodes[i].distance_to(&self.nodes[end]);
                    if self.nodes[i].heap_idx >= 0 {
                        let cost = self.nodes[i].g + self.nodes[i].h;
                        heap.change_cost(&mut self.nodes, i, cost);
                    } else {
                        self.nodes[i].f = self.nodes[i].g + self.nodes[i].h;
                        heap.insert(&mut self.nodes, i);
                    }
                }
            }
        }
        // No path to the end: the closest node reached (with the final node after it).
        if closest == start {
            return None;
        }
        Some(self.reconstruct_through_closest(start, closest, final_node))
    }

    /// `reconstructPath(from, to)`.
    fn reconstruct(&self, from: usize, to: usize) -> DragonPath {
        let mut nodes = Vec::new();
        let mut node = to;
        nodes.insert(0, self.nodes[node].clone());
        while let Some(previous) = self.nodes[node].came_from {
            node = previous;
            nodes.insert(0, self.nodes[node].clone());
        }
        let _ = from;
        let target = (self.nodes[to].x, self.nodes[to].y, self.nodes[to].z);
        DragonPath {
            nodes,
            next: 0,
            target,
        }
    }

    /// The path to the closest node when the end was unreachable, with the final node when
    /// one was asked for.
    fn reconstruct_through_closest(
        &self,
        from: usize,
        closest: usize,
        final_node: Option<DragonNode>,
    ) -> DragonPath {
        let mut path = self.reconstruct(from, closest);
        if let Some(final_node) = final_node {
            path.target = (final_node.x, final_node.y, final_node.z);
            path.nodes.push(final_node);
        }
        path
    }
}

/// `EnderDragon.Path` as the phases use it: the node list flown in order, the next index and
/// the target.
#[derive(Debug, Clone, PartialEq)]
pub struct DragonPath {
    /// The nodes of the path.
    pub nodes: Vec<DragonNode>,
    /// `nextNodeIndex`.
    pub next: usize,
    /// The target block position.
    pub target: (i32, i32, i32),
}

impl DragonPath {
    /// `advance()`.
    pub fn advance(&mut self) {
        self.next += 1;
    }

    /// `isDone()`.
    pub fn is_done(&self) -> bool {
        self.next >= self.nodes.len()
    }

    /// `getNextNodePos()`: the block position of the next node (panics like vanilla when the
    /// path is done: callers check [`DragonPath::is_done`] first).
    pub fn next_node_pos(&self) -> (i32, i32, i32) {
        let node = &self.nodes[self.next];
        (node.x, node.y, node.z)
    }
}

/// `Mth.floor(float)`.
pub fn mth_floor(value: f32) -> i32 {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
    let truncated = value as i32;
    if value < truncated as f32 {
        truncated - 1
    } else {
        truncated
    }
}

/// `Mth.floor(double)`.
pub fn mth_floor_double(value: f64) -> i32 {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
    let truncated = value as i32;
    if value < f64::from(truncated) {
        truncated - 1
    } else {
        truncated
    }
}

/// `BinaryHeap` of node indices: a min-heap on `f`, ties kept in insertion order as vanilla's
/// sift rules leave them.
#[derive(Debug, Default)]
struct NodeHeap {
    heap: Vec<usize>,
}

impl NodeHeap {
    fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }

    fn insert(&mut self, nodes: &mut [DragonNode], node: usize) {
        debug_assert!(nodes[node].heap_idx < 0);
        self.heap.push(node);
        nodes[node].heap_idx = i32::try_from(self.heap.len() - 1).unwrap_or(i32::MAX);
        self.up_heap(nodes, self.heap.len() - 1);
    }

    fn pop(&mut self, nodes: &mut [DragonNode]) -> usize {
        let popped = self.heap[0];
        let last = self.heap.pop().unwrap_or(0);
        if !self.heap.is_empty() {
            self.heap[0] = last;
            self.down_heap(nodes, 0);
        }
        nodes[popped].heap_idx = -1;
        popped
    }

    fn change_cost(&mut self, nodes: &mut [DragonNode], node: usize, cost: f32) {
        let old = nodes[node].f;
        nodes[node].f = cost;
        let idx = usize::try_from(nodes[node].heap_idx).unwrap_or(0);
        if cost < old {
            self.up_heap(nodes, idx);
        } else {
            self.down_heap(nodes, idx);
        }
    }

    fn up_heap(&mut self, nodes: &mut [DragonNode], mut idx: usize) {
        let node = self.heap[idx];
        let cost = nodes[node].f;
        while idx > 0 {
            let parent_idx = (idx - 1) >> 1;
            let parent = self.heap[parent_idx];
            if cost >= nodes[parent].f {
                break;
            }
            self.heap[idx] = parent;
            nodes[parent].heap_idx = i32::try_from(idx).unwrap_or(i32::MAX);
            idx = parent_idx;
        }
        self.heap[idx] = node;
        nodes[node].heap_idx = i32::try_from(idx).unwrap_or(i32::MAX);
    }

    fn down_heap(&mut self, nodes: &mut [DragonNode], mut idx: usize) {
        let node = self.heap[idx];
        let cost = nodes[node].f;
        loop {
            let left_idx = 1 + (idx << 1);
            let right_idx = left_idx + 1;
            if left_idx >= self.heap.len() {
                break;
            }
            let left = self.heap[left_idx];
            let left_cost = nodes[left].f;
            let (right, right_cost) = if right_idx >= self.heap.len() {
                (None, f32::INFINITY)
            } else {
                let right = self.heap[right_idx];
                (Some(right), nodes[right].f)
            };
            if left_cost < right_cost {
                if left_cost >= cost {
                    break;
                }
                self.heap[idx] = left;
                nodes[left].heap_idx = i32::try_from(idx).unwrap_or(i32::MAX);
                idx = left_idx;
            } else {
                if right_cost >= cost {
                    break;
                }
                let Some(right) = right else { break };
                self.heap[idx] = right;
                nodes[right].heap_idx = i32::try_from(idx).unwrap_or(i32::MAX);
                idx = right_idx;
            }
        }
        self.heap[idx] = node;
        nodes[node].heap_idx = i32::try_from(idx).unwrap_or(i32::MAX);
    }
}
