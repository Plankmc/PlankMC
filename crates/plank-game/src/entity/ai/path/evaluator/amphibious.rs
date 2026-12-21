//! `AmphibiousNodeEvaluator` (M11a design §3.5 PE, research P6): the evaluator of drowned,
//! axolotls and turtles. It extends the walk evaluator in its amphibious mode
//! ([`WalkNodeEvaluator::new`] with `true`), where water counts as walkable ground and the
//! floor of a floatable fluid is half a block up.
//!
//! During a search the mob's water malus is 0 (permanently), walkable is 6 and water border 4
//! (both restored by `done`). A water cell touching a raw `BLOCKED` neighbour is a water
//! border. Neighbours are the walk evaluator's, then straight up and straight down when they
//! are water. With `prefers_shallow_swimming`, water neighbours more than 10 below sea level get
//! one more malus each time.
#![allow(
    clippy::cast_possible_truncation,
    reason = "Mth.floor of coordinates and sizes, as vanilla"
)]

use plank_types::BlockPos;

use super::walk::WalkNodeEvaluator;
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
    /// `prefersShallowSwimming`.
    pub prefers_shallow_swimming: bool,
    /// The walk evaluator this one extends, in its amphibious mode.
    walk: WalkNodeEvaluator,
    /// The walkable malus `prepare` replaced.
    old_walkable: f32,
    /// The water border malus `prepare` replaced.
    old_water_border: f32,
}

impl AmphibiousNodeEvaluator {
    /// An amphibious evaluator.
    pub fn new(prefers_shallow_swimming: bool) -> Self {
        Self {
            prefers_shallow_swimming,
            walk: WalkNodeEvaluator::new(true),
            ..Self::default()
        }
    }

    /// The walk evaluator's `getCachedPathType` (its amphibious mode applies this evaluator's
    /// cell rule).
    fn cached_type(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        self.walk.cached_type(cx, mob, x, y, z)
    }
}

/// `findAcceptedNode` of the walk evaluator for a vertical neighbour (no travel step).
#[allow(clippy::too_many_arguments, reason = "vanilla's parameter list")]
fn walk_find_accepted(
    walk: &mut WalkNodeEvaluator,
    cx: &mut PathfindingContext<'_>,
    mob: &PathMob,
    arena: &mut NodeArena,
    pos: (i32, i32, i32),
    jump_size: i32,
    node_height: f64,
    step: (i32, i32),
    current: PathType,
) -> Option<NodeId> {
    walk.find_accepted_node(cx, mob, arena, pos, jump_size, node_height, step, current)
}

impl NodeEvaluator for AmphibiousNodeEvaluator {
    fn prepare(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &mut PathMob,
        arena: &mut NodeArena,
    ) {
        self.walk.flags = self.flags();
        self.walk.prepare(cx, mob, arena);
        // Water is zeroed for good; the other two costs are saved and
        // replaced in turn, walkable ground first and the water border
        // second, so `done` can put each of them back.
        mob.malus.set(PathType::Water, 0.0);
        let mut save_and_replace = |ty: PathType, replacement: f32, saved: &mut f32| {
            *saved = mob.malus.get(ty);
            mob.malus.set(ty, replacement);
        };
        save_and_replace(PathType::Walkable, 6.0, &mut self.old_walkable);
        save_and_replace(PathType::WaterBorder, 4.0, &mut self.old_water_border);
    }

    fn done(&mut self, mob: &mut PathMob) {
        let m = &mut mob.malus.0;
        m[PathType::Walkable as usize] = self.old_walkable;
        m[PathType::WaterBorder as usize] = self.old_water_border;
        self.walk.done(mob);
    }

