//! `SwimNodeEvaluator` (M11a design §3.5 PE, research P6): the water-bound evaluator of fish,
//! squids, guardians and dolphins (the only breaching mob).
//!
//! Every node is a water (or breach) cell of the mob's box. Neighbours are the six faces in
//! `Direction` order (down, up, north, south, west, east), then the four horizontal diagonals
//! when both sides have a malus. A node whose block holds no fluid gets 8 more malus every time
//! it is re-evaluated (vanilla's cumulative quirk).
#![allow(
    clippy::cast_possible_truncation,
    reason = "Mth.floor of coordinates and sizes, as vanilla"
)]

use rustc_hash::FxHashMap;

use plank_types::BlockPos;

use super::{EvalFlags, NodeEvaluator};
use crate::blocks::families::state::is_air;
use crate::entity::ai::path::context::{PathMob, PathfindingContext};
use crate::entity::ai::path::node::{NodeArena, NodeId, Target};
use crate::entity::ai::path::types::{PathMode, PathType, is_pathfindable};
use crate::fluids::state::fluid_state;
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

/// The horizontal diagonals in `Direction.Plane.HORIZONTAL` order (north, east, south, west),
/// each with its clockwise neighbour: the indices of the two sides in [`FACES`].
const DIAGONALS: [(usize, usize); 4] = [(2, 5), (5, 3), (3, 4), (4, 2)];

/// `SwimNodeEvaluator`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SwimNodeEvaluator {
    /// The door, float and fence flags.
    pub flags: EvalFlags,
    /// `allowBreaching` (dolphins).
    pub allow_breaching: bool,
    /// The mob box in cells: `entityWidth`, `entityHeight`, `entityDepth`.
    size: (i32, i32, i32),
    /// `pathTypesByPosCache`: the box type per packed position, for one search.
    cache: FxHashMap<i64, PathType>,
}

impl SwimNodeEvaluator {
    /// A swim evaluator; `allow_breaching` is true for dolphins only.
    pub fn new(allow_breaching: bool) -> Self {
        Self {
            allow_breaching,
            ..Self::default()
        }
    }

    /// `getCachedBlockType(x, y, z)`.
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
        if !(ty == PathType::Water || self.allow_breaching && ty == PathType::Breach) {
            return None;
        }
        let malus = mob.malus.0[ty as usize];
        if malus < 0.0 {
            return None;
        }
        let id = arena.get(x, y, z);
        let dry = fluid_state(cx.world.state(BlockPos::new(x, y, z))).is_empty();
        let node = arena.node_mut(id);
        node.ty = ty;
        node.cost_malus = node.cost_malus.max(malus);
        if dry {
            node.cost_malus += 8.0;
        }
        Some(id)
    }
}

/// `isNodeValid`: present and not closed.
fn valid(arena: &NodeArena, node: Option<NodeId>) -> bool {
    node.is_some_and(|id| !arena.node(id).closed)
}

/// `hasMalus`: present with a malus of at least 0.
fn has_malus(arena: &NodeArena, node: Option<NodeId>) -> bool {
    node.is_some_and(|id| arena.node(id).cost_malus >= 0.0)
}

/// One cell of the swim box: `Some(Breach)` for an air cell over a block that is pathfindable
/// in water, `Some(Blocked)` for a cell whose fluid is not water, `None` to keep scanning.
pub(crate) fn swim_cell(state: u16, below: u16) -> Option<PathType> {
    let fluid = fluid_state(state);
    if fluid.is_empty() && is_pathfindable(below, PathMode::Water) && is_air(state) {
        return Some(PathType::Breach);
    }
    if !fluid.is_water() {
        return Some(PathType::Blocked);
    }
    None
}

impl NodeEvaluator for SwimNodeEvaluator {
    fn prepare(
        &mut self,
        _cx: &mut PathfindingContext<'_>,
        mob: &mut PathMob,
        arena: &mut NodeArena,
    ) {
        arena.clear();
        let width = (mob.width + 1.0).floor() as i32;
        let height = (mob.height + 1.0).floor() as i32;
        self.size = (width, height, width);
        self.cache.clear();
    }

    fn done(&mut self, _mob: &mut PathMob) {
        self.cache.clear();
    }

