//! The `tree` family of configured features (M12 layer 6): `minecraft:tree` (vanilla
//! `TreeFeature` with its trunk, foliage and root placers, feature sizes and decorators) and
//! `minecraft:fallen_tree`.
//!
//! Every block a tree places goes through `setBlock` with flags 19 (`UPDATE_ALL |
//! UPDATE_KNOWN_SHAPE`); after the decorators the leaves get their `distance` in a
//! breadth-first pass over the tree's bounding box, and the faces of the touched volume get
//! shape updates (`StructureTemplate.updateShapeAtEdge`, flags 2). Positions are collected in
//! sets whose iteration order is the JDK's ([`crate::feature::hashset`]), as vanilla's output
//! depends on it.

use std::sync::{Arc, OnceLock};

use serde_json::{Map, Value};

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::blockset::{BlockSet, block_index};
use super::config::FeatureKind;
use super::level::{FeatureLevel, UPDATE_ALL, UPDATE_KNOWN_SHAPE};
use super::provider::{BlockStateProvider, IntProvider, property, with_property};
use super::{FeatureContext, FeatureError, Placer, Resolver, invalid};
use crate::random::Random;

mod decorator;
mod foliage;

mod root;
mod shape;
mod trunk;

use crate::feature::hashset::JavaHashSet;
use decorator::{DecorationSink, Decorator, DecoratorContext};
use foliage::FoliagePlacer;
use root::RootPlacer;
use trunk::TrunkPlacer;

/// `TreeFeature.BLOCK_UPDATE_FLAGS`: 19.
const TREE_FLAGS: u32 = UPDATE_ALL | UPDATE_KNOWN_SHAPE;

/// Decodes the feature types of this family; `None` for other types.
pub(super) fn decode(
    kind: FeatureKind,
    value: &Value,
    resolver: &mut Resolver<'_>,
) -> Result<Option<Arc<dyn Placer>>, FeatureError> {
    Ok(Some(match kind {
        FeatureKind::Tree => Arc::new(Tree::decode(value, resolver)?),
        FeatureKind::FallenTree => Arc::new(FallenTree::decode(value, resolver)?),
        _ => return Ok(None),
    }))
}

// --- JSON helpers -----------------------------------------------------------------------

/// A JSON object being decoded.
#[derive(Clone, Copy)]
struct Obj<'a>(&'a Map<String, Value>);

impl<'a> Obj<'a> {
    fn of(value: &'a Value) -> Result<Self, FeatureError> {
        value
            .as_object()
            .map(Obj)
            .ok_or_else(|| invalid("expected a tree object"))
    }

    fn get(self, name: &str) -> Result<&'a Value, FeatureError> {
        self.0
            .get(name)
            .ok_or_else(|| invalid(format!("missing tree field '{name}'")))
    }

    fn kind(self) -> Result<&'a str, FeatureError> {
        self.get("type")?
            .as_str()
            .map(|kind| kind.strip_prefix("minecraft:").unwrap_or(kind))
            .ok_or_else(|| invalid("tree 'type' must be a string"))
    }

    fn int(self, name: &str) -> Result<i32, FeatureError> {
        self.get(name)?
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .ok_or_else(|| invalid(format!("tree field '{name}' must be an integer")))
    }

    fn int_or(self, name: &str, default: i32) -> Result<i32, FeatureError> {
        if self.0.contains_key(name) {
            self.int(name)
        } else {
            Ok(default)
        }
    }

    fn opt_int(self, name: &str) -> Result<Option<i32>, FeatureError> {
        if self.0.contains_key(name) {
            self.int(name).map(Some)
        } else {
            Ok(None)
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the codecs read Java floats"
    )]
    fn float(self, name: &str) -> Result<f32, FeatureError> {
        self.get(name)?
            .as_f64()
            .map(|value| value as f32)
            .ok_or_else(|| invalid(format!("tree field '{name}' must be a number")))
    }

    fn bool_or(self, name: &str, default: bool) -> bool {
        self.0.get(name).and_then(Value::as_bool).unwrap_or(default)
    }

    fn provider(self, name: &str) -> Result<BlockStateProvider, FeatureError> {
        BlockStateProvider::decode(self.get(name)?)
            .map_err(|error| invalid(format!("{name}: {error}")))
    }

    fn int_provider(self, name: &str) -> Result<IntProvider, FeatureError> {
        IntProvider::decode(self.get(name)?).map_err(|error| invalid(format!("{name}: {error}")))
    }

    fn block_set(self, name: &str) -> Result<BlockSet, FeatureError> {
        BlockSet::decode(self.get(name)?).map_err(|error| invalid(format!("{name}: {error}")))
    }

    fn obj(self, name: &str) -> Result<Obj<'a>, FeatureError> {
        Obj::of(self.get(name)?)
    }

    fn directions(self, name: &str) -> Result<Vec<Direction>, FeatureError> {
        self.get(name)?
            .as_array()
            .ok_or_else(|| invalid(format!("tree field '{name}' must be a list")))?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .and_then(super::predicate::direction)
                    .ok_or_else(|| invalid("unknown direction"))
            })
            .collect()
    }
}

