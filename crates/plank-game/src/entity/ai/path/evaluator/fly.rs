//! `FlyNodeEvaluator` (M11a design §3.5 PE, research P6): the evaluator of parrots, bees and
//! allays. It extends the walk evaluator: the mob box combination and the neighbour scan of
//! hazards are the walk evaluator's, with its own cell rule and per-search cache.
//!
//! Neighbours are the 26 surrounding cells in vanilla's fixed order (faces, then the vertical
//! edges, the horizontal diagonals and the corners), each edge or corner only when every side it
//! cuts through has a malus. A `WALKABLE` node gets one more malus every time it is re-evaluated.
//! The start candidates of a small mob are the only pathfinding draws from the entity random
//! (design D5).
#![allow(
    clippy::cast_possible_truncation,
    reason = "Mth.floor of coordinates and sizes, as vanilla"
)]

use std::collections::HashMap;

use plank_data::shapes::Aabb;
use plank_types::BlockPos;

use super::walk::WalkNodeEvaluator;
use super::{EvalFlags, NodeEvaluator};
use crate::blocks::families::state::name;
use crate::entity::ai::path::context::{PathMob, PathfindingContext};
use crate::entity::ai::path::node::{NodeArena, NodeId, Target};
use crate::entity::ai::path::types::{PathType, raw_path_type};
use crate::util::java_random::JavaRandom;

/// An offset and the indices of the earlier neighbours it cuts through.
type Neighbour = ((i32, i32, i32), &'static [usize]);

/// The 26 neighbours in vanilla's order, each with the earlier neighbours (indices into this
/// table) that must have a malus for it to be added.
const NEIGHBOURS: [Neighbour; 26] = [
    ((0, 0, 1), &[]),                       // 0 south
    ((-1, 0, 0), &[]),                      // 1 west
    ((1, 0, 0), &[]),                       // 2 east
    ((0, 0, -1), &[]),                      // 3 north
    ((0, 1, 0), &[]),                       // 4 up
    ((0, -1, 0), &[]),                      // 5 down
    ((0, 1, 1), &[0, 4]),                   // 6 south up
    ((-1, 1, 0), &[1, 4]),                  // 7 west up
    ((1, 1, 0), &[2, 4]),                   // 8 east up
    ((0, 1, -1), &[3, 4]),                  // 9 north up
    ((0, -1, 1), &[0, 5]),                  // 10 south down
    ((-1, -1, 0), &[1, 5]),                 // 11 west down
    ((1, -1, 0), &[2, 5]),                  // 12 east down
    ((0, -1, -1), &[3, 5]),                 // 13 north down
    ((1, 0, -1), &[3, 2]),                  // 14 north east
    ((1, 0, 1), &[0, 2]),                   // 15 south east
    ((-1, 0, -1), &[3, 1]),                 // 16 north west
    ((-1, 0, 1), &[0, 1]),                  // 17 south west
    ((1, 1, -1), &[14, 3, 2, 4, 9, 8]),     // 18 north east up
    ((1, 1, 1), &[15, 0, 2, 4, 6, 8]),      // 19 south east up
    ((-1, 1, -1), &[16, 3, 1, 4, 9, 7]),    // 20 north west up
    ((-1, 1, 1), &[17, 0, 1, 4, 6, 7]),     // 21 south west up
    ((1, -1, -1), &[14, 3, 2, 5, 13, 12]),  // 22 north east down
    ((1, -1, 1), &[15, 0, 2, 5, 10, 12]),   // 23 south east down
    ((-1, -1, -1), &[16, 3, 1, 5, 13, 11]), // 24 north west down
    ((-1, -1, 1), &[17, 0, 1, 5, 10, 11]),  // 25 south west down
];

/// The start candidates of a small mob: at most this many random cells.
const MAX_START_CANDIDATES: usize = 10;

/// `FlyNodeEvaluator`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlyNodeEvaluator {
    /// The door, float and fence flags.
    pub flags: EvalFlags,
    /// The walk evaluator this one extends (mob size, box combination, hazard scan).
    walk: WalkNodeEvaluator,
    /// `pathTypeByPosCache`: the mob-sized type per packed position, for one search.
    cache: HashMap<i64, PathType>,
}