    fn start(
        &mut self,
        _cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        _e: &mut JavaRandom,
    ) -> Option<NodeId> {
        let [min_x, min_y, min_z, ..] = mob.aabb;
        Some(arena.get(
            min_x.floor() as i32,
            (min_y + 0.5).floor() as i32,
            min_z.floor() as i32,
        ))
    }

    fn target(
        &mut self,
        _cx: &mut PathfindingContext<'_>,
        arena: &mut NodeArena,
        x: f64,
        y: f64,
        z: f64,
    ) -> Target {
        target_at(arena, x, y, z)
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
        let mut count = 0;
        let mut sides = [None; 6];
        for (i, (dx, dy, dz)) in FACES.into_iter().enumerate() {
            let node = self.find_accepted(cx, mob, arena, x + dx, y + dy, z + dz);
            sides[i] = node;
            if let Some(id) = node.filter(|_| valid(arena, node)) {
                out[count] = id;
                count += 1;
            }
        }
        for (a, b) in DIAGONALS {
            if has_malus(arena, sides[a]) && has_malus(arena, sides[b]) {
                let (ax, _, az) = FACES[a];
                let (bx, _, bz) = FACES[b];
                let node = self.find_accepted(cx, mob, arena, x + ax + bx, y, z + az + bz);
                if let Some(id) = node.filter(|_| valid(arena, node)) {
                    out[count] = id;
                    count += 1;
                }
            }
        }
        count
    }

    fn path_type(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        self.path_type_of_mob(cx, mob, x, y, z)
    }

    fn path_type_of_mob(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        _mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        let (width, height, depth) = self.size;
        let mut last = BlockPos::new(x, y, z);
        for xx in x..x + width {
            for yy in y..y + height {
                for zz in z..z + depth {
                    last = BlockPos::new(xx, yy, zz);
                    let state = cx.world.state(last);
                    let below = cx.world.state(BlockPos::new(xx, yy - 1, zz));
                    if let Some(ty) = swim_cell(state, below) {
                        return ty;
                    }
                }
            }
        }
        if is_pathfindable(cx.world.state(last), PathMode::Water) {
            PathType::Water
        } else {
            PathType::Blocked
        }
    }

    fn flags(&self) -> EvalFlags {
        self.flags
    }

    fn flags_mut(&mut self) -> &mut EvalFlags {
        &mut self.flags
    }
}

/// `getTargetNodeAt(x, y, z)`: the node at the floored position (inserted into the arena) as
/// a fresh target.
pub(crate) fn target_at(arena: &mut NodeArena, x: f64, y: f64, z: f64) -> Target {
    Target {
        node: arena.get(x.floor() as i32, y.floor() as i32, z.floor() as i32),
        best_heuristic: f32::MAX,
        best_node: None,
        reached: false,
    }
}

/// Test support shared by the three PE evaluators: small worlds and mobs, and the goldens on
/// top of PF's fixture module (design D18, PF deviations).
#[cfg(test)]
pub(crate) mod testkit {
    use std::collections::BTreeMap;

    use plank_types::{BlockPos, Vec3};

    use super::super::amphibious::AmphibiousNodeEvaluator;
    use super::super::fly::FlyNodeEvaluator;
    use super::SwimNodeEvaluator;
    use crate::entity::ai::navigation::NavKind;
    use crate::entity::ai::path::cache::PathTypeCache;
    use crate::entity::ai::path::context::{FallFacts, PathMob, PathfindingContext};
    use crate::entity::ai::path::evaluator::{Evaluator, NodeEvaluator};
    use crate::entity::ai::path::finder::{PathDebug, PathFinder};
    use crate::entity::ai::path::fixture::{
        self, Bench, MobFacts, OTHER_PROBES, PROBES, Probe, SCRIPTS, compare, flags_of, hx,
        load_digests, oracle_path_cases, oracle_pathtype, oracle_text, parse,
        pathtype_hazard_lines, pathtype_state_lines, sha16,
    };
    use crate::entity::ai::path::node::NodeArena;
    use crate::entity::ai::path::path::PathNode;
    use crate::entity::ai::path::types::{EvalKind, Malus, MobPathProfile, PathType, profile};
    use crate::entity::nbt::parse_state;
    use crate::util::java_random::JavaRandom;
    use crate::world::memory::MemoryWorld;