// --- Directions and small helpers ---------------------------------------------------------

/// `Direction.Plane.HORIZONTAL` in vanilla's order.
const HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// `Direction.values()`.
const ALL: [Direction; 6] = Direction::ALL;

/// `Direction.getClockWise()` of a horizontal direction.
const fn clockwise(direction: Direction) -> Direction {
    match direction {
        Direction::North => Direction::East,
        Direction::East => Direction::South,
        Direction::South => Direction::West,
        Direction::West => Direction::North,
        other => other,
    }
}

/// `(stepX, stepY, stepZ)`.
const fn steps(direction: Direction) -> (i32, i32, i32) {
    match direction {
        Direction::Down => (0, -1, 0),
        Direction::Up => (0, 1, 0),
        Direction::North => (0, 0, -1),
        Direction::South => (0, 0, 1),
        Direction::West => (-1, 0, 0),
        Direction::East => (1, 0, 0),
    }
}

/// `pos.relative(direction, distance)`.
const fn rel(pos: BlockPos, direction: Direction, distance: i32) -> BlockPos {
    let (x, y, z) = steps(direction);
    BlockPos::new(
        pos.x + x * distance,
        pos.y + y * distance,
        pos.z + z * distance,
    )
}

const fn off(pos: BlockPos, x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(pos.x + x, pos.y + y, pos.z + z)
}

/// The `axis` property value of a direction.
const fn axis_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Down | Direction::Up => "y",
        Direction::North | Direction::South => "z",
        Direction::West | Direction::East => "x",
    }
}

/// `Direction.Plane.HORIZONTAL.getRandomDirection(random)`.
fn random_horizontal(random: &mut Random) -> Direction {
    HORIZONTAL[usize::try_from(random.next_int_bounded(4)).unwrap_or(0)]
}

/// `Util.shuffle(list, random)`.
fn shuffle<T>(list: &mut [T], random: &mut Random) {
    let mut i = list.len();
    while i > 1 {
        let swap =
            usize::try_from(random.next_int_bounded(i32::try_from(i).unwrap_or(1))).unwrap_or(0);
        list.swap(i - 1, swap);
        i -= 1;
    }
}

/// `distManhattan`.
const fn manhattan(a: BlockPos, b: BlockPos) -> i32 {
    (a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs()
}

/// `Mth.floor(float)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's (int) cast saturates the same way"
)]
#[allow(
    clippy::cast_precision_loss,
    reason = "compares like Java's float promotion"
)]
fn floor_f(value: f32) -> i32 {
    let i = value as i32;
    if value < i as f32 { i - 1 } else { i }
}

/// `Mth.floor(double)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's (int) cast saturates the same way"
)]
fn floor_d(value: f64) -> i32 {
    let i = value as i32;
    if value < f64::from(i) { i - 1 } else { i }
}

/// A block tag as a lookup table by block index.
struct TagMask(Vec<bool>);

impl TagMask {
    fn load(tag: &str) -> Self {
        let mut mask = vec![false; plank_data::blocks::BLOCKS.len()];
        if let Ok(set) = BlockSet::tag(tag) {
            for &id in set.ids() {
                if let Some(slot) = usize::try_from(id).ok().and_then(|id| mask.get_mut(id)) {
                    *slot = true;
                }
            }
        }
        Self(mask)
    }