impl FlyNodeEvaluator {
    /// A fly evaluator.
    pub fn new() -> Self {
        Self {
            walk: WalkNodeEvaluator::new(false),
            ..Self::default()
        }
    }

    /// `getCachedPathType(x, y, z)`: the mob-sized type, cached for the search.
    fn cached_type(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        let key = BlockPos::new(x, y, z).pack();
        if let Some(&ty) = self.cache.get(&key) {
            return ty;
        }
        let ty = self.path_type_of_mob(cx, mob, x, y, z);
        self.cache.insert(key, ty);
        ty
    }

    /// `canStartAt(pos)`: the mob-sized type has a malus (open air allowed).
    fn can_start_at(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        pos: BlockPos,
    ) -> bool {
        let ty = self.cached_type(cx, mob, pos.x, pos.y, pos.z);
        mob.malus.0[ty as usize] >= 0.0
    }

    /// `getStartNode(pos)`: the node with its mob-sized type and that type's malus.
    fn start_node(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        pos: BlockPos,
    ) -> NodeId {
        let id = arena.get(pos.x, pos.y, pos.z);
        let node = *arena.node(id);
        let ty = self.cached_type(cx, mob, node.x, node.y, node.z);
        let node = arena.node_mut(id);
        node.ty = ty;
        node.cost_malus = mob.malus.0[ty as usize];
        id
    }

