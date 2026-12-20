//! The `.fx` fixture scripts and the golden digests (M11a design §5 PF, D18; test only).
//!
//! A script (`entity/ai/testdata/*.fx`, format in the oracle's notes) lists fixtures: a base
//! layer, `fill` and `set` operations and `case` lines. Fixture coordinates (x, y, z) are world
//! (64 + x, 64 + y, 64 + z), as in the oracle, so the lossy node hash sees the same values.
//!
//! The goldens are committed as digests: one line `<key> <hash>` per key, the hash being the
//! first 8 bytes of the SHA-256 of the canonical lines of that key (joined by `\n`). Plank
//! prints the same lines, hashes them and compares. With `PLANK_M11_ORACLE_DIR` naming a
//! folder that holds the oracle's text files, a mismatch prints line-by-line diffs; with
//! `PLANK_M11_WRITE_DIGEST=1` as well, the ignored writer tests regenerate the digest files
//! from the oracle text.
//!
//! Shared by the path goldens (PF and PE) and later by the traces.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;

use plank_types::{BlockPos, Vec3};
use sha2::{Digest, Sha256};

use super::cache::PathTypeCache;
use super::context::{FallFacts, PathMob, PathfindingContext};
use super::evaluator::walk::WalkNodeEvaluator;
use super::evaluator::{EvalFlags, Evaluator, NodeEvaluator};
use super::finder::{PathDebug, PathFinder};
use super::node::NodeArena;
use super::path::PathNode;
use super::types::{MobPathProfile, profile};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

/// The world position of fixture (0, 0, 0).
pub(crate) const ORIGIN: BlockPos = BlockPos::new(64, 64, 64);

/// One fixture of a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fixture {
    /// The fixture's name.
    pub name: String,
    /// The footprint of the base layer (x, y, z).
    pub size: (i32, i32, i32),
    /// The base layer's block, or `none`.
    pub base: String,
    /// M11c1: the `biome` of the fixture's chunks (`None`: plains).
    pub biome: Option<String>,
    /// The `fill` and `set` operations, as tokens.
    pub ops: Vec<Vec<String>>,
    /// The `case` lines, as tokens.
    pub cases: Vec<Vec<String>>,
}

/// The fixtures of the `.fx` script `text`.
pub(crate) fn parse(text: &str) -> Vec<Fixture> {
    let mut out = Vec::new();
    let mut current: Option<Fixture> = None;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let tokens: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        match tokens[0].as_str() {
            "fixture" => {
                current = Some(Fixture {
                    name: tokens[1].clone(),
                    size: (24, 12, 24),
                    base: "stone".to_owned(),
                    biome: None,
                    ops: Vec::new(),
                    cases: Vec::new(),
                });
            }
            "end" => out.extend(current.take()),
            "size" => {
                if let Some(f) = current.as_mut() {
                    f.size = (int(&tokens[1]), int(&tokens[2]), int(&tokens[3]));
                }
            }
            "base" => {
                if let Some(f) = current.as_mut() {
                    f.base.clone_from(&tokens[1]);
                }
            }
            "biome" => {
                if let Some(f) = current.as_mut() {
                    f.biome = Some(tokens[1].clone());
                }
            }
            "fill" | "set" => {
                if let Some(f) = current.as_mut() {
                    f.ops.push(tokens);
                }
            }
            "case" => {
                if let Some(f) = current.as_mut() {
                    f.cases.push(tokens);
                }
            }
            other => panic!("unknown fixture line {other}: {line}"),
        }
    }
    out
}

fn int(text: &str) -> i32 {
    text.parse()
        .unwrap_or_else(|_| panic!("not an int: {text}"))
}

/// `x,y,z` as three ints.
pub(crate) fn ints(csv: &str) -> (i32, i32, i32) {
    let v: Vec<i32> = csv.split(',').map(int).collect();
    (v[0], v[1], v[2])
}

/// The `key=value` options of a case from token `from` on (a bare token is `true`).
pub(crate) fn options(tokens: &[String], from: usize) -> BTreeMap<String, String> {
    tokens
        .iter()
        .skip(from)
        .map(|t| match t.split_once('=') {
            Some((k, v)) => (k.to_owned(), v.to_owned()),
            None => (t.clone(), "true".to_owned()),
        })
        .collect()
}

/// A block state in vanilla's syntax (namespace optional), panicking on an unknown block.
pub(crate) fn state(text: &str) -> u16 {
    crate::entity::nbt::parse_state(text).unwrap_or_else(|| panic!("unknown state {text}"))
}

/// Properties 26.4 added to blocks 26.3 already had: the 26.3 oracle's state name omits them.
const ADDED_IN_26_4: &[(&str, &str)] = &[("minecraft:jukebox", "playlist_mode")];

