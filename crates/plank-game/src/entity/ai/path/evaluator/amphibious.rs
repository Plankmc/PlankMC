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
use crate::entity::ai::path::types::{PathType, raw_path_type};
use crate::util::java_random::JavaRandom;

/// The six faces in `Direction.values()` order: down, up, north, south, west, east.
const FACES: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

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

    /// The walk evaluator's `getCachedPathType`, with this evaluator's cell rule.
    fn cached_type(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        self.path_type_of_mob(cx, mob, x, y, z)
    }
}

/// `AmphibiousNodeEvaluator.getPathType(context, x, y, z)`: a raw water cell is a water border
/// when any of its six neighbours is raw `BLOCKED`; anything else takes the walk evaluator's
/// static rule. The walk evaluator in amphibious mode uses this as its cell rule.
pub(crate) fn amphibious_path_type(
    cx: &mut PathfindingContext<'_>,
    x: i32,
    y: i32,
    z: i32,
) -> PathType {
    let world = cx.world;
    water_or_border(
        |x, y, z| raw_path_type(world, BlockPos::new(x, y, z)),
        x,
        y,
        z,
    )
    .unwrap_or_else(|| WalkNodeEvaluator::static_path_type(cx, x, y, z))
}

/// The water half of [`amphibious_path_type`] over a raw-type lookup: `None` when the cell is
/// not raw water.
pub(crate) fn water_or_border(
    mut raw: impl FnMut(i32, i32, i32) -> PathType,
    x: i32,
    y: i32,
    z: i32,
) -> Option<PathType> {
    if raw(x, y, z) != PathType::Water {
        return None;
    }
    let border = FACES
        .iter()
        .any(|&(dx, dy, dz)| raw(x + dx, y + dy, z + dz) == PathType::Blocked);
    Some(if border {
        PathType::WaterBorder
    } else {
        PathType::Water
    })
}

/// `findAcceptedNode` of the walk evaluator for the vertical neighbours.
///
/// SEAM: SK's walk stub exposes no `findAcceptedNode` (design §3.5 lists only the whole
/// neighbour scan), so until the rebase on PF the vertical neighbours are not produced. After
/// it, the body is `walk.find_accepted_node(cx, mob, arena, pos, jump_size, node_height, step,
/// current)`.
#[allow(
    clippy::too_many_arguments,
    clippy::unnecessary_wraps,
    reason = "mirrors the walk evaluator's findAcceptedNode until PF exposes it"
)]
fn walk_find_accepted(
    _walk: &mut WalkNodeEvaluator,
    _cx: &mut PathfindingContext<'_>,
    _mob: &PathMob,
    _arena: &mut NodeArena,
    _pos: (i32, i32, i32),
    _jump_size: i32,
    _node_height: f64,
    _step: (i32, i32),
    _current: PathType,
) -> Option<NodeId> {
    None
}

impl NodeEvaluator for AmphibiousNodeEvaluator {
    fn prepare(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &mut PathMob,
        arena: &mut NodeArena,
    ) {
        self.walk.flags = self.flags;
        self.walk.prepare(cx, mob, arena);
        let m = &mut mob.malus.0;
        m[PathType::Water as usize] = 0.0;
        self.old_walkable = m[PathType::Walkable as usize];
        m[PathType::Walkable as usize] = 6.0;
        self.old_water_border = m[PathType::WaterBorder as usize];
        m[PathType::WaterBorder as usize] = 4.0;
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
        let [min_x, min_y, min_z, ..] = mob.aabb;
        let (x, y, z) = (
            min_x.floor() as i32,
            (min_y + 0.5).floor() as i32,
            min_z.floor() as i32,
        );
        let id = arena.get(x, y, z);
        let node = *arena.node(id);
        let ty = self.cached_type(cx, mob, node.x, node.y, node.z);
        let node = arena.node_mut(id);
        node.ty = ty;
        node.cost_malus = mob.malus.0[ty as usize];
        Some(id)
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
        amphibious_path_type(cx, x, y, z)
    }

