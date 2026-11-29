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

use std::collections::HashMap;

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
    cache: HashMap<i64, PathType>,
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

/// Test support shared by the three PE evaluators: worlds, probe mobs and the golden harness.
#[cfg(test)]
#[allow(clippy::print_stderr, reason = "the goldens say when they are skipped")]
pub(crate) mod testkit {
    use std::fmt::Write as _;
    use std::path::PathBuf;

    use plank_types::{BlockPos, Vec3};
    use sha2::{Digest, Sha256};

    use crate::entity::ai::path::cache::PathTypeCache;
    use crate::entity::ai::path::context::{FallFacts, PathMob, PathfindingContext};
    use crate::entity::ai::path::evaluator::{EvalFlags, Evaluator, NodeEvaluator};
    use crate::entity::ai::path::finder::PathFinder;
    use crate::entity::ai::path::node::{NodeArena, node_hash};
    use crate::entity::ai::path::types::{Malus, PathType};
    use crate::entity::nbt::parse_state;
    use crate::util::java_random::JavaRandom;
    use crate::world::BlockWorld;
    use crate::world::memory::MemoryWorld;

    /// Vanilla's `PathType` names, by ordinal.
    pub(crate) const TYPE_NAMES: [&str; PathType::COUNT] = [
        "BLOCKED",
        "OPEN",
        "WALKABLE",
        "WALKABLE_DOOR",
        "TRAPDOOR",
        "POWDER_SNOW",
        "ON_TOP_OF_POWDER_SNOW",
        "FENCE",
        "LAVA",
        "WATER",
        "WATER_BORDER",
        "RAIL",
        "UNPASSABLE_RAIL",
        "FIRE_IN_NEIGHBOR",
        "FIRE",
        "DAMAGING_IN_NEIGHBOR",
        "DAMAGING",
        "DOOR_OPEN",
        "DOOR_WOOD_CLOSED",
        "DOOR_IRON_CLOSED",
        "BREACH",
        "LEAVES",
        "STICKY_HONEY",
        "COCOA",
        "DAMAGE_CAUTIOUS",
        "ON_TOP_OF_TRAPDOOR",
        "BIG_MOBS_CLOSE_TO_DANGER",
    ];

    /// The golden's digit of a path type (base 36 ordinal).
    pub(crate) fn digit(ty: PathType) -> char {
        char::from_digit(u32::from(ty as u8), 36).unwrap_or('?')
    }

    /// Whether PF's core (node hash, arena, raw types, default maluses) has landed. Tests that
    /// need it return early (and say so) on a branch that still carries SK's stubs.
    pub(crate) fn pf_core_landed() -> bool {
        let landed = node_hash(1, 0, 0) != 0 && PathType::Blocked.default_malus() < 0.0;
        if !landed {
            eprintln!("skipped: needs PF's pathfinder core (SK stubs in place)");
        }
        landed
    }

    /// The default maluses with `overrides` applied.
    pub(crate) fn malus(overrides: &[(PathType, f32)]) -> Malus {
        let mut m = Malus(DEFAULT_MALUS);
        for &(ty, v) in overrides {
            m.0[ty as usize] = v;
        }
        m
    }

    /// The default maluses (research P3), by ordinal; the golden's `I` lines agree.
    pub(crate) const DEFAULT_MALUS: [f32; PathType::COUNT] = [
        -1.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, -1.0, -1.0, 8.0, 8.0, 0.0, -1.0, 8.0, 16.0, 8.0, -1.0,
        0.0, -1.0, -1.0, 4.0, -1.0, 8.0, 0.0, 0.0, 0.0, 4.0,
    ];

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
            step_height: 0.6,
            malus,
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

    /// The first 8 bytes of SHA-256 of `text`, as 16 lowercase hex digits (`MobSupport.sha16`).
    pub(crate) fn sha16(text: &str) -> String {
        let digest = Sha256::digest(text.as_bytes());
        digest[..8].iter().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
    }

    /// The folder holding the full oracle text (`PLANK_M11_ORACLE_DIR`), if set.
    pub(crate) fn oracle_dir() -> Option<PathBuf> {
        std::env::var_os("PLANK_M11_ORACLE_DIR").map(PathBuf::from)
    }