    fn contains(&self, state: u16) -> bool {
        usize::try_from(block_index(state))
            .ok()
            .and_then(|index| self.0.get(index))
            .copied()
            .unwrap_or(false)
    }
}

macro_rules! tag_mask {
    ($name:ident, $tag:literal) => {
        fn $name(state: u16) -> bool {
            static MASK: OnceLock<TagMask> = OnceLock::new();
            MASK.get_or_init(|| TagMask::load($tag)).contains(state)
        }
    };
}

tag_mask!(is_logs, "minecraft:logs");
tag_mask!(is_leaves, "minecraft:leaves");
tag_mask!(is_replaceable_by_trees, "minecraft:replaceable_by_trees");
tag_mask!(prevents_leaf_decay, "minecraft:prevents_nearby_leaf_decay");

fn named(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap_or(0)
}

fn block_is(state: u16, name: &str) -> bool {
    plank_data::blocks::block_of_state(state).is_some_and(|block| block.name == name)
}

fn is_air(state: u16) -> bool {
    plank_data::blocks::is_air(state)
}

/// `TreeFeature.validTreePos`.
fn valid_tree_pos(level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
    let state = level.block(pos);
    is_air(state) || is_replaceable_by_trees(state)
}

/// `TreeFeature.isAirOrLeaves`.
fn is_air_or_leaves(level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
    let state = level.block(pos);
    is_air(state) || is_leaves(state)
}

/// `isFluidAtPosition(pos, fluid -> fluid.isSourceOfType(WATER))`.
fn is_water_source(level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
    plank_data::physics::state(level.block(pos))
        .is_some_and(|state| state.fluid == plank_data::physics::Fluid::Water && state.fluid_source)
}

/// `isFluidAtPosition(pos, fluid -> fluid.is(FluidTags.WATER))`.
fn is_water(level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
    level.fluid(pos).is_water()
}

/// `state.setValue(WATERLOGGED, value)` when the block has the property.
fn waterlogged(state: u16, value: bool) -> u16 {
    if property(state, "waterlogged").is_some() {
        with_property(state, "waterlogged", if value { "true" } else { "false" })
    } else {
        state
    }
}

/// `LeavesBlock.getOptionalDistanceAt`.
fn optional_distance(state: u16) -> Option<i32> {
    if prevents_leaf_decay(state) {
        return Some(0);
    }
    if plank_game::blocks::families::family(state) == plank_game::blocks::families::Family::Leaves {
        return property(state, "distance").and_then(|value| value.parse().ok());
    }
    None
}

// --- Feature sizes ------------------------------------------------------------------------

/// `FeatureSize`.
#[derive(Debug, Clone)]
enum FeatureSize {
    TwoLayers {
        limit: i32,
        lower: i32,
        upper: i32,
        min_clipped: Option<i32>,
    },
    ThreeLayers {
        limit: i32,
        upper_limit: i32,
        lower: i32,
        middle: i32,
        upper: i32,
        min_clipped: Option<i32>,
    },
}

impl FeatureSize {
    fn decode(value: Obj<'_>) -> Result<Self, FeatureError> {
        let min_clipped = value.opt_int("min_clipped_height")?;
        Ok(match value.kind()? {
            "two_layers_feature_size" => Self::TwoLayers {
                limit: value.int_or("limit", 1)?,
                lower: value.int_or("lower_size", 0)?,
                upper: value.int_or("upper_size", 1)?,
                min_clipped,
            },
            "three_layers_feature_size" => Self::ThreeLayers {
                limit: value.int_or("limit", 1)?,
                upper_limit: value.int_or("upper_limit", 1)?,
                lower: value.int_or("lower_size", 0)?,
                middle: value.int_or("middle_size", 1)?,
                upper: value.int_or("upper_size", 1)?,
                min_clipped,
            },
            other => return Err(invalid(format!("unknown feature size '{other}'"))),
        })
    }

    fn min_clipped(&self) -> Option<i32> {
        match self {
            Self::TwoLayers { min_clipped, .. } | Self::ThreeLayers { min_clipped, .. } => {
                *min_clipped
            }
        }
    }