    /// `findAcceptedNode(x, y, z)`.
    fn find_accepted(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<NodeId> {
        let ty = self.cached_type(cx, mob, x, y, z);
        let malus = mob.malus.0[ty as usize];
        if malus < 0.0 {
            return None;
        }
        let id = arena.get(x, y, z);
        let node = arena.node_mut(id);
        node.ty = ty;
        node.cost_malus = node.cost_malus.max(malus);
        if ty == PathType::Walkable {
            node.cost_malus += 1.0;
        }
        Some(id)
    }
}

/// The raw type of a cell (`PathfindingContext.getPathTypeFromState`).
fn raw(cx: &PathfindingContext<'_>, x: i32, y: i32, z: i32) -> PathType {
    raw_path_type(cx.world, BlockPos::new(x, y, z))
}

/// The fly rule for an open cell from the raw type below it: `None` keeps the cell's own
/// type (a fence under the mob's own position).
pub(crate) fn open_over(below: PathType, below_is_mob_pos: bool) -> Option<PathType> {
    match below {
        PathType::Fire | PathType::Lava => Some(PathType::Fire),
        PathType::Damaging => Some(PathType::Damaging),
        PathType::Cocoa => Some(PathType::Cocoa),
        PathType::Fence => (!below_is_mob_pos).then_some(PathType::Fence),
        PathType::Walkable | PathType::Open | PathType::Water => Some(PathType::Open),
        _ => Some(PathType::Walkable),
    }
}

/// `FlyNodeEvaluator.getPathType(context, x, y, z)`.
pub(crate) fn fly_path_type(cx: &mut PathfindingContext<'_>, x: i32, y: i32, z: i32) -> PathType {
    let mut ty = raw(cx, x, y, z);
    if ty == PathType::Open && y > cx.world.min_y() {
        let below = raw(cx, x, y - 1, z);
        if let Some(t) = open_over(below, BlockPos::new(x, y - 1, z) == cx.mob_pos) {
            ty = t;
        }
    }
    if matches!(ty, PathType::Walkable | PathType::Open) {
        ty = WalkNodeEvaluator::check_neighbour_blocks(cx, x, y, z, ty);
    }
    ty
}

/// `BlockPos.containing` of a point.
fn containing(x: f64, y: f64, z: f64) -> BlockPos {
    BlockPos::new(x.floor() as i32, y.floor() as i32, z.floor() as i32)
}

/// `iteratePathfindingStartNodeCandidatePositions`, lazily: the first candidate `accept`
/// takes. A mob whose box averages at least 1 tries the four corners at its block y; a smaller
/// one tries up to ten random cells of its box inflated to 1.1 per axis, drawing
/// `nextInt(width)`, `nextInt(height)`, `nextInt(depth)` from `e` per candidate.
pub(crate) fn start_candidate(
    aabb: &Aabb,
    block_y: i32,
    e: &mut JavaRandom,
    mut accept: impl FnMut(BlockPos) -> bool,
) -> Option<BlockPos> {
    let [min_x, min_y, min_z, max_x, max_y, max_z] = *aabb;
    let (xs, ys, zs) = (max_x - min_x, max_y - min_y, max_z - min_z);
    if (xs + ys + zs) / 3.0 >= 1.0 {
        let corner_y = f64::from(block_y);
        return [
            containing(min_x, corner_y, min_z),
            containing(min_x, corner_y, max_z),
            containing(max_x, corner_y, min_z),
            containing(max_x, corner_y, max_z),
        ]
        .into_iter()
        .find(|&p| accept(p));
    }
    let inflate = f64::from(1.1f32);
    let px = (inflate - xs).max(0.0);
    let py = (inflate - ys).max(0.0);
    let pz = (inflate - zs).max(0.0);
    let lo = containing(min_x - px, min_y - py, min_z - pz);
    let hi = containing(max_x + px, max_y + py, max_z + pz);
    let (width, height, depth) = (hi.x - lo.x + 1, hi.y - lo.y + 1, hi.z - lo.z + 1);
    for _ in 0..MAX_START_CANDIDATES {
        let cx = lo.x + e.next_int(width);
        let cy = lo.y + e.next_int(height);
        let cz = lo.z + e.next_int(depth);
        let candidate = BlockPos::new(cx, cy, cz);
        if accept(candidate) {
            return Some(candidate);
        }
    }
    None
}

impl NodeEvaluator for FlyNodeEvaluator {
    fn prepare(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &mut PathMob,
        arena: &mut NodeArena,
    ) {
        self.walk.flags = self.flags;
        self.walk.prepare(cx, mob, arena);
        self.cache.clear();
    }

    fn done(&mut self, mob: &mut PathMob) {
        self.cache.clear();
        self.walk.done(mob);
    }

    fn start(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        e: &mut JavaRandom,
    ) -> Option<NodeId> {
        let (x, z) = (mob.pos.x.floor() as i32, mob.pos.z.floor() as i32);
        let start_y = if self.flags.can_float && mob.in_water {
            let mut y = mob.block_pos.y;
            while name(cx.world.state(BlockPos::new(x, y, z))) == "minecraft:water" {
                y += 1;
            }
            y
        } else {
            (mob.pos.y + 0.5).floor() as i32
        };
        let start = BlockPos::new(x, start_y, z);
        if !self.can_start_at(cx, mob, start) {
            let found = start_candidate(&mob.aabb, mob.block_pos.y, e, |p| {
                self.can_start_at(cx, mob, p)
            });
            if let Some(p) = found {
                return Some(self.start_node(cx, mob, arena, p));
            }
        }
        Some(self.start_node(cx, mob, arena, start))
    }

    fn target(
        &mut self,
        _cx: &mut PathfindingContext<'_>,
        arena: &mut NodeArena,
        x: f64,
        y: f64,
        z: f64,
    ) -> Target {
        super::swim::target_at(arena, x, y, z)
    }