    /// `src/entity/ai/testdata/<name>`.
    pub(crate) fn testdata(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src/entity/ai/testdata")
            .join(name)
    }

    /// The `key hash` lines of a digest file.
    pub(crate) fn read_digest(name: &str) -> Vec<(String, String)> {
        let text = std::fs::read_to_string(testdata(name))
            .unwrap_or_else(|e| panic!("cannot read testdata/{name}: {e}"));
        text.lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .filter_map(|l| l.split_once(' '))
            .map(|(k, h)| (k.to_owned(), h.trim().to_owned()))
            .collect()
    }

    /// The digest of key `key`.
    pub(crate) fn digest_of(digest: &[(String, String)], key: &str) -> String {
        digest
            .iter()
            .find(|(k, _)| k == key)
            .map_or_else(|| panic!("digest has no key {key}"), |(_, h)| h.clone())
    }

    // ---- pathtype golden (B and C lines, PE's probe columns) ----

    /// The probe mobs of `PathTypeGolden`, in `E` order.
    pub(crate) const PROBES: [&str; 12] = [
        "zombie",
        "cow",
        "chicken",
        "iron_golem",
        "spider",
        "villager",
        "cod",
        "dolphin",
        "bat",
        "parrot",
        "drowned",
        "axolotl",
    ];

    /// The hazards of `PathTypeGolden.context`, in order.
    pub(crate) const HAZARDS: [&str; 16] = [
        "fire",
        "soul_fire",
        "lava",
        "cactus",
        "sweet_berry_bush",
        "campfire[lit=true]",
        "magma_block",
        "wither_rose",
        "powder_snow",
        "water",
        "honey_block",
        "oak_door[facing=north,half=lower,hinge=left,open=false,powered=false]",
        "oak_fence[east=false,north=false,south=false,waterlogged=false,west=false]",
        "cocoa[age=0,facing=north]",
        "lava_cauldron",
        "pointed_dripstone[thickness=tip,vertical_direction=up,waterlogged=false]",
    ];

    /// The probed cell (fixture 8, 4, 8 at the world origin 64, 64, 64).
    pub(crate) const PROBE: BlockPos = BlockPos::new(72, 68, 72);

    /// A probe mob: its label, evaluator and path facts.
    pub(crate) struct Probe {
        /// The `E` label.
        pub label: &'static str,
        /// The evaluator.
        pub eval: Evaluator,
        /// The mob.
        pub mob: PathMob,
    }

    /// The probe `label` with its evaluator, flags, size and maluses (mobdata `A` and `N`).
    pub(crate) fn probe(label: &'static str) -> Probe {
        use super::super::amphibious::AmphibiousNodeEvaluator;
        use super::super::fly::FlyNodeEvaluator;
        use super::SwimNodeEvaluator;
        let at = Vec3::new(
            f64::from(PROBE.x) + 0.5,
            f64::from(PROBE.y),
            f64::from(PROBE.z) + 0.5,
        );
        let flags = |open, pass, float| EvalFlags {
            can_open_doors: open,
            can_pass_doors: pass,
            can_float: float,
            can_walk_over_fences: false,
        };
        let (eval, w, h, overrides): (Evaluator, f32, f32, Vec<(PathType, f32)>) = match label {
            "cod" => (
                Evaluator::Swim(SwimNodeEvaluator::new(false)),
                0.5,
                0.3,
                vec![(PathType::Water, 0.0)],
            ),
            "dolphin" => (
                Evaluator::Swim(SwimNodeEvaluator::new(true)),
                0.9,
                0.6,
                vec![(PathType::Water, 0.0)],
            ),
            "parrot" => (
                Evaluator::Fly(FlyNodeEvaluator::new()),
                0.5,
                0.9,
                vec![
                    (PathType::FireInNeighbor, -1.0),
                    (PathType::Fire, -1.0),
                    (PathType::Cocoa, -1.0),
                ],
            ),
            "drowned" => (
                Evaluator::Amphibious(AmphibiousNodeEvaluator::new(false)),
                0.6,
                1.95,
                vec![(PathType::Water, 0.0)],
            ),
            "axolotl" => (
                Evaluator::Amphibious(AmphibiousNodeEvaluator::new(false)),
                0.75,
                0.42,
                vec![
                    (PathType::Water, 0.0),
                    (PathType::FireInNeighbor, 16.0),
                    (PathType::Fire, -1.0),
                ],
            ),
            other => panic!("not a PE probe: {other}"),
        };
        let mut eval = eval;
        *eval.flags_mut() = match label {
            "cod" | "dolphin" => flags(false, false, false),
            "parrot" => flags(false, true, true),
            _ => flags(false, true, false),
        };
        Probe {
            label,
            eval,
            mob: mob(w, h, at, malus(&overrides)),
        }
    }