    fn size_at(&self, tree_height: i32, yo: i32) -> i32 {
        match *self {
            Self::TwoLayers {
                limit,
                lower,
                upper,
                ..
            } => {
                if yo < limit {
                    lower
                } else {
                    upper
                }
            }
            Self::ThreeLayers {
                limit,
                upper_limit,
                lower,
                middle,
                upper,
                ..
            } => {
                if yo < limit {
                    lower
                } else if yo >= tree_height - upper_limit {
                    upper
                } else {
                    middle
                }
            }
        }
    }
}

// --- The tree feature ---------------------------------------------------------------------

/// The four position sets of `TreeFeature.place` and their setters (each records the position
/// and writes the state with flags 19).
#[derive(Debug, Default)]
struct TreeSets {
    roots: JavaHashSet,
    trunks: JavaHashSet,
    foliage: JavaHashSet,
    decorations: JavaHashSet,
}

impl TreeSets {
    fn set_root(&mut self, level: &mut FeatureLevel<'_>, pos: BlockPos, state: u16) {
        self.roots.insert(pos);
        level.set_block(pos, state, TREE_FLAGS);
    }

    fn set_trunk(&mut self, level: &mut FeatureLevel<'_>, pos: BlockPos, state: u16) {
        self.trunks.insert(pos);
        level.set_block(pos, state, TREE_FLAGS);
    }

    fn set_foliage(&mut self, level: &mut FeatureLevel<'_>, pos: BlockPos, state: u16) {
        self.foliage.insert(pos);
        level.set_block(pos, state, TREE_FLAGS);
    }
}

/// `TreeFeature`.
#[derive(Debug)]
pub struct Tree {
    trunk_provider: BlockStateProvider,
    trunk_placer: TrunkPlacer,
    foliage_provider: BlockStateProvider,
    foliage_placer: FoliagePlacer,
    root_placer: Option<RootPlacer>,
    minimum_size: FeatureSize,
    decorators: Vec<Decorator>,
    ignore_vines: bool,
    below_trunk_provider: BlockStateProvider,
}

impl Tree {
    fn decode(value: &Value, resolver: &mut Resolver<'_>) -> Result<Self, FeatureError> {
        let obj = Obj::of(value)?;
        let root_placer = match obj.0.get("root_placer") {
            Some(value) => Some(RootPlacer::decode(Obj::of(value)?)?),
            None => None,
        };
        Ok(Self {
            trunk_provider: obj.provider("trunk_provider")?,
            trunk_placer: TrunkPlacer::decode(obj.obj("trunk_placer")?)?,
            foliage_provider: obj.provider("foliage_provider")?,
            foliage_placer: FoliagePlacer::decode(obj.obj("foliage_placer")?)?,
            root_placer,
            minimum_size: FeatureSize::decode(obj.obj("minimum_size")?)?,
            decorators: Decorator::decode_list(obj.get("decorators")?, resolver)?,
            ignore_vines: obj.bool_or("ignore_vines", false),
            below_trunk_provider: obj.provider("below_trunk_provider")?,
        })
    }

    /// `TreeFeature.doPlace`.
    fn do_place(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
        sets: &mut TreeSets,
    ) -> bool {
        let tree_height = self.trunk_placer.tree_height(random);
        let foliage_height = self.foliage_placer.foliage_height(random, tree_height);
        let trunk_height = tree_height - foliage_height;
        let leaf_radius = self.foliage_placer.foliage_radius(random, trunk_height);
        let trunk_origin = match &self.root_placer {
            Some(root) => root.trunk_origin(origin, random),
            None => origin,
        };
        let min_y = origin.y.min(trunk_origin.y);
        let max_y = origin.y.max(trunk_origin.y) + tree_height + 1;
        if min_y < level.min_y() + 1 || max_y > level.max_y() {
            return false;
        }
        let clipped = self.max_free_tree_height(level, tree_height, trunk_origin);
        let fits = clipped >= tree_height
            || self
                .minimum_size
                .min_clipped()
                .is_some_and(|minimum| clipped >= minimum);
        if !fits {
            return false;
        }
        if let Some(root) = &self.root_placer
            && !root.place_roots(level, sets, random, origin, trunk_origin)
        {
            return false;
        }
        let attachments =
            self.trunk_placer
                .place_trunk(level, sets, random, clipped, trunk_origin, self);
        for attachment in &attachments {
            self.foliage_placer.create_foliage(
                level,
                sets,
                random,
                self,
                clipped,
                attachment,
                foliage_height,
                leaf_radius,
            );
        }
        true
    }