    fn neighbors(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        current: NodeId,
        out: &mut [NodeId; 32],
    ) -> usize {
        let (x, y, z) = {
            let node = arena.node(current);
            (node.x, node.y, node.z)
        };
        let has_malus = |arena: &NodeArena, n: Option<NodeId>| {
            n.is_some_and(|id| arena.node(id).cost_malus >= 0.0)
        };
        let mut found = [None; 26];
        let mut count = 0;
        for (i, ((dx, dy, dz), sides)) in NEIGHBOURS.into_iter().enumerate() {
            let node = self.find_accepted(cx, mob, arena, x + dx, y + dy, z + dz);
            found[i] = node;
            let Some(id) = node else { continue };
            if !arena.node(id).closed && sides.iter().all(|&s| has_malus(arena, found[s])) {
                out[count] = id;
                count += 1;
            }
        }
        count
    }

    fn path_type(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        _mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        fly_path_type(cx, x, y, z)
    }

    fn path_type_of_mob(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        self.walk.box_type(cx, mob, x, y, z, &mut fly_path_type)
    }

    fn flags(&self) -> EvalFlags {
        self.flags
    }

    fn flags_mut(&mut self) -> &mut EvalFlags {
        &mut self.flags
    }
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::super::Evaluator;
    use super::super::swim::testkit::{self, fill, mob, st};
    use super::*;
    use crate::world::memory::MemoryWorld;

    fn parrot_at(x: f64, y: f64, z: f64) -> PathMob {
        mob(
            0.5,
            0.9,
            Vec3::new(x, y, z),
            testkit::malus(&[
                (PathType::FireInNeighbor, -1.0),
                (PathType::Fire, -1.0),
                (PathType::Cocoa, -1.0),
            ]),
        )
    }

    #[test]
    fn open_over_follows_the_below_rule() {
        assert_eq!(open_over(PathType::Lava, false), Some(PathType::Fire));
        assert_eq!(open_over(PathType::Fire, false), Some(PathType::Fire));
        assert_eq!(
            open_over(PathType::Damaging, false),
            Some(PathType::Damaging)
        );
        assert_eq!(open_over(PathType::Cocoa, false), Some(PathType::Cocoa));
        assert_eq!(open_over(PathType::Fence, false), Some(PathType::Fence));
        assert_eq!(open_over(PathType::Fence, true), None);
        assert_eq!(open_over(PathType::Water, false), Some(PathType::Open));
        assert_eq!(open_over(PathType::Open, false), Some(PathType::Open));
        assert_eq!(open_over(PathType::Walkable, false), Some(PathType::Open));
        assert_eq!(
            open_over(PathType::Blocked, false),
            Some(PathType::Walkable)
        );
        assert_eq!(open_over(PathType::Leaves, false), Some(PathType::Walkable));
        assert_eq!(
            open_over(PathType::StickyHoney, false),
            Some(PathType::Walkable)
        );
    }

    #[test]
    fn neighbour_table_sides_come_earlier() {
        for (i, (_, sides)) in NEIGHBOURS.iter().enumerate() {
            for &s in *sides {
                assert!(s < i, "neighbour {i} depends on later {s}");
                // Every side is one step of the neighbour's offset on fewer axes.
                let (o, _) = NEIGHBOURS[i];
                let (so, _) = NEIGHBOURS[s];
                for (a, b) in [(o.0, so.0), (o.1, so.1), (o.2, so.2)] {
                    assert!(b == 0 || a == b);
                }
            }
        }
    }