    /// `(getPathType, getPathTypeOfMob)` of the probed cell for `p`, through prepare and done.
    pub(crate) fn probe_pair(world: &MemoryWorld, p: &mut Probe) -> String {
        let mut arena = NodeArena::default();
        let mut cache = PathTypeCache::default();
        let mut cx = PathfindingContext {
            world,
            cache: &mut cache,
            mob_pos: p.mob.block_pos,
        };
        p.eval.prepare(&mut cx, &mut p.mob, &mut arena);
        let mob = p.mob;
        let a = p.eval.path_type(&mut cx, &mob, PROBE.x, PROBE.y, PROBE.z);
        let b = p
            .eval
            .path_type_of_mob(&mut cx, &mob, PROBE.x, PROBE.y, PROBE.z);
        p.eval.done(&mut p.mob);
        format!("{}{}", digit(a), digit(b))
    }

    /// The `B` projection lines (one per block state, in id order) for `labels`.
    pub(crate) fn pathtype_b_lines(labels: &[&'static str]) -> Vec<String> {
        let mut probes: Vec<Probe> = labels.iter().map(|l| probe(l)).collect();
        let mut world = MemoryWorld::new();
        let air = st("air");
        let stone = st("stone");
        let below = BlockPos::new(PROBE.x, PROBE.y - 1, PROBE.z);
        let count = u16::try_from(plank_data::blocks::STATE_COUNT).unwrap_or(u16::MAX);
        let mut lines = Vec::with_capacity(usize::from(count));
        for state in 0..count {
            world.put(below, stone);
            world.put(PROBE, state);
            let at: Vec<String> = probes.iter_mut().map(|p| probe_pair(&world, p)).collect();
            world.put(below, state);
            world.put(PROBE, air);
            let floor: Vec<String> = probes.iter_mut().map(|p| probe_pair(&world, p)).collect();
            world.put(below, air);
            let mut line = state.to_string();
            for (i, p) in probes.iter().enumerate() {
                let _ = write!(line, " {}={}/{}", p.label, at[i], floor[i]);
            }
            lines.push(line);
        }
        lines
    }

    /// The `C` projection lines (hazard, offset) for `labels`.
    pub(crate) fn pathtype_c_lines(labels: &[&'static str]) -> Vec<String> {
        let mut probes: Vec<Probe> = labels.iter().map(|l| probe(l)).collect();
        let mut world = MemoryWorld::new();
        let air = st("air");
        let stone = st("stone");
        let below = BlockPos::new(PROBE.x, PROBE.y - 1, PROBE.z);
        let mut lines = Vec::new();
        for hazard in HAZARDS {
            let state = st(hazard);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        if (dx, dy, dz) == (0, 0, 0) {
                            continue;
                        }
                        let at = BlockPos::new(PROBE.x + dx, PROBE.y + dy, PROBE.z + dz);
                        world.put(below, stone);
                        world.put(at, state);
                        let on_stone: Vec<String> =
                            probes.iter_mut().map(|p| probe_pair(&world, p)).collect();
                        world.put(below, air);
                        world.put(at, state);
                        let void: Vec<String> =
                            probes.iter_mut().map(|p| probe_pair(&world, p)).collect();
                        world.put(at, air);
                        let mut line = format!("{hazard} {dx},{dy},{dz}");
                        for (i, p) in probes.iter().enumerate() {
                            let _ = write!(line, " {}={}/{}", p.label, on_stone[i], void[i]);
                        }
                        lines.push(line);
                    }
                }
            }
        }
        lines
    }

    /// The same projections, read from the oracle's `pathtype.txt`.
    pub(crate) fn oracle_pathtype_lines(text: &str, labels: &[&str]) -> (Vec<String>, Vec<String>) {
        let col = |field: &str, label: &str| -> String {
            let i = PROBES.iter().position(|p| *p == label).unwrap_or(0);
            field.get(2 * i..2 * i + 2).unwrap_or("??").to_owned()
        };
        let mut b = Vec::new();
        let mut c = Vec::new();
        let offsets: Vec<(i32, i32, i32)> = (-1..=1)
            .flat_map(|dx| (-1..=1).flat_map(move |dy| (-1..=1).map(move |dz| (dx, dy, dz))))
            .filter(|o| *o != (0, 0, 0))
            .collect();
        let mut k = 0usize;
        for line in text.lines() {
            let t: Vec<&str> = line.split(' ').collect();
            if line.starts_with("B ") && t.len() >= 7 {
                let mut out = t[1].to_owned();
                for l in labels {
                    let _ = write!(out, " {l}={}/{}", col(t[4], l), col(t[6], l));
                }
                b.push(out);
            } else if line.starts_with("C ") && t.len() >= 7 {
                let hazard = HAZARDS[k / offsets.len()];
                let mut out = format!("{hazard} {}", t[2]);
                for l in labels {
                    let _ = write!(out, " {l}={}/{}", col(t[4], l), col(t[6], l));
                }
                c.push(out);
                k += 1;
            }
        }
        (b, c)
    }

    /// Compares projection lines with the oracle (when its text is present) and with the
    /// committed digest.
    pub(crate) fn check_lines(digest: &str, key: &str, ours: &[String], oracle: Option<&[String]>) {
        if let Some(oracle) = oracle {
            let diffs: Vec<String> = ours
                .iter()
                .zip(oracle)
                .filter(|(a, b)| a != b)
                .take(20)
                .map(|(a, b)| format!("plank:  {a}\noracle: {b}"))
                .collect();
            assert!(
                diffs.is_empty() && ours.len() == oracle.len(),
                "{key}: {} vs {} lines, first differences:\n{}",
                ours.len(),
                oracle.len(),
                diffs.join("\n")
            );
        }
        let want = digest_of(&read_digest(digest), key);
        assert_eq!(sha16(&ours.join("\n")), want, "{key} digest ({digest})");
    }

    /// Writes `key hash` lines for `projections` into `testdata/<digest>` when
    /// `PLANK_M11_WRITE_DIGEST=1` (the generator for the committed digests).
    pub(crate) fn write_digest(digest: &str, entries: &[(String, String)]) {
        if std::env::var("PLANK_M11_WRITE_DIGEST").as_deref() != Ok("1") {
            eprintln!("set PLANK_M11_WRITE_DIGEST=1 to write {digest}");
            return;
        }
        let mut text = String::from(
            "# M11a PE golden digests (design D18): key, then the first 8 bytes of SHA-256 of the canonical\n\
             # projection of the oracle text. Regenerate with PLANK_M11_WRITE_DIGEST=1 (see the evaluator's tests).\n",
        );
        for (k, h) in entries {
            let _ = writeln!(text, "{k} {h}");
        }
        std::fs::write(testdata(digest), text).unwrap_or_else(|e| panic!("write {digest}: {e}"));
    }

    // ---- path golden (P lines of swim.fx, fly.fx and amph.fx) ----

    /// One `case path` of a fixture: the fixture, its per-kind index, the mob and the
    /// built world.
    pub(crate) struct PathCase {
        /// The fixture name.
        pub fixture: String,
        /// The per-kind case index.
        pub idx: usize,
        /// The mob id.
        pub mob: String,
        /// Start cell (fixture coordinates).
        pub start: (i32, i32, i32),
        /// Target cell (fixture coordinates).
        pub target: (i32, i32, i32),
        /// `acc`.
        pub acc: i32,
        /// The fixture's blocks (world coordinates).
        pub blocks: Vec<(BlockPos, u16)>,
    }

    fn triple(s: &str) -> (i32, i32, i32) {
        let v: Vec<i32> = s.split(',').filter_map(|p| p.parse().ok()).collect();
        (v[0], v[1], v[2])
    }

    /// Parses an `.fx` script (MOBS.md format) into its path cases.
    pub(crate) fn parse_fx(text: &str) -> Vec<PathCase> {
        let mut cases = Vec::new();
        let mut name = String::new();
        let mut size = (24, 12, 24);
        let mut base = Some("stone".to_owned());
        let mut ops: Vec<(BlockPos, u16)> = Vec::new();
        let mut pending: Vec<Vec<String>> = Vec::new();
        let finish = |name: &str,
                      size: (i32, i32, i32),
                      base: &Option<String>,
                      ops: &[(BlockPos, u16)],
                      pending: &[Vec<String>],
                      cases: &mut Vec<PathCase>| {
            let mut blocks = Vec::new();
            if let Some(b) = base {
                let state = st(b);
                for x in 0..size.0 {
                    for z in 0..size.2 {
                        blocks.push((BlockPos::new(64 + x, 63, 64 + z), state));
                    }
                }
            }
            blocks.extend_from_slice(ops);
            for (idx, c) in pending.iter().enumerate() {
                let acc = c
                    .iter()
                    .find_map(|t| t.strip_prefix("acc="))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                cases.push(PathCase {
                    fixture: name.to_owned(),
                    idx,
                    mob: c[2].clone(),
                    start: triple(&c[3]),
                    target: triple(&c[4]),
                    acc,
                    blocks: blocks.clone(),
                });
            }
        };
        for raw in text.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            let t: Vec<&str> = line.split_whitespace().collect();
            match t.first().copied() {
                Some("fixture") => {
                    name = t[1].to_owned();
                    size = (24, 12, 24);
                    base = Some("stone".to_owned());
                    ops.clear();
                    pending.clear();
                }
                Some("size") => {
                    size = (
                        t[1].parse().unwrap_or(24),
                        t[2].parse().unwrap_or(12),
                        t[3].parse().unwrap_or(24),
                    );
                }
                Some("base") => base = (t[1] != "none").then(|| t[1].to_owned()),
                Some("fill") => {
                    let v: Vec<i32> = t[1..7].iter().filter_map(|s| s.parse().ok()).collect();
                    let state = st(t[7]);
                    for x in v[0].min(v[3])..=v[0].max(v[3]) {
                        for y in v[1].min(v[4])..=v[1].max(v[4]) {
                            for z in v[2].min(v[5])..=v[2].max(v[5]) {
                                ops.push((BlockPos::new(64 + x, 64 + y, 64 + z), state));
                            }
                        }
                    }
                }
                Some("set") => {
                    let v: Vec<i32> = t[1..4].iter().filter_map(|s| s.parse().ok()).collect();
                    ops.push((BlockPos::new(64 + v[0], 64 + v[1], 64 + v[2]), st(t[4])));
                }
                Some("case") if t.get(1) == Some(&"path") => {
                    pending.push(t.iter().map(|s| (*s).to_owned()).collect());
                }
                Some("end") => finish(&name, size, &base, &ops, &pending, &mut cases),
                _ => {}
            }
        }
        cases
    }

    /// The evaluator, flags, size, step and maluses the golden's `I` line gives for a mob
    /// (only the swim, fly and amphibious ones PE covers; `None` for the others).
    #[allow(
        clippy::too_many_lines,
        clippy::type_complexity,
        reason = "the golden's per-mob table"
    )]
    pub(crate) fn case_mob(case: &PathCase) -> Option<(Evaluator, PathMob, f32, i32)> {
        use super::super::amphibious::AmphibiousNodeEvaluator;
        use super::super::fly::FlyNodeEvaluator;
        use super::SwimNodeEvaluator;
        use PathType as T;
        // The golden's `I` lines: evaluator, canPassDoors, canFloat, width, height, step,
        // max path length (the follow range, or the bees' and allays' required 48) and the
        // maluses that differ from the defaults.
        let water0: &[(PathType, f32)] = &[(T::Water, 0.0)];
        let (eval, pass, float, w, h, step, length, overrides): (
            Evaluator,
            bool,
            bool,
            f32,
            f32,
            f32,
            f32,
            &[(PathType, f32)],
        ) = match case.mob.as_str() {
            "cod" => (
                Evaluator::Swim(SwimNodeEvaluator::new(false)),
                false,
                false,
                0.5,
                0.3,
                0.6,
                16.0,
                water0,
            ),
            "dolphin" => (
                Evaluator::Swim(SwimNodeEvaluator::new(true)),
                false,
                false,
                0.9,
                0.6,
                0.6,
                16.0,
                water0,
            ),
            "guardian" => (
                Evaluator::Swim(SwimNodeEvaluator::new(false)),
                false,
                false,
                0.85,
                0.85,
                0.6,
                16.0,
                water0,
            ),
            "parrot" => (
                Evaluator::Fly(FlyNodeEvaluator::new()),
                true,
                true,
                0.5,
                0.9,
                0.6,
                16.0,
                &[(T::FireInNeighbor, -1.0), (T::Fire, -1.0), (T::Cocoa, -1.0)],
            ),
            "bee" => (
                Evaluator::Fly(FlyNodeEvaluator::new()),
                true,
                true,
                0.55,
                0.5,
                0.6,
                48.0,
                &[
                    (T::Water, -1.0),
                    (T::WaterBorder, 16.0),
                    (T::FireInNeighbor, 16.0),
                    (T::Fire, -1.0),
                    (T::Cocoa, -1.0),
                ],
            ),
            "allay" => (
                Evaluator::Fly(FlyNodeEvaluator::new()),
                true,
                true,
                0.35,
                0.6,
                0.6,
                48.0,
                &[],
            ),
            "drowned" => (
                Evaluator::Amphibious(AmphibiousNodeEvaluator::new(false)),
                true,
                false,
                0.6,
                1.95,
                1.0,
                35.0,
                water0,
            ),
            "axolotl" => (
                Evaluator::Amphibious(AmphibiousNodeEvaluator::new(false)),
                true,
                false,
                0.75,
                0.42,
                1.0,
                16.0,
                &[(T::Water, 0.0), (T::FireInNeighbor, 16.0), (T::Fire, -1.0)],
            ),
            "turtle" => (
                Evaluator::Amphibious(AmphibiousNodeEvaluator::new(false)),
                true,
                false,
                1.2,
                0.4,
                1.0,
                16.0,
                &[
                    (T::Water, 0.0),
                    (T::FireInNeighbor, 16.0),
                    (T::Fire, -1.0),
                    (T::DoorOpen, -1.0),
                ],
            ),
            _ => return None,
        };
        let malus = malus(overrides);
        let mut eval = eval;
        *eval.flags_mut() = EvalFlags {
            can_open_doors: false,
            can_pass_doors: pass,
            can_float: float,
            can_walk_over_fences: false,
        };
        let (sx, sy, sz) = case.start;
        let pos = Vec3::new(
            f64::from(64 + sx) + 0.5,
            f64::from(64 + sy),
            f64::from(64 + sz) + 0.5,
        );
        let mut pm = mob(w, h, pos, malus);
        pm.step_height = step;
        let cap = (length * 16.0f32).floor() as i32;
        Some((eval, pm, length, cap))
    }

    /// Runs one path case through the finder and returns the projected summary line
    /// (`<mob> target= reached= n= end= dist= hash=` or `<mob> path=null`).
    pub(crate) fn run_path_case(case: &PathCase) -> Option<String> {
        let (mut eval, mut mob, follow, cap) = case_mob(case)?;
        let mut world = MemoryWorld::new();
        for &(pos, state) in &case.blocks {
            world.put(pos, state);
        }
        let water = crate::fluids::state::fluid_at(&world, mob.block_pos).is_water();
        mob.in_water = water;
        mob.in_floatable = water;
        if let Evaluator::Swim(s) = &eval
            && !(s.allow_breaching || water)
        {
            return Some(format!("{} path=null", case.mob));
        }
        let (tx, ty, tz) = case.target;
        let target = BlockPos::new(64 + tx, 64 + ty, 64 + tz);
        let mut finder = PathFinder {
            max_visited_nodes: cap,
        };
        let mut e = JavaRandom::new(0);
        let path = finder.find_path(
            world.as_dyn_mut(),
            &mut eval,
            &mut mob,
            &[target],
            follow,
            case.acc,
            1.0,
            &mut e,
        );
        let Some(path) = path else {
            return Some(format!("{} path=null", case.mob));
        };
        let hx = |v: f32| format!("{:x}", v.to_bits());
        let nodes: Vec<String> = path
            .nodes
            .iter()
            .map(|n| {
                format!(
                    "{},{},{}:{}:{}:{}:{}:{}:{}",
                    n.x - 64,
                    n.y - 64,
                    n.z - 64,
                    TYPE_NAMES[n.ty as usize],
                    hx(n.cost_malus),
                    hx(n.walked_distance),
                    hx(n.g),
                    hx(n.h),
                    hx(n.f)
                )
            })
            .collect();
        let end = path.nodes.last().map_or_else(
            || "-".to_owned(),
            |n| format!("{},{},{}", n.x - 64, n.y - 64, n.z - 64),
        );
        Some(format!(
            "{} target={},{},{} reached={} n={} end={} dist={} hash={}",
            case.mob,
            path.target.x - 64,
            path.target.y - 64,
            path.target.z - 64,
            path.reached,
            path.nodes.len(),
            end,
            hx(path.dist_to_target),
            sha16(&nodes.join(" "))
        ))
    }

    /// The oracle's summary line for `fixture idx` from `path.txt`.
    pub(crate) fn oracle_path_summary(text: &str, fixture: &str, idx: usize) -> Option<String> {
        let prefix = format!("P {fixture} {idx} ");
        let line = text.lines().find(|l| l.starts_with(&prefix))?;
        let head = line.split(" : ").next().unwrap_or(line);
        let t: Vec<&str> = head.split(' ').collect();
        if t.get(8) == Some(&"path=null") {
            return Some(format!("{} path=null", t[3]));
        }
        let get = |k: &str| {
            t.iter()
                .find_map(|x| x.strip_prefix(k).and_then(|r| r.strip_prefix('=')))
                .unwrap_or("?")
        };
        Some(format!(
            "{} target={} reached={} n={} end={} dist={} hash={}",
            t[3],
            get("target"),
            get("reached"),
            get("n"),
            get("end"),
            get("dist"),
            get("hash")
        ))
    }

    /// The finder-level golden of the cases whose evaluator is `kind` across the three PE
    /// fixtures, against `digest`. Needs PF's finder.
    pub(crate) fn path_golden(digest: &str, kind: fn(&Evaluator) -> bool) {
        if !pf_core_landed() {
            return;
        }
        let want = read_digest(digest);
        let oracle = oracle_dir().and_then(|d| std::fs::read_to_string(d.join("path.txt")).ok());
        let mut failures = Vec::new();
        let mut ran = 0;
        for fx in ["swim.fx", "fly.fx", "amph.fx"] {
            let Ok(text) = std::fs::read_to_string(testdata(fx)) else {
                eprintln!("skipped: testdata/{fx} is missing (PF commits the .fx scripts)");
                return;
            };
            for case in parse_fx(&text) {
                let Some((eval, ..)) = case_mob(&case) else {
                    continue;
                };
                if !kind(&eval) {
                    continue;
                }
                let key = format!("path:{}:{}", case.fixture, case.idx);
                let Some(ours) = run_path_case(&case) else {
                    continue;
                };
                ran += 1;
                let theirs = oracle
                    .as_deref()
                    .and_then(|t| oracle_path_summary(t, &case.fixture, case.idx));
                if let Some(theirs) = &theirs
                    && theirs != &ours
                {
                    failures.push(format!("{key}\n  plank:  {ours}\n  oracle: {theirs}"));
                    continue;
                }
                if sha16(&ours) != digest_of(&want, &key) {
                    failures.push(format!("{key}: plank {ours}"));
                }
            }
        }
        assert!(ran > 0, "no {digest} case ran");
        assert!(
            failures.is_empty(),
            "{} path case(s) differ:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}

#[cfg(test)]
#[allow(
    clippy::print_stderr,
    reason = "the digest writer says when it is skipped"
)]
mod tests {
    use plank_types::{BlockPos, Vec3};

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
        if testkit::pf_core_landed() {
            // Air over water breaches; air over stone is blocked.
            assert_eq!(swim_cell(air, water), Some(PathType::Breach));
            assert_eq!(swim_cell(air, stone), Some(PathType::Blocked));
        }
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
        if !testkit::pf_core_landed() {
            return;
        }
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
        if !testkit::pf_core_landed() {
            return;
        }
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
        if !testkit::pf_core_landed() {
            return;
        }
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
        if !testkit::pf_core_landed() {
            return;
        }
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
        if !testkit::pf_core_landed() {
            return;
        }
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