/// The oracle's `stateName`: the block id and its `name=value` properties sorted as strings.
pub(crate) fn state_name(state: u16) -> String {
    state_name_without(state, &[])
}

/// [`state_name`] without the properties `skip` (the ones the oracle's version lacks).
fn state_name_without(state: u16, skip: &[&str]) -> String {
    let Some(block) = plank_data::blocks::block_of_state(state) else {
        return format!("?{state}");
    };
    let mut props: Vec<String> = block
        .property_values(state)
        .unwrap_or_default()
        .into_iter()
        .filter(|(k, _)| !skip.contains(k))
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    props.sort();
    if props.is_empty() {
        block.name.to_owned()
    } else {
        format!("{}[{}]", block.name, props.join(","))
    }
}

fn world_pos(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(ORIGIN.x + x, ORIGIN.y + y, ORIGIN.z + z)
}

/// The oracle's work area: one level the fixtures are built into in turn. Each build clears
/// x -4..68, y -3..36, z -4..68 (fixture coordinates) first, so blocks an earlier fixture left
/// below y = -3 stay, as in the oracle.
pub(crate) struct Bench {
    /// The level.
    pub world: MemoryWorld,
    /// Every position written so far.
    written: HashSet<BlockPos>,
    /// A previous fixture filled the biome: a fixture without one gets plains back (the
    /// oracle's `MobSupport.biomeDirty`).
    biome_dirty: bool,
}

impl Bench {
    /// An empty work area.
    pub(crate) fn new() -> Self {
        Self {
            world: MemoryWorld::new(),
            written: HashSet::new(),
            biome_dirty: false,
        }
    }

    fn put(&mut self, pos: BlockPos, state: u16) {
        self.world.put(pos, state);
        self.written.insert(pos);
    }

    fn clear_work_area(&mut self) {
        let lo = world_pos(-4, -3, -4);
        let hi = world_pos(68, 36, 68);
        let inside = |p: &BlockPos| {
            (lo.x..=hi.x).contains(&p.x)
                && (lo.y..=hi.y).contains(&p.y)
                && (lo.z..=hi.z).contains(&p.z)
        };
        let cleared: Vec<BlockPos> = self.written.iter().copied().filter(inside).collect();
        for pos in cleared {
            self.world.put(pos, 0);
            self.written.remove(&pos);
        }
    }

    /// `MobSupport.build`: clears the work area, then the base layer at y = -1 and the
    /// operations in order, every write without side effects.
    pub(crate) fn build(&mut self, fixture: &Fixture) {
        self.clear_work_area();
        if fixture.base != "none" {
            let base = state(&fixture.base);
            for x in 0..fixture.size.0 {
                for z in 0..fixture.size.2 {
                    self.put(world_pos(x, -1, z), base);
                }
            }
        }
        for op in &fixture.ops {
            if op[0] == "set" {
                self.put(
                    world_pos(int(&op[1]), int(&op[2]), int(&op[3])),
                    state(&op[4]),
                );
            } else {
                let s = state(&op[7]);
                let (a, b) = (
                    (int(&op[1]), int(&op[2]), int(&op[3])),
                    (int(&op[4]), int(&op[5]), int(&op[6])),
                );
                for x in a.0.min(b.0)..=a.0.max(b.0) {
                    for y in a.1.min(b.1)..=a.1.max(b.1) {
                        for z in a.2.min(b.2)..=a.2.max(b.2) {
                            self.put(world_pos(x, y, z), s);
                        }
                    }
                }
            }
        }
        // `MobSupport.buildBlocks`: the fixture's biome (or plains back after one that set it).
        let biome = if let Some(name) = &fixture.biome {
            self.biome_dirty = true;
            Some(name.clone())
        } else if self.biome_dirty {
            self.biome_dirty = false;
            Some("plains".to_owned())
        } else {
            None
        };
        if let Some(name) = biome
            && let Some(id) = crate::environment::climate::biome_id(&format!("minecraft:{name}"))
        {
            self.world.fill_biome(id);
        }
    }
}

impl Fixture {
    /// The fixture built alone into a fresh work area.
    pub(crate) fn world(&self) -> MemoryWorld {
        let mut bench = Bench::new();
        bench.build(self);
        bench.world
    }

    /// The `case path` lines with their per-kind index.
    pub(crate) fn path_cases(&self) -> impl Iterator<Item = (usize, &Vec<String>)> {
        self.cases.iter().filter(|c| c[1] == "path").enumerate()
    }
}

// ---------------------------------------------------------------------------------------------
// Digests
// ---------------------------------------------------------------------------------------------