    /// The default maluses with `overrides` applied.
    pub(crate) fn malus(overrides: &[(PathType, f32)]) -> Malus {
        let mut m = Malus::defaults();
        for &(ty, v) in overrides {
            m.0[ty as usize] = v;
        }
        m
    }

    /// A mob of size `width` × `height` with its feet at `pos`.
    pub(crate) fn mob(width: f32, height: f32, pos: Vec3, malus: Malus) -> PathMob {
        let half = f64::from(width / 2.0);
        PathMob {
            pos,
            aabb: [
                pos.x - half,
                pos.y,
                pos.z - half,
                pos.x + half,
                pos.y + f64::from(height),
                pos.z + half,
            ],
            width,
            height,
            block_pos: BlockPos::new(
                pos.x.floor() as i32,
                pos.y.floor() as i32,
                pos.z.floor() as i32,
            ),
            on_ground: true,
            in_water: false,
            in_lava: false,
            in_floatable: false,
            stands_on_lava: false,
            step_height: 0.6,
            malus,
            walks_on_powder_snow: false,
            fall: FallFacts::default(),
            sea_level: 63,
        }
    }

    /// A block state from its vanilla text.
    pub(crate) fn st(text: &str) -> u16 {
        parse_state(text).unwrap_or_else(|| panic!("unknown block state {text}"))
    }

    /// Fills the inclusive box with `state`.
    pub(crate) fn fill(
        world: &mut MemoryWorld,
        a: (i32, i32, i32),
        b: (i32, i32, i32),
        state: u16,
    ) {
        for x in a.0..=b.0 {
            for y in a.1..=b.1 {
                for z in a.2..=b.2 {
                    world.put(BlockPos::new(x, y, z), state);
                }
            }
        }
    }