    /// `TreeFeature.getMaxFreeTreeHeight`.
    fn max_free_tree_height(
        &self,
        level: &FeatureLevel<'_>,
        max_height: i32,
        pos: BlockPos,
    ) -> i32 {
        for y in 0..=max_height + 1 {
            let r = self.minimum_size.size_at(max_height, y);
            for x in -r..=r {
                for z in -r..=r {
                    let at = off(pos, x, y, z);
                    if !self.trunk_placer.is_free(level, at)
                        || (!self.ignore_vines && block_is(level.block(at), "minecraft:vine"))
                    {
                        return y - 2;
                    }
                }
            }
        }
        max_height
    }
}

impl Placer for Tree {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let mut sets = TreeSets::default();
        let result = self.do_place(context.level, random, origin, &mut sets);
        if !result || (sets.trunks.is_empty() && sets.foliage.is_empty()) {
            return false;
        }
        if !self.decorators.is_empty() {
            let mut decoration = DecoratorContext::new(
                &sets.trunks,
                &sets.foliage,
                &sets.roots,
                DecorationSink::Tracked(&mut sets.decorations),
            );
            for decorator in &self.decorators {
                decorator.place(context, random, &mut decoration);
            }
        }
        let Some(bounds) = Bounds::encapsulating(
            [&sets.roots, &sets.trunks, &sets.foliage, &sets.decorations]
                .iter()
                .flat_map(|set| set.to_vec()),
        ) else {
            return false;
        };
        let mut shape = update_leaves(context.level, &bounds, &sets);
        // 26.4 also fills the foliage positions into the shape after the distance pass.
        if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
            for pos in sets.foliage.to_vec() {
                let (x, y, z) = local(&bounds, pos);
                if !shape.is_full(x, y, z) {
                    shape.fill(x, y, z);
                }
            }
        }
        shape::update_shape_at_edge(context.level, &shape, &bounds);
        true
    }
}

/// `BoundingBox` of the touched positions.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    min: BlockPos,
    max: BlockPos,
}

impl Bounds {
    fn encapsulating(positions: impl Iterator<Item = BlockPos>) -> Option<Self> {
        let mut bounds: Option<Self> = None;
        for pos in positions {
            bounds = Some(match bounds {
                None => Self { min: pos, max: pos },
                Some(b) => Self {
                    min: BlockPos::new(b.min.x.min(pos.x), b.min.y.min(pos.y), b.min.z.min(pos.z)),
                    max: BlockPos::new(b.max.x.max(pos.x), b.max.y.max(pos.y), b.max.z.max(pos.z)),
                },
            });
        }
        bounds
    }

    const fn inside(&self, pos: BlockPos) -> bool {
        pos.x >= self.min.x
            && pos.x <= self.max.x
            && pos.y >= self.min.y
            && pos.y <= self.max.y
            && pos.z >= self.min.z
            && pos.z <= self.max.z
    }

    fn size(&self) -> (usize, usize, usize) {
        let span = |a: i32, b: i32| usize::try_from(b - a + 1).unwrap_or(0);
        (
            span(self.min.x, self.max.x),
            span(self.min.y, self.max.y),
            span(self.min.z, self.max.z),
        )
    }
}

/// `BitSetDiscreteVoxelShape` over the bounds.
#[derive(Debug, Clone)]
struct Voxels {
    size: (usize, usize, usize),
    bits: Vec<bool>,
}

impl Voxels {
    fn new(size: (usize, usize, usize)) -> Self {
        Self {
            size,
            bits: vec![false; size.0 * size.1 * size.2],
        }
    }

    fn index(&self, x: usize, y: usize, z: usize) -> usize {
        (x * self.size.1 + y) * self.size.2 + z
    }

    fn fill(&mut self, x: usize, y: usize, z: usize) {
        let index = self.index(x, y, z);
        self.bits[index] = true;
    }

    fn is_full(&self, x: usize, y: usize, z: usize) -> bool {
        x < self.size.0 && y < self.size.1 && z < self.size.2 && self.bits[self.index(x, y, z)]
    }
}