    fn path_type_of_mob(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        self.walk
            .box_type(cx, mob, x, y, z, &mut amphibious_path_type)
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

    fn drowned_at(x: f64, y: f64, z: f64) -> PathMob {
        mob(
            0.6,
            1.95,
            Vec3::new(x, y, z),
            testkit::malus(&[(PathType::Water, 0.0)]),
        )
    }

    #[test]
    fn water_touching_blocked_is_a_border() {
        let lookup = |blocked: Option<(i32, i32, i32)>| {
            move |x, y, z| {
                if (x, y, z) == (0, 0, 0) {
                    PathType::Water
                } else if Some((x, y, z)) == blocked {
                    PathType::Blocked
                } else {
                    PathType::Water
                }
            }
        };
        assert_eq!(
            water_or_border(lookup(None), 0, 0, 0),
            Some(PathType::Water)
        );
        for face in FACES {
            assert_eq!(
                water_or_border(lookup(Some(face)), 0, 0, 0),
                Some(PathType::WaterBorder),
                "{face:?}"
            );
        }
        // A diagonal block does not count.
        assert_eq!(
            water_or_border(lookup(Some((1, 1, 0))), 0, 0, 0),
            Some(PathType::Water)
        );
        // Not water: the walk rule decides.
        assert_eq!(water_or_border(|_, _, _| PathType::Open, 0, 0, 0), None);
        // Only raw BLOCKED counts, not a fence or lava.
        let fence = |x, y, z| {
            if (x, y, z) == (0, 0, 0) {
                PathType::Water
            } else {
                PathType::Fence
            }
        };
        assert_eq!(water_or_border(fence, 0, 0, 0), Some(PathType::Water));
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
        if !testkit::pf_core_landed() {
            return;
        }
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
        if !testkit::pf_core_landed() {
            return;
        }
        let mut world = MemoryWorld::new();
        fill(&mut world, (0, 60, 0), (10, 62, 10), st("stone"));
        fill(&mut world, (3, 61, 3), (7, 62, 7), st("water"));
        let m = drowned_at(5.5, 61.0, 5.5);
        testkit::with_cx(&world, m.block_pos, |cx| {
            // The middle of the pool touches only water and the floor below: border (stone below).
            assert_eq!(amphibious_path_type(cx, 5, 61, 5), PathType::WaterBorder);
            // The top layer centre touches water below, air above: water.
            assert_eq!(amphibious_path_type(cx, 5, 62, 5), PathType::Water);
            // The pool wall's rim.
            assert_eq!(amphibious_path_type(cx, 3, 62, 5), PathType::WaterBorder);
            // Dry ground beside the pool uses the walk rule (next to water: water border).
            assert_eq!(amphibious_path_type(cx, 2, 63, 5), PathType::WaterBorder);
            assert_eq!(amphibious_path_type(cx, 0, 63, 0), PathType::Walkable);
        });
    }

    #[test]
    fn start_in_water_is_the_box_corner_with_its_type() {
        if !testkit::pf_core_landed() {
            return;
        }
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

    /// Golden: the drowned and axolotl columns of every `B` line (needs PF's walk rules).
    #[test]
    fn golden_pathtype_states() {
        if !testkit::pf_core_landed() {
            return;
        }
        let ours = testkit::pathtype_b_lines(&["drowned", "axolotl"]);
        let oracle = testkit::oracle_dir()
            .and_then(|d| std::fs::read_to_string(d.join("pathtype.txt")).ok())
            .map(|t| testkit::oracle_pathtype_lines(&t, &["drowned", "axolotl"]).0);
        testkit::check_lines("path_amph.digest", "pathtype:B", &ours, oracle.as_deref());
    }

    /// Golden: the drowned and axolotl columns of every `C` line.
    #[test]
    fn golden_pathtype_context() {
        if !testkit::pf_core_landed() {
            return;
        }
        let ours = testkit::pathtype_c_lines(&["drowned", "axolotl"]);
        let oracle = testkit::oracle_dir()
            .and_then(|d| std::fs::read_to_string(d.join("pathtype.txt")).ok())
            .map(|t| testkit::oracle_pathtype_lines(&t, &["drowned", "axolotl"]).1);
        testkit::check_lines("path_amph.digest", "pathtype:C", &ours, oracle.as_deref());
    }

    /// Finder-level golden: every amphibious-evaluator case of the PE fixtures (needs PF's
    /// finder and the walk evaluator's `find_accepted_node`; frogs are out of scope).
    #[test]
    fn golden_path_amph() {
        testkit::path_golden("path_amph.digest", |e| {
            matches!(e, Evaluator::Amphibious(_))
        });
    }
}