    /// Runs `f` with a fresh pathfinding context over `world` for a mob at `mob_pos`.
    pub(crate) fn with_cx<R>(
        world: &MemoryWorld,
        mob_pos: BlockPos,
        f: impl FnOnce(&mut PathfindingContext<'_>) -> R,
    ) -> R {
        let mut cache = PathTypeCache::default();
        let mut cx = PathfindingContext {
            world,
            cache: &mut cache,
            mob_pos,
        };
        f(&mut cx)
    }

    // ---- pathtype golden: the `Bo:` and `Co:` keys of PF's pathtype.digest ----

    const PATHTYPE_DIGEST: &str = include_str!("../../testdata/pathtype.digest");

    /// The evaluator a mob's navigation owns, with the profile's flags (`dolphin`: breaching).
    pub(crate) fn evaluator_for(name: &str, profile: &MobPathProfile) -> Evaluator {
        let mut eval = match profile.eval {
            EvalKind::Walk => return fixture::walk_evaluator(profile),
            EvalKind::Swim => Evaluator::Swim(SwimNodeEvaluator::new(name == "dolphin")),
            EvalKind::Fly => Evaluator::Fly(FlyNodeEvaluator::new()),
            EvalKind::Amphibious => Evaluator::Amphibious(AmphibiousNodeEvaluator::new(false)),
        };
        *eval.flags_mut() = flags_of(profile);
        eval
    }

    /// PE's probes (cod, dolphin, parrot, drowned, axolotl) with their own evaluators.
    fn other_probes() -> Vec<Probe> {
        OTHER_PROBES
            .iter()
            .map(|&i| {
                let facts = fixture::mob_facts(PROBES[i]);
                fixture::probe(PROBES[i], evaluator_for(PROBES[i], &facts.profile))
            })
            .collect()
    }

    fn oracle_other() -> Option<BTreeMap<String, String>> {
        oracle_text("pathtype.txt").map(|t| oracle_pathtype(&t, &OTHER_PROBES, "Bo:", "Co:"))
    }

    /// Every block state's `B` line projected on PE's probes.
    pub(crate) fn pathtype_states() {
        let expected = load_digests(PATHTYPE_DIGEST);
        let lines = pathtype_state_lines(&mut other_probes(), "Bo:");
        let oracle = oracle_other();
        let matched = compare("pathtype B (PE)", &expected, "Bo:", &lines, oracle.as_ref());
        let expected = match plank_data::game_data::current() {
            plank_data::GameVersion::V26_3 => plank_data::registry::static_registry_for(
                plank_data::GameVersion::V26_3,
                "minecraft:block",
            )
            .unwrap()
            .len(),
            plank_data::GameVersion::V26_4 => plank_data::blocks::BLOCKS.len(),
        };
        assert_eq!(matched, expected);
    }

    /// Every hazard's `C` lines projected on PE's probes.
    pub(crate) fn pathtype_hazards() {
        let expected = load_digests(PATHTYPE_DIGEST);
        let lines = pathtype_hazard_lines(&mut other_probes(), "Co:");
        let oracle = oracle_other();
        let matched = compare("pathtype C (PE)", &expected, "Co:", &lines, oracle.as_ref());
        assert_eq!(matched, fixture::HAZARDS.len());
    }

    // ---- path golden: `<fx>:<idx>` keys, canonical `P`, `O`, `Q` lines ----

    /// What the golden's `I` lines give for the mobs PF has no profile for (guardian, bee,
    /// turtle): their navigations are outside M11a's species, but the cases exercise PE's
    /// evaluators.
    fn extra_facts(name: &str) -> Option<MobFacts> {
        type Row = (
            EvalKind,
            NavKind,
            bool,
            f32,
            &'static [(PathType, f32)],
            (f32, f32),
            f32,
        );
        let row: Row = match name {
            "guardian" => (
                EvalKind::Swim,
                NavKind::Water,
                false,
                16.0,
                &[(PathType::Water, 0.0)],
                (0.85, 0.85),
                0.6,
            ),
            "bee" => (
                EvalKind::Fly,
                NavKind::Fly,
                true,
                48.0,
                &[
                    (PathType::Water, -1.0),
                    (PathType::WaterBorder, 16.0),
                    (PathType::FireInNeighbor, 16.0),
                    (PathType::Fire, -1.0),
                    (PathType::Cocoa, -1.0),
                ],
                (0.55, 0.5),
                0.6,
            ),
            "turtle" => (
                EvalKind::Amphibious,
                NavKind::Amphibious,
                false,
                16.0,
                &[
                    (PathType::Water, 0.0),
                    (PathType::FireInNeighbor, 16.0),
                    (PathType::Fire, -1.0),
                    (PathType::DoorOpen, -1.0),
                ],
                (1.2, 0.4),
                1.0,
            ),
            _ => return None,
        };
        let (eval, nav, float, required, overrides, size, step) = row;
        Some(MobFacts {
            type_id: crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap_or(-1),
            profile: MobPathProfile {
                nav,
                eval,
                can_open_doors: false,
                can_pass_doors: eval != EvalKind::Swim,
                can_float: float,
                can_walk_over_fences: false,
                malus: malus(overrides),
                required_path_length: required,
            },
            size,
            follow: 16.0,
            step,
        })
    }

    fn rel(x: i32, y: i32, z: i32) -> String {
        format!("{},{},{}", x - 64, y - 64, z - 64)
    }

    /// A node as the `P` line (`walked`) or the `O` and `Q` lines print it.
    fn node_text(n: &PathNode, walked: bool) -> String {
        let mut s = format!(
            "{}:{}:{}",
            rel(n.x, n.y, n.z),
            n.ty.java_name(),
            hx(n.cost_malus)
        );
        if walked {
            s.push(':');
            s.push_str(&hx(n.walked_distance));
        }
        for v in [n.g, n.h, n.f] {
            s.push(':');
            s.push_str(&hx(v));
        }
        s
    }

    fn spaced(list: &[PathNode]) -> String {
        list.iter().fold(String::new(), |mut s, n| {
            s.push(' ');
            s.push_str(&node_text(n, false));
            s
        })
    }

    /// One `case path` with a swim, fly or amphibious evaluator, as `PathGolden.run` prints
    /// it: no surface search for the target (these navigations keep the block), and the water
    /// navigation's `canUpdatePath` (breaching, or in a liquid) before the search.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's float to int casts"
    )]
    fn run_case(
        world: &MemoryWorld,
        fx: &str,
        idx: usize,
        case: &[String],
        facts: &MobFacts,
    ) -> (String, String) {
        let id = case[2].as_str();
        let (sx, sy, sz) = fixture::ints(&case[3]);
        let (tx, ty, tz) = fixture::ints(&case[4]);
        let o = fixture::options(case, 5);
        let acc: i32 = o.get("acc").and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut facts = facts.clone();
        if let Some(follow) = o.get("follow") {
            facts.follow = follow.parse().unwrap_or(facts.follow);
        }
        let start = BlockPos::new(64 + sx, 64 + sy, 64 + sz);
        let pos = Vec3::new(
            f64::from(start.x) + 0.5,
            f64::from(start.y),
            f64::from(start.z) + 0.5,
        );
        let mut mob = fixture::path_mob(&facts, pos);
        mob.in_water = crate::fluids::state::fluid_at(world, start).is_water();
        let follow = facts.follow as f32;
        let head = format!(
            "P {fx} {idx} {id} {} {} acc={acc} follow={}",
            case[3],
            case[4],
            hx(follow)
        );
        let key = format!("{fx}:{idx}");
        let mut eval = evaluator_for(id, &facts.profile);
        if let Evaluator::Swim(s) = &eval
            && !(s.allow_breaching || mob.in_water)
        {
            return (key, format!("{head} path=null"));
        }
        let max_path_length = follow.max(facts.profile.required_path_length);
        let cap = (max_path_length * 16.0).floor() as i32;
        let target = BlockPos::new(64 + tx, 64 + ty, 64 + tz);
        let mut cache = PathTypeCache::default();
        let mut arena = NodeArena::default();
        let mut debug = PathDebug::default();
        let mut e = JavaRandom::new(0);
        let path = PathFinder::new(cap).find_path_in(
            world,
            &mut cache,
            &mut arena,
            &mut eval,
            &mut mob,
            &[target],
            (max_path_length, acc, 1.0),
            &mut e,
            Some(&mut debug),
        );
        let Some(path) = path else {
            return (key, format!("{head} path=null"));
        };
        let nodes = path
            .nodes
            .iter()
            .map(|n| node_text(n, true))
            .collect::<Vec<_>>()
            .join(" ");
        let mut closed = debug.closed.clone();
        closed.sort_by_key(|n| (n.x, n.y, n.z));
        let end = path
            .nodes
            .last()
            .map_or_else(|| "-".to_owned(), |n| rel(n.x, n.y, n.z));
        let popped = debug.closed.len() + usize::from(path.reached);
        let p = format!(
            "{head} popped={popped} reached={} n={} closed={} open={} target={} end={end} dist={} hash={} : {nodes}",
            path.reached,
            path.nodes.len(),
            debug.closed.len(),
            debug.open.len(),
            rel(path.target.x, path.target.y, path.target.z),
            hx(path.dist_to_target),
            sha16(&nodes),
        );
        let text = format!(
            "{p}\nO {fx} {idx} heap(array order):{}\nQ {fx} {idx} closed(sorted):{}",
            spaced(&debug.open),
            spaced(&closed)
        );
        (key, text)
    }

    /// The path golden of the fixtures named `<prefix>*` against `digest` (generated from the
    /// oracle): walk-evaluator cases run through PF's runner (ground navigation, surface
    /// target), the others through [`run_case`]. Frog cases (their own evaluator, outside
    /// M11a) are left out. Returns the number of cases that matched.
    pub(crate) fn path_golden(prefix: &str, digest: &str) -> usize {
        let mut expected = load_digests(digest);
        let mut lines = Vec::new();
        let mut bench = Bench::new();
        for script in SCRIPTS {
            for fixture in parse(script) {
                bench.build(&fixture);
                if !fixture.name.starts_with(prefix) {
                    continue;
                }
                for (idx, case) in fixture.path_cases() {
                    let id = case[2].as_str();
                    if id == "frog" {
                        expected.remove(&format!("{}:{idx}", fixture.name));
                        continue;
                    }
                    let type_id =
                        crate::entity::types::type_id(&format!("minecraft:{id}")).unwrap_or(-1);
                    let facts = if profile(type_id).is_some() {
                        fixture::mob_facts(id)
                    } else {
                        extra_facts(id).unwrap_or_else(|| panic!("no path facts for {id}"))
                    };
                    lines.push(if facts.profile.eval == EvalKind::Walk {
                        fixture::run_path_case(
                            &bench.world,
                            &fixture.name,
                            idx,
                            case,
                            &fixture::walk_evaluator,
                        )
                    } else {
                        run_case(&bench.world, &fixture.name, idx, case, &facts)
                    });
                }
            }
        }
        let oracle = oracle_text("path.txt").map(|t| oracle_path_cases(&t, prefix));
        let matched = compare(prefix, &expected, prefix, &lines, oracle.as_ref());
        assert_eq!(matched, lines.len());
        matched
    }
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::testkit::{self, fill, mob, st};
    use super::*;
    use crate::world::memory::MemoryWorld;

    fn cod_at(x: f64, y: f64, z: f64) -> PathMob {
        mob(
            0.5,
            0.3,
            Vec3::new(x, y, z),
            testkit::malus(&[(PathType::Water, 0.0)]),
        )
    }

    #[test]
    fn swim_cell_classifies_water_air_and_solid() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let water = st("water");
        let stone = st("stone");
        let air = st("air");
        assert_eq!(swim_cell(water, stone), None);
        assert_eq!(swim_cell(stone, water), Some(PathType::Blocked));
        assert_eq!(swim_cell(st("lava"), water), Some(PathType::Blocked));
        // A waterlogged slab holds water: keep scanning.
        assert_eq!(
            swim_cell(st("oak_slab[type=bottom,waterlogged=true]"), stone),
            None
        );
        // Air over water breaches; air over stone is blocked.
        assert_eq!(swim_cell(air, water), Some(PathType::Breach));
        assert_eq!(swim_cell(air, stone), Some(PathType::Blocked));
    }

    #[test]
    fn new_sets_breaching_only() {
        let e = SwimNodeEvaluator::new(true);
        assert!(e.allow_breaching);
        assert_eq!(e.flags, EvalFlags::default());
    }

    #[test]
    fn start_is_the_floored_box_corner() {
        let mut world = MemoryWorld::new();
        fill(&mut world, (0, 60, 0), (4, 64, 4), st("water"));
        let mut m = cod_at(2.3, 61.6, 2.9);
        let mut eval = SwimNodeEvaluator::new(false);
        let mut arena = NodeArena::default();
        let mut e = JavaRandom::new(0);
        testkit::with_cx(&world, m.block_pos, |cx| {
            eval.prepare(cx, &mut m, &mut arena);
            let id = eval.start(cx, &m, &mut arena, &mut e).expect("a start");
            let n = arena.node(id);
            // minX = 2.05, minY + 0.5 = 62.1, minZ = 2.65.
            assert_eq!((n.x, n.y, n.z), (2, 62, 2));
            assert_eq!(n.ty, PathType::Blocked);
            assert_eq!(n.cost_malus, 0.0);
        });
    }

    #[test]
    fn neighbours_follow_direction_order_then_diagonals() {
        let mut world = MemoryWorld::new();
        fill(&mut world, (0, 60, 0), (10, 70, 10), st("water"));
        let mut m = cod_at(5.5, 65.0, 5.5);
        let mut eval = SwimNodeEvaluator::new(false);
        let mut arena = NodeArena::default();
        testkit::with_cx(&world, m.block_pos, |cx| {
            eval.prepare(cx, &mut m, &mut arena);
            let cur = arena.get(5, 65, 5);
            arena.node_mut(cur).closed = true;
            let mut out = [0; 32];
            let n = eval.neighbors(cx, &m, &mut arena, cur, &mut out);
            let got: Vec<(i32, i32, i32)> = out[..n]
                .iter()
                .map(|&id| {
                    let node = arena.node(id);
                    (node.x - 5, node.y - 65, node.z - 5)
                })
                .collect();
            assert_eq!(
                got,
                vec![
                    (0, -1, 0),
                    (0, 1, 0),
                    (0, 0, -1),
                    (0, 0, 1),
                    (-1, 0, 0),
                    (1, 0, 0),
                    (1, 0, -1),
                    (1, 0, 1),
                    (-1, 0, 1),
                    (-1, 0, -1),
                ]
            );
            for &id in &out[..n] {
                assert_eq!(arena.node(id).ty, PathType::Water);
                assert_eq!(arena.node(id).cost_malus, 0.0);
            }
        });
    }

    #[test]
    fn diagonal_needs_both_sides_and_dry_breach_adds_eight_each_time() {
        let mut world = MemoryWorld::new();
        fill(&mut world, (0, 60, 0), (10, 64, 10), st("water"));
        // A stone column north of the centre blocks the north-east and north-west diagonals.
        fill(&mut world, (5, 60, 4), (5, 64, 4), st("stone"));
        let mut m = mob(
            0.9,
            0.6,
            Vec3::new(5.5, 64.0, 5.5),
            testkit::malus(&[(PathType::Water, 0.0)]),
        );
        let mut eval = SwimNodeEvaluator::new(true);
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
            assert!(!pos.contains(&(5, 64, 4)), "north is stone");
            assert!(!pos.contains(&(6, 64, 4)) && !pos.contains(&(4, 64, 4)));
            assert!(pos.contains(&(6, 64, 6)) && pos.contains(&(4, 64, 6)));
            // Up is air over water: a breach node with +8 for the empty fluid.
            let up = arena.get(5, 65, 5);
            assert_eq!(arena.node(up).ty, PathType::Breach);
            let first = arena.node(up).cost_malus;
            assert_eq!(first, 4.0 + 8.0);
            // Re-evaluating adds 8 again (the cumulative quirk).
            eval.neighbors(cx, &m, &mut arena, cur, &mut out);
            assert_eq!(arena.node(up).cost_malus, first + 8.0);
        });
    }

    #[test]
    fn box_type_scans_cells_and_tests_the_last_one() {
        let mut world = MemoryWorld::new();
        fill(&mut world, (0, 60, 0), (4, 62, 4), st("water"));
        // Dolphin box 1×1×1 (0.9 + 1 floors to 1); cod likewise.
        let mut m = cod_at(1.5, 61.0, 1.5);
        let mut eval = SwimNodeEvaluator::new(false);
        let mut arena = NodeArena::default();
        testkit::with_cx(&world, m.block_pos, |cx| {
            eval.prepare(cx, &mut m, &mut arena);
            assert_eq!(eval.path_type_of_mob(cx, &m, 1, 61, 1), PathType::Water);
            assert_eq!(eval.path_type(cx, &m, 1, 61, 1), PathType::Water);
            // Air above the surface, water below: breach.
            assert_eq!(eval.path_type_of_mob(cx, &m, 1, 63, 1), PathType::Breach);
            // Air over air below the pool.
            assert_eq!(eval.path_type_of_mob(cx, &m, 1, 59, 1), PathType::Blocked);
        });
    }

    #[test]
    fn target_inserts_the_floored_node() {
        let world = MemoryWorld::new();
        let m = cod_at(0.5, 64.0, 0.5);
        let mut eval = SwimNodeEvaluator::new(false);
        let mut arena = NodeArena::default();
        testkit::with_cx(&world, m.block_pos, |cx| {
            let t = eval.target(cx, &mut arena, 3.7, 64.2, -1.5);
            let n = arena.node(t.node);
            assert_eq!((n.x, n.y, n.z), (3, 64, -2));
            assert_eq!(t.best_heuristic, f32::MAX);
            assert!(t.best_node.is_none() && !t.reached);
        });
    }

    /// Golden: every block state's `B` line on PE's five probes (`Bo:` keys).
    #[test]
    fn golden_pathtype_states() {
        plank_mojang::testing::install_registries().expect("official server jar");
        testkit::pathtype_states();
    }

    /// Golden: the hazard `C` lines on PE's five probes (`Co:` keys).
    #[test]
    fn golden_pathtype_context() {
        plank_mojang::testing::install_registries().expect("official server jar");
        testkit::pathtype_hazards();
    }

    /// Path golden: every case of `swim.fx` but the frog's (`P`, `O` and `Q` lines).
    #[test]
    fn golden_path_swim() {
        let n = testkit::path_golden("swim_", include_str!("../../testdata/path_swim.digest"));
        assert_eq!(n, 36);
    }
}
