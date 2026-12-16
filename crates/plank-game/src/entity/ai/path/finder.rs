//! `PathFinder` (M11a design §3.5 PF, P2, P9.1): A* over an evaluator, with Paper's
//! caller-ordered target list.
//!
//! All costs are `f32` in vanilla's accumulation order: `g = (current.g + d) + costMalus`,
//! `h = bestH * 1.5` (the start's `h` is not fudged), `f = g + h`. A neighbour's
//! `walkedDistance` is written even when the node is not improved. The search stops after
//! `maxVisitedNodes * multiplier - 1` pops or when a node within `reach` (manhattan) of a
//! target is popped.

use plank_types::BlockPos;

use super::cache::PathTypeCache;
use super::context::{PathMob, PathfindingContext};
use super::evaluator::{Evaluator, NodeEvaluator};
use super::heap::BinaryHeap;
use super::node::{NodeArena, NodeId, Target};
use super::path::{Path, PathNode};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `FUDGING`.
const FUDGING: f32 = 1.5;

/// `PathFinder`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PathFinder {
    /// `maxVisitedNodes`: `floor(max(base FOLLOW_RANGE, requiredPathLength) * 16)` at
    /// construction.
    pub max_visited_nodes: i32,
}

/// What vanilla's debug capture records of a search (`Path.DebugData`): the open heap in
/// array order and the closed (popped, not reaching) nodes in pop order, each with its last
/// costs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PathDebug {
    /// The open set, in heap array order.
    pub open: Vec<PathNode>,
    /// The closed set, in pop order.
    pub closed: Vec<PathNode>,
}

impl PathFinder {
    /// A finder with node cap `max_visited_nodes`.
    pub const fn new(max_visited_nodes: i32) -> Self {
        Self { max_visited_nodes }
    }