fn local(bounds: &Bounds, pos: BlockPos) -> (usize, usize, usize) {
    (
        usize::try_from(pos.x - bounds.min.x).unwrap_or(0),
        usize::try_from(pos.y - bounds.min.y).unwrap_or(0),
        usize::try_from(pos.z - bounds.min.z).unwrap_or(0),
    )
}

/// `TreeFeature.updateLeaves` in the running version: 26.3 keeps its bucket walk, 26.4
/// uses the rewritten breadth-first pass.
fn update_leaves(level: &mut FeatureLevel<'_>, bounds: &Bounds, sets: &TreeSets) -> Voxels {
    match plank_data::game_data::current() {
        plank_data::GameVersion::V26_3 => update_leaves_26_3(level, bounds, sets),
        plank_data::GameVersion::V26_4 => update_leaves_26_4(level, bounds, sets),
    }
}

/// Seeds the shape with the decoration and root cells inside the bounds, decorations first.
fn seed_shape_with_decorations_and_roots(shape: &mut Voxels, bounds: &Bounds, sets: &TreeSets) {
    for cell in sets
        .decorations
        .to_vec()
        .into_iter()
        .chain(sets.roots.to_vec())
    {
        if bounds.inside(cell) {
            let (cell_x, cell_y, cell_z) = local(bounds, cell);
            shape.fill(cell_x, cell_y, cell_z);
        }
    }
}

/// Offers one neighbour cell back to the distance walk: inside the bounds, not already in
/// the shape, and carrying a leaf distance, it rejoins at the nearer of that distance and
/// the layer after the current one, unless that lands past the last bucket. Returns the
/// bucket it joined.
fn queue_nearby_leaf(
    level: &FeatureLevel<'_>,
    bounds: &Bounds,
    shape: &Voxels,
    pending_by_distance: &mut [JavaHashSet],
    current_distance: usize,
    neighbour: BlockPos,
) -> Option<usize> {
    if !bounds.inside(neighbour) {
        return None;
    }
    let (near_x, near_y, near_z) = local(bounds, neighbour);
    if shape.is_full(near_x, near_y, near_z) {
        return None;
    }
    let recorded = optional_distance(level.block(neighbour))?;
    let joining_distance = usize::try_from(recorded)
        .unwrap_or(7)
        .min(current_distance + 1);
    if joining_distance < 7 {
        pending_by_distance[joining_distance].insert(neighbour);
        Some(joining_distance)
    } else {
        None
    }
}

/// The 26.3 `TreeFeature.updateLeaves`: buckets by distance, walking the lowest bucket first.
fn update_leaves_26_3(level: &mut FeatureLevel<'_>, bounds: &Bounds, sets: &TreeSets) -> Voxels {
    let mut leaf_shape = Voxels::new(bounds.size());
    seed_shape_with_decorations_and_roots(&mut leaf_shape, bounds, sets);
    let mut pending_by_distance: Vec<JavaHashSet> = (0..7).map(|_| JavaHashSet::new()).collect();
    for trunk_cell in sets.trunks.to_vec() {
        pending_by_distance[0].insert(trunk_cell);
    }
    let mut lowest_pending = 0usize;
    loop {
        while lowest_pending >= 7 || !pending_by_distance[lowest_pending].is_empty() {
            if lowest_pending >= 7 {
                return leaf_shape;
            }
            let Some(cell) = pending_by_distance[lowest_pending].pop_first() else {
                break;
            };
            if !bounds.inside(cell) {
                continue;
            }
            if lowest_pending != 0 {
                let state = level.block(cell);
                let distance_text = lowest_pending.to_string();
                level.set_block(
                    cell,
                    with_property(state, "distance", &distance_text),
                    TREE_FLAGS,
                );
            }
            let (cell_x, cell_y, cell_z) = local(bounds, cell);
            leaf_shape.fill(cell_x, cell_y, cell_z);
            for direction in ALL {
                let side_cell = rel(cell, direction, 1);
                if let Some(joining_distance) = queue_nearby_leaf(
                    level,
                    bounds,
                    &leaf_shape,
                    &mut pending_by_distance,
                    lowest_pending,
                    side_cell,
                ) {
                    lowest_pending = lowest_pending.min(joining_distance);
                }
            }
        }
        lowest_pending += 1;
    }
}