    fn start(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        _e: &mut JavaRandom,
    ) -> Option<NodeId> {
        if !mob.in_water {
            return self.walk.walk_start(cx, mob, arena);
        }
        // The raised centre of the box bottom: each box edge floored to
        // its block, with the bottom edge lifted by half a block first.
        let box_edges = mob.aabb;
        let block_of = |edge: f64| edge.floor() as i32;
        let (start_x, start_y, start_z) = (
            block_of(box_edges[0]),
            block_of(box_edges[1] + 0.5),
            block_of(box_edges[2]),
        );
        let start_node = arena.get(start_x, start_y, start_z);
        let fetched = *arena.node(start_node);
        let resolved_type = self.cached_type(cx, mob, fetched.x, fetched.y, fetched.z);
        let entry = arena.node_mut(start_node);
        entry.ty = resolved_type;
        entry.cost_malus = mob.malus(resolved_type);
        Some(start_node)
    }

    fn target(
        &mut self,
        _cx: &mut PathfindingContext<'_>,
        arena: &mut NodeArena,
        x: f64,
        y: f64,
        z: f64,
    ) -> Target {
        super::swim::target_at(arena, x, y + 0.5, z)
    }

    fn neighbors(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        current: NodeId,
        out: &mut [NodeId; 32],
    ) -> usize {
        let mut count = self.walk.walk_neighbors(cx, mob, arena, current, out);
        let cur = *arena.node(current);
        let above = self.cached_type(cx, mob, cur.x, cur.y + 1, cur.z);
        let here = self.cached_type(cx, mob, cur.x, cur.y, cur.z);
        let jump = if mob.malus.0[above as usize] >= 0.0 && here != PathType::StickyHoney {
            mob.step_height.max(1.0).floor() as i32
        } else {
            0
        };
        let height =
            WalkNodeEvaluator::floor_level(cx, mob, BlockPos::new(cur.x, cur.y, cur.z), true);
        let up = walk_find_accepted(
            &mut self.walk,
            cx,
            mob,
            arena,
            (cur.x, cur.y + 1, cur.z),
            (jump - 1).max(0),
            height,
            (0, 0),
            here,
        );
        let down = walk_find_accepted(
            &mut self.walk,
            cx,
            mob,
            arena,
            (cur.x, cur.y - 1, cur.z),
            jump,
            height,
            (0, 0),
            here,
        );
        // `isNeighborValid` plus a water type.
        let vertical = |arena: &NodeArena, n: Option<NodeId>| {
            n.filter(|&id| {
                let node = arena.node(id);
                !node.closed
                    && (node.cost_malus >= 0.0 || cur.cost_malus < 0.0)
                    && node.ty == PathType::Water
            })
        };
        if let Some(id) = vertical(arena, up) {
            out[count] = id;
            count += 1;
        }
        if let Some(id) = vertical(arena, down).filter(|_| here != PathType::Trapdoor) {
            out[count] = id;
            count += 1;
        }
        if self.prefers_shallow_swimming {
            for &id in &out[..count] {
                let node = arena.node_mut(id);
                if node.ty == PathType::Water && node.y < mob.sea_level - 10 {
                    node.cost_malus += 1.0;
                }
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
        WalkNodeEvaluator::amphibious_path_type(cx, x, y, z)
    }

    fn path_type_of_mob(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        self.walk.box_type(
            cx,
            mob,
            x,
            y,
            z,
            &mut WalkNodeEvaluator::amphibious_path_type,
        )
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

    use super::super::swim::testkit::{self, fill, mob, st};
    use super::*;
    use crate::world::memory::MemoryWorld;

    fn drowned_at(x: f64, y: f64, z: f64) -> PathMob {
        mob(
            0.6,
            1.95,
            Vec3::new(x, y, z),
            testkit::malus(&[(PathType::Water, 0.0)]),
        )
    }

    #[test]
    fn prepare_and_done_swap_the_maluses() {
        let world = MemoryWorld::new();
        let mut m = drowned_at(0.5, 64.0, 0.5);
        m.malus.0[PathType::Water as usize] = 8.0;
        m.malus.0[PathType::Walkable as usize] = 0.5;
        m.malus.0[PathType::WaterBorder as usize] = 8.0;
        let mut eval = AmphibiousNodeEvaluator::new(false);
        let mut arena = NodeArena::default();
        testkit::with_cx(&world, m.block_pos, |cx| {
            eval.prepare(cx, &mut m, &mut arena);
        });
        assert_eq!(m.malus.0[PathType::Water as usize], 0.0);
        assert_eq!(m.malus.0[PathType::Walkable as usize], 6.0);
        assert_eq!(m.malus.0[PathType::WaterBorder as usize], 4.0);
        eval.done(&mut m);
        // Water stays 0 (vanilla never restores it); the other two come back.
        assert_eq!(m.malus.0[PathType::Water as usize], 0.0);
        assert_eq!(m.malus.0[PathType::Walkable as usize], 0.5);
        assert_eq!(m.malus.0[PathType::WaterBorder as usize], 8.0);
    }

    #[test]
    fn new_keeps_the_shallow_preference() {
        assert!(AmphibiousNodeEvaluator::new(true).prefers_shallow_swimming);
        assert!(!AmphibiousNodeEvaluator::new(false).prefers_shallow_swimming);
    }

    #[test]
    fn target_is_half_a_block_up() {
        let world = MemoryWorld::new();
        let m = drowned_at(0.5, 64.0, 0.5);
        let mut eval = AmphibiousNodeEvaluator::new(false);
        let mut arena = NodeArena::default();
        testkit::with_cx(&world, m.block_pos, |cx| {
            let t = eval.target(cx, &mut arena, 3.0, 64.6, 3.0);
            let n = arena.node(t.node);
            assert_eq!((n.x, n.y, n.z), (3, 65, 3));
        });
    }

    #[test]
    fn path_types_in_and_beside_a_pool() {
        let mut world = MemoryWorld::new();
        fill(&mut world, (0, 60, 0), (10, 62, 10), st("stone"));
        fill(&mut world, (3, 61, 3), (7, 62, 7), st("water"));
        let m = drowned_at(5.5, 61.0, 5.5);
        testkit::with_cx(&world, m.block_pos, |cx| {
            // The middle of the pool touches only water and the floor below: border (stone below).
            assert_eq!(
                WalkNodeEvaluator::amphibious_path_type(cx, 5, 61, 5),
                PathType::WaterBorder
            );
            // The top layer centre touches water below, air above: water.
            assert_eq!(
                WalkNodeEvaluator::amphibious_path_type(cx, 5, 62, 5),
                PathType::Water
            );
            // The pool wall's rim.
            assert_eq!(
                WalkNodeEvaluator::amphibious_path_type(cx, 3, 62, 5),
                PathType::WaterBorder
            );
            // Dry ground beside the pool uses the walk rule (next to water: water border).
            assert_eq!(
                WalkNodeEvaluator::amphibious_path_type(cx, 2, 63, 5),
                PathType::WaterBorder
            );
            assert_eq!(
                WalkNodeEvaluator::amphibious_path_type(cx, 0, 63, 0),
                PathType::Walkable
            );
        });
    }

    #[test]
    fn start_in_water_is_the_box_corner_with_its_type() {
        let mut world = MemoryWorld::new();
        fill(&mut world, (0, 59, 0), (10, 59, 10), st("stone"));
        fill(&mut world, (0, 60, 0), (10, 66, 10), st("water"));
        let mut m = drowned_at(5.5, 62.2, 5.5);
        m.in_water = true;
        let mut eval = AmphibiousNodeEvaluator::new(false);
        let mut arena = NodeArena::default();
        let mut e = JavaRandom::new(0);
        testkit::with_cx(&world, m.block_pos, |cx| {
            eval.prepare(cx, &mut m, &mut arena);
            let id = eval.start(cx, &m, &mut arena, &mut e).expect("a start");
            let n = *arena.node(id);
            // minX 5.2, minY + 0.5 = 62.7, minZ 5.2.
            assert_eq!((n.x, n.y, n.z), (5, 62, 5));
            assert_eq!(n.ty, PathType::Water);
            assert_eq!(n.cost_malus, 0.0);
        });
    }

    /// Path golden: every case of `amph.fx` but the frogs' (`P`, `O` and `Q` lines).
    #[test]
    fn golden_path_amph() {
        let n = testkit::path_golden("amph_", include_str!("../../testdata/path_amph.digest"));
        assert_eq!(n, 13);
    }
}