/// The oracle's `sha16`: the first 8 bytes of the SHA-256 of `text`, in hex.
pub(crate) fn sha16(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest[..8].iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// A digest file: `<key> <hash>` per line.
pub(crate) fn load_digests(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(k, v)| (k.to_owned(), v.trim().to_owned()))
        .collect()
}

/// The digest file text of `entries` (key, canonical text), in key order.
pub(crate) fn digest_file(entries: &[(String, String)]) -> String {
    let mut map = BTreeMap::new();
    for (k, text) in entries {
        map.insert(k.clone(), sha16(text));
    }
    map.iter().fold(String::new(), |mut s, (k, v)| {
        let _ = writeln!(s, "{k} {v}");
        s
    })
}

/// The folder of the oracle's full text: `PLANK_M11_ORACLE_DIR`, else the untracked
/// `oracle-data/` folder at the workspace root when it exists.
pub(crate) fn oracle_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("PLANK_M11_ORACLE_DIR") {
        return Some(PathBuf::from(dir));
    }
    let local = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../oracle-data");
    local.is_dir().then_some(local)
}

/// The oracle text file `name`, when `PLANK_M11_ORACLE_DIR` is set.
pub(crate) fn oracle_text(name: &str) -> Option<String> {
    let path = oracle_dir()?.join(name);
    if !path.is_file() {
        return None;
    }
    Some(
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display())),
    )
}

/// The testdata folder of the source tree.
pub(crate) fn testdata_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/entity/ai/testdata")
}

/// Writes the digest file `name` from oracle entries (the ignored writer tests, with
/// `PLANK_M11_WRITE_DIGEST=1`).
pub(crate) fn write_digest(name: &str, entries: &[(String, String)]) {
    assert!(
        std::env::var("PLANK_M11_WRITE_DIGEST").as_deref() == Ok("1"),
        "set PLANK_M11_WRITE_DIGEST=1 to rewrite {name}"
    );
    let path = testdata_dir().join(name);
    std::fs::write(&path, digest_file(entries))
        .unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
}

/// Compares Plank's canonical text per key with the committed digests of `prefix` keys.
/// Panics with the mismatching keys (and line diffs against `oracle` when given). Returns the
/// number of keys that matched.
pub(crate) fn compare(
    golden: &str,
    expected: &BTreeMap<String, String>,
    prefix: &str,
    actual: &[(String, String)],
    oracle: Option<&BTreeMap<String, String>>,
) -> usize {
    let mut wanted: Vec<&String> = expected.keys().filter(|k| k.starts_with(prefix)).collect();
    wanted.sort();
    let actual: BTreeMap<&String, &String> = actual.iter().map(|(k, v)| (k, v)).collect();
    let mut bad = Vec::new();
    let mut matched = 0;
    for key in &wanted {
        match actual.get(key) {
            Some(text) if sha16(text) == expected[*key] => matched += 1,
            Some(_) => bad.push((*key).clone()),
            None => bad.push(format!("{key} (missing in Plank)")),
        }
    }
    for key in actual.keys() {
        if key.starts_with(prefix) && !expected.contains_key(*key) {
            bad.push(format!("{key} (not in the digest)"));
        }
    }
    if bad.is_empty() {
        return matched;
    }
    let mut report = format!(
        "{golden}: {} of {} keys differ: {}\n",
        bad.len(),
        wanted.len(),
        bad.iter().take(40).cloned().collect::<Vec<_>>().join(", ")
    );
    if let Some(oracle) = oracle {
        for key in bad.iter().take(6) {
            let (Some(mine), Some(theirs)) = (actual.get(key), oracle.get(key)) else {
                continue;
            };
            for (a, b) in mine.lines().zip(theirs.lines()) {
                if a != b {
                    let _ = writeln!(
                        report,
                        "--- {key}\n  plank:  {}\n  oracle: {}",
                        clip(a),
                        clip(b)
                    );
                    break;
                }
            }
        }
    } else {
        report.push_str("(set PLANK_M11_ORACLE_DIR for line diffs)\n");
    }
    panic!("{report}");
}

fn clip(line: &str) -> String {
    if line.len() <= 1600 {
        return line.to_owned();
    }
    // Show where the line starts to differ.
    format!("{}...", &line[..1600])
}

/// `Float.floatToRawIntBits` in hex, as the oracle prints floats.
pub(crate) fn hx(v: f32) -> String {
    format!("{:x}", v.to_bits())
}

/// `Double.doubleToRawLongBits` in hex.
#[allow(dead_code, reason = "kept for f64 golden columns")]
pub(crate) fn hxd(v: f64) -> String {
    format!("{:x}", v.to_bits())
}

// ---------------------------------------------------------------------------------------------
// Mobs
// ---------------------------------------------------------------------------------------------