/// The 26.4 `TreeFeature.updateLeaves`: breadth-first layers; it only writes a leaf block
/// that already has a distance property at least as large as the layer's, then queues it for
/// the next layer while the distance stays below seven. Logs, roots, decorations and foliage
/// are part of the shape from the start (foliage is filled by the caller).
fn update_leaves_26_4(level: &mut FeatureLevel<'_>, bounds: &Bounds, sets: &TreeSets) -> Voxels {
    let mut shape = Voxels::new(bounds.size());
    for pos in sets
        .decorations
        .to_vec()
        .into_iter()
        .chain(sets.roots.to_vec())
        .chain(sets.trunks.to_vec())
    {
        if bounds.inside(pos) {
            let (x, y, z) = local(bounds, pos);
            shape.fill(x, y, z);
        }
    }
    let mut current: Vec<BlockPos> = sets.trunks.to_vec();
    let mut next: Vec<BlockPos> = Vec::new();
    let mut distance = 0i32;
    while !current.is_empty() || !next.is_empty() {
        if current.is_empty() {
            current.append(&mut next);
            distance += 1;
        }
        let Some(pos) = current.pop() else {
            break;
        };
        let neighbor_distance = distance + 1;
        for direction in ALL {
            let neighbor = rel(pos, direction, 1);
            if !bounds.inside(neighbor) {
                continue;
            }
            let (nx, ny, nz) = local(bounds, neighbor);
            if shape.is_full(nx, ny, nz) {
                continue;
            }
            let state = level.block(neighbor);
            let Some(existing) = optional_distance(state) else {
                continue;
            };
            if existing >= neighbor_distance {
                let text = neighbor_distance.to_string();
                level.set_block(
                    neighbor,
                    with_property(state, "distance", &text),
                    TREE_FLAGS,
                );
                shape.fill(nx, ny, nz);
                if neighbor_distance + 1 < 7 {
                    next.push(neighbor);
                }
            }
        }
    }
    shape
}

// --- The fallen tree feature --------------------------------------------------------------

/// `FallenTreeFeature`.
#[derive(Debug)]
pub struct FallenTree {
    trunk_provider: BlockStateProvider,
    log_length: IntProvider,
    stump_decorators: Vec<Decorator>,
    log_decorators: Vec<Decorator>,
}

impl FallenTree {
    fn decode(value: &Value, resolver: &mut Resolver<'_>) -> Result<Self, FeatureError> {
        let obj = Obj::of(value)?;
        Ok(Self {
            trunk_provider: obj.provider("trunk_provider")?,
            log_length: obj.int_provider("log_length")?,
            stump_decorators: Decorator::decode_list(obj.get("stump_decorators")?, resolver)?,
            log_decorators: Decorator::decode_list(obj.get("log_decorators")?, resolver)?,
        })
    }

    fn place_log_block(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        pos: BlockPos,
        axis: Option<&str>,
    ) -> BlockPos {
        let mut state = self.trunk_provider.state(level, random, pos);
        if let Some(axis) = axis {
            state = with_property(state, "axis", axis);
        }
        level.set_block(pos, state, UPDATE_ALL);
        super::underground::mark_above_for_post_processing(level, pos);
        pos
    }

    fn decorate(
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        logs: &JavaHashSet,
        decorators: &[Decorator],
    ) {
        if decorators.is_empty() {
            return;
        }
        let empty = JavaHashSet::new();
        let mut decoration = DecoratorContext::new(logs, &empty, &empty, DecorationSink::Plain);
        for decorator in decorators {
            decorator.place(context, random, &mut decoration);
        }
    }

    fn is_over_solid_ground(level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
        plank_data::physics::state(level.block(off(pos, 0, -1, 0))).is_some_and(|state| {
            state.is_face_sturdy(Direction::Up, plank_data::physics::SupportType::Full)
        })
    }
}