    /// `findPath(...)`: takes the level's path type cache and the mob tick's node arena out
    /// for the search, then puts them back.
    #[allow(clippy::too_many_arguments, reason = "vanilla's parameter list")]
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
        let mut cache = std::mem::take(&mut world.context().path_cache);
        let mut arena = std::mem::take(&mut world.context().mob_tick.arena);
        let path = self.find_path_in(
            world.as_dyn(),
            &mut cache,
            &mut arena,
            eval,
            mob,
            targets,
            (max_path_length, reach, multiplier),
            e,
            None,
        );
        world.context().path_cache = cache;
        world.context().mob_tick.arena = arena;
        path
    }

    /// [`PathFinder::find_path`] over an explicit cache and arena; `debug` receives what
    /// vanilla's debug capture records. `limits` is the max path length, the reach range and
    /// the node cap multiplier.
    #[allow(clippy::too_many_arguments, reason = "vanilla's parameter list")]
    pub fn find_path_in(
        &mut self,
        world: &dyn BlockWorld,
        cache: &mut PathTypeCache,
        arena: &mut NodeArena,
        eval: &mut Evaluator,
        mob: &mut PathMob,
        targets: &[BlockPos],
        limits: (f32, i32, f32),
        e: &mut JavaRandom,
        debug: Option<&mut PathDebug>,
    ) -> Option<Path> {
        let mut cx = PathfindingContext {
            world,
            cache,
            mob_pos: mob.block_pos,
            cells: Default::default(),
        };
        eval.prepare(&mut cx, mob, arena);
        let start = eval.start(&mut cx, mob, arena, e)?;
        let mut goals: Vec<(Target, BlockPos)> = targets
            .iter()
            .map(|&pos| {
                let target = eval.target(
                    &mut cx,
                    arena,
                    f64::from(pos.x),
                    f64::from(pos.y),
                    f64::from(pos.z),
                );
                (target, pos)
            })
            .collect();
        let path = self.search(&mut cx, eval, mob, arena, start, &mut goals, limits, debug);
        eval.done(mob);
        path
    }

    #[allow(clippy::too_many_arguments, reason = "the search's state")]
    #[allow(clippy::trivially_copy_pass_by_ref, reason = "the search's state")]
    #[allow(
        clippy::too_many_lines,
        reason = "vanilla's search loop and result choice"
    )]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's float to int cast"
    )]
    #[allow(
        clippy::cast_precision_loss,
        reason = "vanilla's int to float conversions"
    )]
    fn search(
        &self,
        cx: &mut PathfindingContext<'_>,
        eval: &mut Evaluator,
        mob: &PathMob,
        arena: &mut NodeArena,
        start: NodeId,
        goals: &mut [(Target, BlockPos)],
        (max_path_length, reach, multiplier): (f32, i32, f32),
        debug: Option<&mut PathDebug>,
    ) -> Option<Path> {
        let mut heap = BinaryHeap::default();
        {
            let h = best_h(arena, start, goals);
            let node = arena.node_mut(start);
            node.g = 0.0;
            node.h = h;
            node.f = h;
        }
        heap.insert(arena, start);
        let mut closed: Vec<NodeId> = Vec::new();
        let mut reached: Vec<usize> = Vec::new();
        let adjusted = (self.max_visited_nodes as f32 * multiplier) as i32;
        let mut count = 0;
        let mut neighbours = [0; 32];
        while !heap.is_empty() {
            count += 1;
            if count >= adjusted {
                break;
            }
            let Some(current) = heap.pop(arena) else {
                break;
            };
            arena.node_mut(current).closed = true;
            for (i, (target, _)) in goals.iter_mut().enumerate() {
                let t = *arena.node(target.node);
                if arena.node(current).distance_manhattan(t.x, t.y, t.z) <= reach as f32 {
                    target.reached = true;
                    if !reached.contains(&i) {
                        reached.push(i);
                    }
                }
            }
            if !reached.is_empty() {
                break;
            }
            closed.push(current);
            let from = *arena.node(start);
            if arena.node(current).distance_to(&from) >= max_path_length {
                continue;
            }
            let n = eval.neighbors(cx, mob, arena, current, &mut neighbours);
            for &neighbour in &neighbours[..n] {
                let cur = *arena.node(current);
                let distance = cur.distance_to(arena.node(neighbour));
                let walked = cur.walked_distance + distance;
                arena.node_mut(neighbour).walked_distance = walked;
                let tentative = cur.g + distance + arena.node(neighbour).cost_malus;
                let node = *arena.node(neighbour);
                if walked < max_path_length && (!node.in_open_set() || tentative < node.g) {
                    let h = best_h(arena, neighbour, goals) * FUDGING;
                    let node = arena.node_mut(neighbour);
                    node.came_from = Some(current);
                    node.g = tentative;
                    node.h = h;
                    if node.in_open_set() {
                        let f = node.g + node.h;
                        heap.change_cost(arena, neighbour, f);
                    } else {
                        node.f = node.g + node.h;
                        heap.insert(arena, neighbour);
                    }
                }
            }
        }
        let path = if reached.is_empty() {
            // The lowest distance to its target, then the fewest nodes (the first wins ties).
            let mut best: Option<Path> = None;
            for (target, pos) in goals.iter() {
                let Some(end) = target.best_node else {
                    continue;
                };
                let path = reconstruct(arena, end, *pos, false);
                // `Comparator.comparingDouble(...).thenComparingInt(...)`: `Double.compare`
                // orders like `total_cmp`.
                let better = best.as_ref().is_none_or(|b| {
                    f64::from(path.dist_to_target)
                        .total_cmp(&f64::from(b.dist_to_target))
                        .then(path.nodes.len().cmp(&b.nodes.len()))
                        .is_lt()
                });
                if better {
                    best = Some(path);
                }
            }
            best
        } else {
            // The fewest nodes among the reached targets, in list order (the first wins ties).
            let mut best: Option<Path> = None;
            for &i in &reached {
                let (target, pos) = &goals[i];
                let Some(end) = target.best_node else {
                    continue;
                };
                let path = reconstruct(arena, end, *pos, true);
                if best
                    .as_ref()
                    .is_none_or(|b| path.nodes.len() < b.nodes.len())
                {
                    best = Some(path);
                }
            }
            best
        };
        if let Some(debug) = debug
            && path.is_some()
        {
            debug.open = heap
                .heap
                .iter()
                .map(|&id| PathNode::of(arena.node(id)))
                .collect();
            debug.closed = closed
                .iter()
                .map(|&id| PathNode::of(arena.node(id)))
                .collect();
        }
        path
    }
}

/// `getBestH(node, targets)`: the smallest euclidean distance to a target; every target
/// records the node when it is its strictly best so far.
fn best_h(arena: &NodeArena, node: NodeId, goals: &mut [(Target, BlockPos)]) -> f32 {
    let mut best = f32::MAX;
    let from = *arena.node(node);
    for (target, _) in goals.iter_mut() {
        let h = from.distance_to(arena.node(target.node));
        target.update_best(h, node);
        best = h.min(best);
    }
    best
}

/// `reconstructPath(closest, target, reached)`: back along `cameFrom` to the start.
fn reconstruct(arena: &NodeArena, end: NodeId, target: BlockPos, reached: bool) -> Path {
    let mut nodes = vec![PathNode::of(arena.node(end))];
    let mut node = end;
    while let Some(previous) = arena.node(node).came_from {
        nodes.push(PathNode::of(arena.node(previous)));
        node = previous;
    }
    nodes.reverse();
    Path::new(nodes, target, reached)
}