/// What a golden case knows of a mob type.
#[derive(Debug, Clone)]
pub(crate) struct MobFacts {
    /// The type id.
    #[allow(dead_code, reason = "identifies the case in debug output")]
    pub type_id: i32,
    /// The path profile.
    pub profile: MobPathProfile,
    /// Width and height.
    pub size: (f32, f32),
    /// The base follow range.
    pub follow: f64,
    /// The step height.
    pub step: f32,
}

/// The facts of mob type `name` (without namespace).
pub(crate) fn mob_facts(name: &str) -> MobFacts {
    let full = format!("minecraft:{name}");
    let type_id = crate::entity::types::type_id(&full).unwrap_or_else(|| panic!("no type {name}"));
    let t =
        plank_data::entities::entity_type_named(&full).unwrap_or_else(|| panic!("no type {name}"));
    #[allow(clippy::cast_possible_truncation, reason = "the attribute is a float")]
    let step = t
        .attribute_base_named("minecraft:step_height")
        .unwrap_or(0.6) as f32;
    MobFacts {
        type_id,
        profile: profile(type_id).unwrap_or_else(|| panic!("no path profile for {name}")),
        size: (t.width, t.height),
        follow: t
            .attribute_base_named("minecraft:follow_range")
            .unwrap_or(16.0),
        step,
    }
}

/// A path mob of `facts` standing at `pos` (feet): on the ground, no target, normal
/// difficulty.
pub(crate) fn path_mob(facts: &MobFacts, pos: Vec3) -> PathMob {
    let (w, h) = facts.size;
    let half = f64::from(w / 2.0);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the floor of a block coordinate"
    )]
    let block_pos = BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    PathMob {
        pos,
        walks_on_powder_snow: crate::living::travel::can_walk_on_powder_snow(
            facts.type_id,
            &plank_items::ItemStack::EMPTY,
        ),
        aabb: [
            pos.x - half,
            pos.y,
            pos.z - half,
            pos.x + half,
            pos.y + f64::from(h),
            pos.z + half,
        ],
        width: w,
        height: h,
        block_pos,
        on_ground: true,
        in_water: false,
        in_lava: false,
        in_floatable: false,
        stands_on_lava: false,
        step_height: facts.step,
        malus: facts.profile.malus,
        fall: FallFacts {
            health: 20.0,
            max_health: 20.0,
            has_target: false,
            difficulty: 2,
            creeper: false,
        },
        sea_level: 63,
    }
}

/// The evaluator flags of a profile.
pub(crate) fn flags_of(profile: &MobPathProfile) -> EvalFlags {
    EvalFlags {
        can_pass_doors: profile.can_pass_doors,
        can_open_doors: profile.can_open_doors,
        can_float: profile.can_float,
        can_walk_over_fences: profile.can_walk_over_fences,
    }
}

/// A walk evaluator with the profile's flags.
pub(crate) fn walk_evaluator(profile: &MobPathProfile) -> Evaluator {
    let mut eval = WalkNodeEvaluator::new(false);
    eval.flags = flags_of(profile);
    Evaluator::Walk(eval)
}

/// `GroundPathNavigation.findSurfacePosition` (the target of a path case).
pub(crate) fn surface_target(world: &MemoryWorld, pos: BlockPos) -> BlockPos {
    let air = |p: BlockPos| plank_data::blocks::is_air(world.state(p));
    let solid = |p: BlockPos| plank_data::physics::state(world.state(p)).is_some_and(|s| s.solid);
    let min_y = world.min_y();
    let max_y = min_y + world.height() - 1;
    let mut pos = pos;
    if air(pos) {
        let mut y = pos.y - 1;
        while y >= min_y && air(BlockPos::new(pos.x, y, pos.z)) {
            y -= 1;
        }
        if y >= min_y {
            return BlockPos::new(pos.x, y + 1, pos.z);
        }
        y = pos.y + 1;
        while y <= max_y && air(BlockPos::new(pos.x, y, pos.z)) {
            y += 1;
        }
        pos = BlockPos::new(pos.x, y, pos.z);
    }
    if !solid(pos) {
        return pos;
    }
    let mut y = pos.y + 1;
    while y <= max_y && solid(BlockPos::new(pos.x, y, pos.z)) {
        y += 1;
    }
    BlockPos::new(pos.x, y, pos.z)
}

// ---------------------------------------------------------------------------------------------
// Path goldens
// ---------------------------------------------------------------------------------------------

fn rel(x: i32, y: i32, z: i32) -> String {
    format!("{},{},{}", x - ORIGIN.x, y - ORIGIN.y, z - ORIGIN.z)
}

/// A path node as the `P` line prints it (with its walked distance).
fn path_node(n: &PathNode) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        rel(n.x, n.y, n.z),
        n.ty.java_name(),
        hx(n.cost_malus),
        hx(n.walked_distance),
        hx(n.g),
        hx(n.h),
        hx(n.f)
    )
}