    /// Golden: the cod and dolphin columns of every `B` line (needs PF's raw types).
    #[test]
    fn golden_pathtype_states() {
        if !testkit::pf_core_landed() {
            return;
        }
        let ours = testkit::pathtype_b_lines(&["cod", "dolphin"]);
        let oracle = testkit::oracle_dir()
            .and_then(|d| std::fs::read_to_string(d.join("pathtype.txt")).ok())
            .map(|t| testkit::oracle_pathtype_lines(&t, &["cod", "dolphin"]).0);
        testkit::check_lines("path_swim.digest", "pathtype:B", &ours, oracle.as_deref());
    }

    /// Golden: the cod and dolphin columns of every `C` line (needs PF's raw types).
    #[test]
    fn golden_pathtype_context() {
        if !testkit::pf_core_landed() {
            return;
        }
        let ours = testkit::pathtype_c_lines(&["cod", "dolphin"]);
        let oracle = testkit::oracle_dir()
            .and_then(|d| std::fs::read_to_string(d.join("pathtype.txt")).ok())
            .map(|t| testkit::oracle_pathtype_lines(&t, &["cod", "dolphin"]).1);
        testkit::check_lines("path_swim.digest", "pathtype:C", &ours, oracle.as_deref());
    }

    /// Finder-level golden: every swim-evaluator case of the PE fixtures (needs PF's finder).
    #[test]
    fn golden_path_swim() {
        testkit::path_golden("path_swim.digest", |e| matches!(e, Evaluator::Swim(_)));
    }