    #[test]
    fn small_mob_candidates_draw_lazily_from_e() {
        // A parrot box (0.5 × 0.9) averages below 1: random cells of the inflated box.
        let m = parrot_at(10.5, 64.0, 10.5);
        let mut e = JavaRandom::new(42);
        let mut tried = Vec::new();
        let none = start_candidate(&m.aabb, m.block_pos.y, &mut e, |p| {
            tried.push(p);
            false
        });
        assert!(none.is_none());
        assert_eq!(tried.len(), 10);
        // Inflated box: x 10.25 - 0.6 .. 10.75 + 0.6 → 9..11; y 64 - 0.2 .. 64.9 + 0.2 → 63..65.
        let mut r = JavaRandom::new(42);
        for p in &tried {
            assert_eq!(p.x, 9 + r.next_int(3));
            assert_eq!(p.y, 63 + r.next_int(3));
            assert_eq!(p.z, 9 + r.next_int(3));
        }
        // Accepting the third candidate stops after nine draws.
        let mut e = JavaRandom::new(42);
        let mut n = 0;
        let third = start_candidate(&m.aabb, m.block_pos.y, &mut e, |_| {
            n += 1;
            n == 3
        });
        assert_eq!(third, Some(tried[2]));
        let mut r = JavaRandom::new(42);
        for _ in 0..9 {
            r.next_int(3);
        }
        assert_eq!(e.next_int(1000), r.next_int(1000));
    }

    #[test]
    fn large_mob_candidates_are_the_corners_without_draws() {
        let m = mob(1.2, 1.0, Vec3::new(10.5, 64.0, 10.5), testkit::malus(&[]));
        let mut e = JavaRandom::new(7);
        let mut tried = Vec::new();
        let _ = start_candidate(&m.aabb, 64, &mut e, |p| {
            tried.push((p.x, p.y, p.z));
            false
        });
        assert_eq!(
            tried,
            vec![(9, 64, 9), (9, 64, 11), (11, 64, 9), (11, 64, 11)]
        );
        assert_eq!(e.next_int(1000), JavaRandom::new(7).next_int(1000));
    }

    #[test]
    fn path_type_over_ground_and_air() {
        if !testkit::pf_core_landed() {
            return;
        }
        let mut world = MemoryWorld::new();
        fill(&mut world, (0, 63, 0), (8, 63, 8), st("stone"));
        world.put(BlockPos::new(6, 63, 6), st("magma_block"));
        let m = parrot_at(2.5, 64.0, 2.5);
        testkit::with_cx(&world, m.block_pos, |cx| {
            // On stone, nothing around: walkable.
            assert_eq!(fly_path_type(cx, 2, 64, 2), PathType::Walkable);
            // In the air above air: open.
            assert_eq!(fly_path_type(cx, 2, 66, 2), PathType::Open);
            // Over magma: fire.
            assert_eq!(fly_path_type(cx, 6, 64, 6), PathType::Fire);
            // Next to the magma (one below, diagonal): fire in neighbour.
            assert_eq!(fly_path_type(cx, 5, 64, 5), PathType::FireInNeighbor);
            // Solid stays solid.
            assert_eq!(fly_path_type(cx, 2, 63, 2), PathType::Blocked);
        });
    }

    #[test]
    fn neighbours_in_vanilla_order_in_open_air() {
        if !testkit::pf_core_landed() {
            return;
        }
        let world = MemoryWorld::new();
        let mut m = parrot_at(5.5, 80.0, 5.5);
        let mut eval = FlyNodeEvaluator::new();
        eval.flags.can_float = true;
        let mut arena = NodeArena::default();
        testkit::with_cx(&world, m.block_pos, |cx| {
            eval.prepare(cx, &mut m, &mut arena);
            let cur = arena.get(5, 80, 5);
            arena.node_mut(cur).closed = true;
            let mut out = [0; 32];
            let n = eval.neighbors(cx, &m, &mut arena, cur, &mut out);
            assert_eq!(n, 26);
            for (i, &id) in out[..n].iter().enumerate() {
                let node = arena.node(id);
                assert_eq!((node.x - 5, node.y - 80, node.z - 5), NEIGHBOURS[i].0);
                assert_eq!(node.ty, PathType::Open);
            }
        });
    }