/// A debug node as the `O` and `Q` lines print it.
fn debug_node(n: &PathNode) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}",
        rel(n.x, n.y, n.z),
        n.ty.java_name(),
        hx(n.cost_malus),
        hx(n.g),
        hx(n.h),
        hx(n.f)
    )
}

/// The debug nodes, each after a space.
fn spaced(nodes: &[PathNode]) -> String {
    nodes.iter().fold(String::new(), |mut s, n| {
        s.push(' ');
        s.push_str(&debug_node(n));
        s
    })
}

/// Runs `case path` `case` (index `idx`) of fixture `fx` in `world` and returns its key and
/// canonical lines (`P`, then `O` and `Q` when a path was found). `evaluator` builds the
/// mob's evaluator from its profile.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's float to int casts"
)]
pub(crate) fn run_path_case(
    world: &MemoryWorld,
    fx: &str,
    idx: usize,
    case: &[String],
    evaluator: &dyn Fn(&MobPathProfile) -> Evaluator,
) -> (String, String) {
    let id = case[2].as_str();
    let (sx, sy, sz) = ints(&case[3]);
    let (tx, ty, tz) = ints(&case[4]);
    let o = options(case, 5);
    let acc: i32 = o.get("acc").map_or(0, |v| int(v));
    let mut facts = mob_facts(id);
    if let Some(follow) = o.get("follow") {
        facts.follow = follow.parse().unwrap_or(facts.follow);
    }
    let start = world_pos(sx, sy, sz);
    let pos = Vec3::new(
        f64::from(start.x) + 0.5,
        f64::from(start.y),
        f64::from(start.z) + 0.5,
    );
    let mut mob = path_mob(&facts, pos);
    mob.in_water =
        plank_data::physics::state(world.state(start)).is_some_and(|s| s.fluid.is_water());
    let follow = facts.follow as f32;
    let max_path_length = follow.max(facts.profile.required_path_length);
    let cap = (max_path_length * 16.0).floor() as i32;
    let target = surface_target(world, world_pos(tx, ty, tz));
    let mut eval = evaluator(&facts.profile);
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
    let head = format!(
        "P {fx} {idx} {id} {} {} acc={acc} follow={}",
        case[3],
        case[4],
        hx(follow)
    );
    let key = format!("{fx}:{idx}");
    let Some(path) = path else {
        return (key, format!("{head} path=null"));
    };
    let nodes: Vec<String> = path.nodes.iter().map(path_node).collect();
    let nodes = nodes.join(" ");
    let open = spaced(&debug.open);
    let mut closed = debug.closed.clone();
    closed.sort_by_key(|n| (n.x, n.y, n.z));
    let closed_text = spaced(&closed);
    let end = path
        .end_node()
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
        "{p}\nO {fx} {idx} heap(array order):{open}\nQ {fx} {idx} closed(sorted):{closed_text}"
    );
    (key, text)
}

/// The oracle's canonical path lines per case (`<fx>:<idx>` → `P`, `O`, `Q`) of the
/// fixtures whose name starts with `fx_prefix`.
pub(crate) fn oracle_path_cases(text: &str, fx_prefix: &str) -> BTreeMap<String, String> {
    let mut parts: BTreeMap<String, [Option<String>; 3]> = BTreeMap::new();
    for line in text.lines() {
        let mut t = line.splitn(4, ' ');
        let (Some(kind), Some(fx), Some(idx)) = (t.next(), t.next(), t.next()) else {
            continue;
        };
        if !fx.starts_with(fx_prefix) {
            continue;
        }
        let slot = match kind {
            "P" => 0,
            "O" => 1,
            "Q" => 2,
            _ => continue,
        };
        parts.entry(format!("{fx}:{idx}")).or_default()[slot] = Some(line.to_owned());
    }
    parts
        .into_iter()
        .map(|(k, v)| {
            let lines: Vec<String> = v.into_iter().flatten().collect();
            (k, lines.join("\n"))
        })
        .collect()
}

/// The four scripts in the oracle's order (file names sorted): the path golden builds every
/// fixture of every script into one work area, in this order.
pub(crate) const SCRIPTS: [&str; 4] = [
    include_str!("../testdata/amph.fx"),
    include_str!("../testdata/fly.fx"),
    include_str!("../testdata/swim.fx"),
    include_str!("../testdata/walk.fx"),
];