impl Placer for FallenTree {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let stump = self.place_log_block(context.level, random, origin, None);
        let mut stump_set = JavaHashSet::new();
        stump_set.insert(stump);
        Self::decorate(context, random, &stump_set, &self.stump_decorators);
        let direction = random_horizontal(random);
        let log_length = self.log_length.sample(random) - 2;
        let distance = 2 + random.next_int_bounded(2);
        let mut start = rel(origin, direction, distance);
        // setGroundHeightForFallenLogStartPos
        start = off(start, 0, 1, 0);
        for _ in 0..6 {
            if valid_tree_pos(context.level, start)
                && Self::is_over_solid_ground(context.level, start)
            {
                break;
            }
            start = off(start, 0, -1, 0);
        }
        // canPlaceEntireFallenLog
        let mut gap = 0;
        let mut cursor = start;
        for _ in 0..log_length {
            if !valid_tree_pos(context.level, cursor) {
                return true;
            }
            if Self::is_over_solid_ground(context.level, cursor) {
                gap = 0;
            } else {
                gap += 1;
                if gap > 2 {
                    return true;
                }
            }
            cursor = rel(cursor, direction, 1);
        }
        let mut logs = JavaHashSet::new();
        let mut cursor = start;
        for _ in 0..log_length {
            logs.insert(self.place_log_block(
                context.level,
                random,
                cursor,
                Some(axis_name(direction)),
            ));
            cursor = rel(cursor, direction, 1);
        }
        Self::decorate(context, random, &logs, &self.log_decorators);
        true
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;
    use crate::feature::level::ProtoChunk;
    use plank_data::{GameVersion, game_data};
    use plank_types::ChunkPos;
    use plank_world::Chunk;
    use rustc_hash::FxHashMap;

    /// Roots are waterlogged in any water (the fluid tag), leaves in a source only.
    #[test]
    fn roots_take_flowing_water_and_leaves_a_source() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            game_data::with_version(version, || {
                let dimension =
                    plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
                let chunk = ChunkPos::new(0, 0);
                let mut chunks = FxHashMap::default();
                chunks.insert(chunk, ProtoChunk::new(Chunk::empty(chunk, dimension, 0)));
                let fallback = |_: i32, _: i32, _: i32| 0;
                let mut level = FeatureLevel::new(&mut chunks, chunk, 1, 63, &fallback);
                let pos = BlockPos::new(8, 0, 8);
                for (amount, source) in [("0", true), ("1", false)] {
                    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
                    level.set_block(pos, with_property(water, "level", amount), TREE_FLAGS);
                    assert!(is_water(&level, pos), "{version}: level {amount}");
                    assert_eq!(is_water_source(&level, pos), source, "{version}: {amount}");
                }
            });
        }
    }

    /// Two leaves at distance 1 in a row beside the trunk: the 26.3 bucket walk queues the
    /// second at distance 1 (min of its own and the next layer) and marks it in the shape,
    /// while the 26.4 pass needs its distance to be at least the next layer (2) and drops it.
    #[test]
    fn leaf_distance_pass_is_version_gated() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (version, expected) in [(GameVersion::V26_3, true), (GameVersion::V26_4, false)] {
            game_data::with_version(version, || {
                let dimension =
                    plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
                let pos = ChunkPos::new(0, 0);
                let mut chunks = FxHashMap::default();
                chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, 0)));
                let fallback = |_: i32, _: i32, _: i32| 0;
                let mut level = FeatureLevel::new(&mut chunks, pos, 1, 63, &fallback);
                let log = plank_data::blocks::default_state("minecraft:oak_log").unwrap();
                let leaves = with_property(
                    plank_data::blocks::default_state("minecraft:oak_leaves").unwrap(),
                    "distance",
                    "1",
                );
                level.set_block(BlockPos::new(0, 0, 0), log, TREE_FLAGS);
                level.set_block(BlockPos::new(1, 0, 0), leaves, TREE_FLAGS);
                level.set_block(BlockPos::new(2, 0, 0), leaves, TREE_FLAGS);
                let mut sets = TreeSets {
                    roots: JavaHashSet::new(),
                    trunks: JavaHashSet::new(),
                    foliage: JavaHashSet::new(),
                    decorations: JavaHashSet::new(),
                };
                sets.trunks.insert(BlockPos::new(0, 0, 0));
                let bounds = Bounds {
                    min: BlockPos::new(-2, -2, -2),
                    max: BlockPos::new(2, 2, 2),
                };
                let shape = update_leaves(&mut level, &bounds, &sets);
                assert!(shape.is_full(3, 2, 2), "{version}: the first leaf");
                assert_eq!(
                    shape.is_full(4, 2, 2),
                    expected,
                    "{version}: the second leaf"
                );
            });
        }
    }
}