    /// Regenerates `path_swim.digest` from the oracle text.
    #[test]
    #[ignore = "writes testdata; needs PLANK_M11_ORACLE_DIR and PLANK_M11_WRITE_DIGEST=1"]
    fn write_digest_swim() {
        write_pe_digest(
            "path_swim.digest",
            &["cod", "dolphin"],
            &["SwimNodeEvaluator"],
        );
    }

    use super::super::Evaluator;

    /// Writes the digest of `labels`' pathtype columns and of the cases whose `I` line names
    /// one of `evals`.
    pub(crate) fn write_pe_digest(digest: &str, labels: &[&str], evals: &[&str]) {
        let Some(dir) = testkit::oracle_dir() else {
            eprintln!("set PLANK_M11_ORACLE_DIR");
            return;
        };
        let pt = std::fs::read_to_string(dir.join("pathtype.txt")).unwrap_or_default();
        let path = std::fs::read_to_string(dir.join("path.txt")).unwrap_or_default();
        let (b, c) = testkit::oracle_pathtype_lines(&pt, labels);
        let mut entries = vec![
            ("pathtype:B".to_owned(), testkit::sha16(&b.join("\n"))),
            ("pathtype:C".to_owned(), testkit::sha16(&c.join("\n"))),
        ];
        for line in path.lines().filter(|l| l.starts_with('P')) {
            let t: Vec<&str> = line.split(' ').collect();
            if !["swim_", "fly_", "amph_"]
                .iter()
                .any(|p| t[1].starts_with(p))
            {
                continue;
            }
            let idx: usize = t[2].parse().unwrap_or(0);
            let ipre = format!("I {} {} ", t[1], t[2]);
            let eval_ok = path
                .lines()
                .find(|l| l.starts_with(&ipre))
                .is_some_and(|l| evals.iter().any(|e| l.contains(&format!(" eval={e} "))));
            if !eval_ok {
                continue;
            }
            if let Some(s) = testkit::oracle_path_summary(&path, t[1], idx) {
                entries.push((format!("path:{}:{}", t[1], t[2]), testkit::sha16(&s)));
            }
        }
        testkit::write_digest(digest, &entries);
    }
}