/// Builds every fixture of [`SCRIPTS`] in turn and runs the `case path` lines of the fixtures
/// whose name starts with `fx_prefix` with `evaluator`.
pub(crate) fn run_path_scripts(
    fx_prefix: &str,
    evaluator: &dyn Fn(&MobPathProfile) -> Evaluator,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut bench = Bench::new();
    for script in SCRIPTS {
        for fixture in parse(script) {
            bench.build(&fixture);
            if !fixture.name.starts_with(fx_prefix) {
                continue;
            }
            for (idx, case) in fixture.path_cases() {
                out.push(run_path_case(
                    &bench.world,
                    &fixture.name,
                    idx,
                    case,
                    evaluator,
                ));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Path type goldens
// ---------------------------------------------------------------------------------------------

/// The oracle's probe mobs, in `E` order.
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

/// The walk probes' indices in [`PROBES`] (PF's projection of the `B` and `C` lines).
pub(crate) const WALK_PROBES: [usize; 7] = [0, 1, 2, 3, 4, 5, 8];

/// The other probes' indices (PE's projection).
pub(crate) const OTHER_PROBES: [usize; 5] = [6, 7, 9, 10, 11];

/// The hazards of the `C` lines, in order.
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

/// One probe mob and its own evaluator; the mob persists across probes (an evaluator's
/// `prepare` may change its maluses for good).
pub(crate) struct Probe {
    /// The mob.
    pub mob: PathMob,
    /// Its evaluator.
    pub eval: Evaluator,
}

/// The probed cell: fixture (8, 4, 8).
pub(crate) fn probe_cell() -> BlockPos {
    world_pos(8, 4, 8)
}

/// A probe for mob `name` with evaluator `eval`.
pub(crate) fn probe(name: &str, eval: Evaluator) -> Probe {
    let facts = mob_facts(name);
    let p = probe_cell();
    let mut mob = path_mob(
        &facts,
        Vec3::new(f64::from(p.x) + 0.5, f64::from(p.y), f64::from(p.z) + 0.5),
    );
    mob.malus = facts.profile.malus;
    Probe { mob, eval }
}

/// The walk probes (PF): every [`WALK_PROBES`] mob with a walk evaluator.
pub(crate) fn walk_probes() -> Vec<Probe> {
    WALK_PROBES
        .iter()
        .map(|&i| {
            let facts = mob_facts(PROBES[i]);
            probe(PROBES[i], walk_evaluator(&facts.profile))
        })
        .collect()
}

/// `PathTypeGolden.probe()`: the raw and static walk types of the probed cell, a space, then
/// per probe its `getPathType` and `getPathTypeOfMob` digits.
fn probe_text(
    world: &MemoryWorld,
    cache: &mut PathTypeCache,
    arena: &mut NodeArena,
    probes: &mut [Probe],
) -> String {
    let p = probe_cell();
    let mut cx = PathfindingContext {
        world,
        cache,
        mob_pos: p,
    };
    let mut s = String::with_capacity(4 + 2 * probes.len());
    s.push(cx.raw(p.x, p.y, p.z).digit());
    s.push(WalkNodeEvaluator::static_path_type(&mut cx, p.x, p.y, p.z).digit());
    s.push(' ');
    for probe in probes.iter_mut() {
        probe.eval.prepare(&mut cx, &mut probe.mob, arena);
        let mob = probe.mob;
        let a = probe.eval.path_type(&mut cx, &mob, p.x, p.y, p.z);
        let b = probe.eval.path_type_of_mob(&mut cx, &mob, p.x, p.y, p.z);
        probe.eval.done(&mut probe.mob);
        s.push(a.digit());
        s.push(b.digit());
    }
    s
}

/// Writes `state` at `pos` silently and forgets the cache's entry, as the oracle's
/// `setBlock` (flag 2) does.
fn put(world: &mut MemoryWorld, cache: &mut PathTypeCache, pos: BlockPos, state: u16) {
    world.put(pos, state);
    cache.invalidate(pos);
}

/// The id the oracle numbers `state` with: the canonical id, or its 26.3 counterpart when the
/// server runs 26.3 (the digest's oracle is the 26.3 jar, ADR 0030 amendment A1).
fn oracle_state(state: u16) -> u16 {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_3 {
        plank_data::translation::BLOCK_STATES
            .to_26_3(u32::from(state))
            .and_then(|id| u16::try_from(id).ok())
            .unwrap_or(u16::MAX)
    } else {
        state
    }
}

/// The `B` lines of every block state with `probes`, grouped per block: key `<prefix><block>`
/// and the block's lines.
#[allow(
    clippy::too_many_lines,
    reason = "both versions' state space in one walk"
)]
pub(crate) fn pathtype_state_lines(probes: &mut [Probe], prefix: &str) -> Vec<(String, String)> {
    let mut world = MemoryWorld::new();
    let mut cache = PathTypeCache::default();
    let mut arena = NodeArena::default();
    let p = probe_cell();
    let below = BlockPos::new(p.x, p.y - 1, p.z);
    let stone = state("stone");
    if plank_data::game_data::current() == plank_data::GameVersion::V26_3 {
        // The oracle lists 26.3's own state space: every 26.3 id, with the canonical state it
        // became (26.4-only blocks and properties do not exist for a 26.3 client).
        let mut pairs: Vec<(usize, u16)> = Vec::new();
        let mut unpaired: Vec<usize> = Vec::new();
        for (old, canonical) in plank_data::translation::BLOCK_STATES
            .from_26_3
            .iter()
            .enumerate()
        {
            match canonical.and_then(|canonical| u16::try_from(canonical).ok()) {
                Some(canonical) => pairs.push((old, canonical)),
                None => unpaired.push(old),
            }
        }
        // A block that gained a property has old states without an exact counterpart: pair
        // them, in order, with the canonical states that keep the 26.3 property set.
        for (block_name, property) in ADDED_IN_26_4 {
            if unpaired.is_empty() {
                break;
            }
            let Some(block) = plank_data::blocks::block(block_name) else {
                continue;
            };
            let default =
                plank_data::blocks::default_state(block_name).unwrap_or(block.default_state);
            let value = crate::blocks::families::state::get(default, property);
            let candidates: Vec<u16> = (0..block.state_count())
                .filter_map(|offset| u16::try_from(usize::from(block.first_state) + offset).ok())
                .filter(|state| crate::blocks::families::state::get(*state, property) == value)
                .collect();
            let take = unpaired.len().min(candidates.len());
            for (old, canonical) in unpaired
                .drain(..take)
                .zip(candidates.into_iter().take(take))
            {
                pairs.push((old, canonical));
            }
        }
        pairs.sort_unstable();
        let mut grouped: std::collections::BTreeMap<&'static str, String> =
            std::collections::BTreeMap::new();
        for (old, s) in pairs {
            let Some(block) = plank_data::blocks::block_of_state(s) else {
                continue;
            };
            put(&mut world, &mut cache, below, stone);
            put(&mut world, &mut cache, p, s);
            let at = probe_text(&world, &mut cache, &mut arena, probes);
            put(&mut world, &mut cache, below, s);
            put(&mut world, &mut cache, p, 0);
            let floor = probe_text(&world, &mut cache, &mut arena, probes);
            put(&mut world, &mut cache, below, 0);
            let skip: Vec<&str> = ADDED_IN_26_4
                .iter()
                .filter(|(b, _)| *b == block.name)
                .map(|(_, property)| *property)
                .collect();
            let lines = grouped.entry(block.name).or_default();
            if !lines.is_empty() {
                lines.push('\n');
            }
            let _ = write!(
                lines,
                "B {old} {} at={at} floor={floor}",
                state_name_without(s, &skip)
            );
        }
        return grouped
            .into_iter()
            .map(|(name, lines)| (format!("{prefix}{name}"), lines))
            .collect();
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for block in plank_data::blocks::BLOCKS {
        let mut lines = String::new();
        for offset in 0..block.state_count() {
            let Ok(s) = u16::try_from(usize::from(block.first_state) + offset) else {
                continue;
            };
            put(&mut world, &mut cache, below, stone);
            put(&mut world, &mut cache, p, s);
            let at = probe_text(&world, &mut cache, &mut arena, probes);
            put(&mut world, &mut cache, below, s);
            put(&mut world, &mut cache, p, 0);
            let floor = probe_text(&world, &mut cache, &mut arena, probes);
            put(&mut world, &mut cache, below, 0);
            if !lines.is_empty() {
                lines.push('\n');
            }
            let _ = write!(
                lines,
                "B {} {} at={at} floor={floor}",
                oracle_state(s),
                state_name(s)
            );
        }
        out.push((format!("{prefix}{}", block.name), lines));
    }
    out
}

/// The `C` lines with `probes`, grouped per hazard: key `<prefix><hazard state>`.
pub(crate) fn pathtype_hazard_lines(probes: &mut [Probe], prefix: &str) -> Vec<(String, String)> {
    let mut world = MemoryWorld::new();
    let mut cache = PathTypeCache::default();
    let mut arena = NodeArena::default();
    let p = probe_cell();
    let below = BlockPos::new(p.x, p.y - 1, p.z);
    let stone = state("stone");
    let mut out = Vec::new();
    for hazard in HAZARDS {
        let h = state(hazard);
        let name = state_name(h);
        let mut lines = String::new();
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    let at = BlockPos::new(p.x + dx, p.y + dy, p.z + dz);
                    put(&mut world, &mut cache, below, stone);
                    put(&mut world, &mut cache, at, h);
                    let on_stone = probe_text(&world, &mut cache, &mut arena, probes);
                    put(&mut world, &mut cache, below, 0);
                    put(&mut world, &mut cache, at, h);
                    let no_floor = probe_text(&world, &mut cache, &mut arena, probes);
                    put(&mut world, &mut cache, at, 0);
                    if !lines.is_empty() {
                        lines.push('\n');
                    }
                    let _ = write!(
                        lines,
                        "C {name} {dx},{dy},{dz} stone={on_stone} void={no_floor}"
                    );
                }
            }
        }
        out.push((format!("{prefix}{name}"), lines));
    }
    out
}