    #[test]
    fn walkable_adds_one_per_evaluation_and_walls_cut_corners() {
        if !testkit::pf_core_landed() {
            return;
        }
        let mut world = MemoryWorld::new();
        fill(&mut world, (0, 63, 0), (10, 63, 10), st("stone"));
        // A wall east of the centre at y 64..65.
        fill(&mut world, (6, 64, 0), (6, 65, 10), st("stone"));
        let mut m = parrot_at(5.5, 64.0, 5.5);
        let mut eval = FlyNodeEvaluator::new();
        let mut arena = NodeArena::default();
        testkit::with_cx(&world, m.block_pos, |cx| {
            eval.prepare(cx, &mut m, &mut arena);
            let cur = arena.get(5, 64, 5);
            arena.node_mut(cur).closed = true;
            let mut out = [0; 32];
            let n = eval.neighbors(cx, &m, &mut arena, cur, &mut out);
            let pos: Vec<(i32, i32, i32)> = out[..n]
                .iter()
                .map(|&id| (arena.node(id).x, arena.node(id).y, arena.node(id).z))
                .collect();
            // No east, no north-east or south-east (east side blocked), no east-up corners.
            for p in [(6, 64, 5), (6, 64, 4), (6, 64, 6), (6, 65, 4)] {
                assert!(!pos.contains(&p), "{p:?} must be cut");
            }
            // West on the floor is walkable (malus 0 + 1); a second scan adds one more.
            let west = arena.get(4, 64, 5);
            assert_eq!(arena.node(west).ty, PathType::Walkable);
            assert_eq!(arena.node(west).cost_malus, 1.0);
            eval.neighbors(cx, &m, &mut arena, cur, &mut out);
            assert_eq!(arena.node(west).cost_malus, 2.0);
        });
    }

    #[test]
    fn start_in_water_climbs_to_the_surface() {
        if !testkit::pf_core_landed() {
            return;
        }
        let mut world = MemoryWorld::new();
        fill(&mut world, (0, 60, 0), (4, 63, 4), st("water"));
        let mut m = parrot_at(2.5, 61.2, 2.5);
        m.in_water = true;
        let mut eval = FlyNodeEvaluator::new();
        eval.flags.can_float = true;
        let mut arena = NodeArena::default();
        let mut e = JavaRandom::new(0);
        testkit::with_cx(&world, m.block_pos, |cx| {
            eval.prepare(cx, &mut m, &mut arena);
            let id = eval.start(cx, &m, &mut arena, &mut e).expect("a start");
            let node = arena.node(id);
            assert_eq!((node.x, node.y, node.z), (2, 64, 2));
        });
    }

    /// Golden: the parrot columns of every `B` line (needs PF's raw types and box rule).
    #[test]
    fn golden_pathtype_states() {
        if !testkit::pf_core_landed() {
            return;
        }
        let ours = testkit::pathtype_b_lines(&["parrot"]);
        let oracle = testkit::oracle_dir()
            .and_then(|d| std::fs::read_to_string(d.join("pathtype.txt")).ok())
            .map(|t| testkit::oracle_pathtype_lines(&t, &["parrot"]).0);
        testkit::check_lines("path_fly.digest", "pathtype:B", &ours, oracle.as_deref());
    }

    /// Golden: the parrot columns of every `C` line.
    #[test]
    fn golden_pathtype_context() {
        if !testkit::pf_core_landed() {
            return;
        }
        let ours = testkit::pathtype_c_lines(&["parrot"]);
        let oracle = testkit::oracle_dir()
            .and_then(|d| std::fs::read_to_string(d.join("pathtype.txt")).ok())
            .map(|t| testkit::oracle_pathtype_lines(&t, &["parrot"]).1);
        testkit::check_lines("path_fly.digest", "pathtype:C", &ours, oracle.as_deref());
    }

    /// Finder-level golden: every fly-evaluator case of the PE fixtures (needs PF's finder).
    #[test]
    fn golden_path_fly() {
        testkit::path_golden("path_fly.digest", |e| matches!(e, Evaluator::Fly(_)));
    }
}