/// Projects an oracle `B` or `C` line onto the probes `keep` (indices in [`PROBES`]): the
/// raw and static digits stay, the pairs of the other probes go.
pub(crate) fn project_line(line: &str, keep: &[usize]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut tokens = line.split(' ').peekable();
    while let Some(t) = tokens.next() {
        let probed = ["at=", "floor=", "stone=", "void="]
            .iter()
            .any(|p| t.starts_with(p));
        if probed && tokens.peek().is_some() {
            // `at=`, `floor=`, `stone=`, `void=`: the two digits, then the pairs.
            let pairs = tokens.next().unwrap_or("");
            let kept: String = keep
                .iter()
                .map(|&i| pairs.get(2 * i..2 * i + 2).unwrap_or("??"))
                .collect();
            out.push(t.to_owned());
            out.push(kept);
        } else {
            out.push(t.to_owned());
        }
    }
    out.join(" ")
}

/// The oracle's `B` and `C` lines grouped as [`pathtype_state_lines`] and
/// [`pathtype_hazard_lines`] group Plank's, projected onto `keep`; keys `<prefix>`, `B` or
/// `C`, then the block or hazard.
pub(crate) fn oracle_pathtype(
    text: &str,
    keep: &[usize],
    b_prefix: &str,
    c_prefix: &str,
) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for line in text.lines() {
        let key = if let Some(rest) = line.strip_prefix("B ") {
            let name = rest.split(' ').nth(1).unwrap_or("");
            let block = name.split('[').next().unwrap_or(name);
            format!("{b_prefix}{block}")
        } else if let Some(rest) = line.strip_prefix("C ") {
            format!("{c_prefix}{}", rest.split(' ').next().unwrap_or(""))
        } else {
            continue;
        };
        let entry = out.entry(key).or_default();
        if !entry.is_empty() {
            entry.push('\n');
        }
        entry.push_str(&project_line(line, keep));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_script() {
        let fx = parse(
            "# comment\nfixture a\nsize 4 2 5\nbase none\nset 1 0 1 oak_door[open=true] # x\n\
             fill 0 0 0 1 1 1 stone\ncase path zombie 1,0,1 2,0,2 acc=2\ncase trace cow 0,0,0 ticks=3 seed=1\nend\n",
        );
        assert_eq!(fx.len(), 1);
        assert_eq!(fx[0].size, (4, 2, 5));
        assert_eq!(fx[0].base, "none");
        assert_eq!(fx[0].ops.len(), 2);
        let cases: Vec<_> = fx[0].path_cases().collect();
        assert_eq!(cases.len(), 1);
        assert_eq!(options(cases[0].1, 5)["acc"], "2");
        let world = fx[0].world();
        assert_eq!(world.state(world_pos(1, 1, 1)), state("stone"));
        assert_eq!(world.state(world_pos(2, -1, 2)), 0);
    }

    #[test]
    fn state_names_sort_properties() {
        assert_eq!(state_name(0), "minecraft:air");
        assert_eq!(
            state_name(state("oak_fence")),
            "minecraft:oak_fence[east=false,north=false,south=false,waterlogged=false,west=false]"
        );
    }

    #[test]
    fn projects_probe_columns() {
        let line =
            "B 1 minecraft:stone at=00 001122334455667788990011 floor=12 aabbccddeeffgghhiijjkkll";
        assert_eq!(
            project_line(line, &[0, 8]),
            "B 1 minecraft:stone at=00 0088 floor=12 aaii"
        );
        assert_eq!(sha16("abc"), "ba7816bf8f01cfea");
    }

    #[test]
    fn surface_search() {
        let mut world = MemoryWorld::new();
        world.put(world_pos(0, -1, 0), state("stone"));
        world.put(world_pos(0, 0, 0), state("stone"));
        world.put(world_pos(0, 1, 0), state("stone"));
        // Inside a solid column: up to the first non-solid block.
        assert_eq!(
            surface_target(&world, world_pos(0, 0, 0)),
            world_pos(0, 2, 0)
        );
        // In the air: down to the block above the first non-air block.
        assert_eq!(
            surface_target(&world, world_pos(0, 6, 0)),
            world_pos(0, 2, 0)
        );
    }
}
