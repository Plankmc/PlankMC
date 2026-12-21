//! Nether configured features (M12 rest, package F1): glowstone and wart spreads
//! (`random_neighbor_spread`), the soul sand valley's basalt pillars (`single_block_pillar`
//! capped by a `projected_random_patchy_square`), and the basalt deltas' `delta_feature`,
//! basalt columns (`stepped_column_cluster`) and `netherrack_replace_blobs`.
//!
//! [`ManhattanBox`] (vanilla `BlockPos.withinBoxByManhattanDistance`) is shared with the end
//! features.

use std::sync::Arc;

use serde_json::{Map, Value};

use plank_data::blocks;
use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::blockset::BlockSet;
use super::config::FeatureKind;
use super::level::{FeatureLevel, UPDATE_ALL, UPDATE_CLIENTS, offset, step};
use super::predicate::BlockPredicate;
use super::provider::{BlockStateProvider, IntProvider, block_state};
use super::{FeatureContext, FeatureError, PlacedFeature, Placer, Resolver, invalid};
use crate::random::Random;

/// Decodes the feature types of this family; `None` for other types.
pub(super) fn decode(
    kind: FeatureKind,
    value: &Value,
    resolver: &mut Resolver<'_>,
) -> Result<Option<Arc<dyn Placer>>, FeatureError> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid("feature must be an object"))?;
    let placer: Arc<dyn Placer> = match kind {
        FeatureKind::RandomNeighborSpread => Arc::new(RandomNeighborSpread::decode(object)?),
        FeatureKind::SingleBlockPillar => Arc::new(SingleBlockPillar::decode(object, resolver)?),
        FeatureKind::ProjectedRandomPatchySquare => {
            Arc::new(ProjectedRandomPatchySquare::decode(object)?)
        }
        FeatureKind::Delta => Arc::new(Delta::decode(object)?),
        FeatureKind::SteppedColumnCluster => Arc::new(SteppedColumnCluster::decode(object)?),
        FeatureKind::NetherrackReplaceBlobs => Arc::new(ReplaceBlobs::decode(object)?),
        _ => return Ok(None),
    };
    Ok(Some(placer))
}

// --- Decoding helpers (shared with `end`) ---------------------------------------------------

pub(super) fn field<'v>(
    object: &'v Map<String, Value>,
    name: &str,
) -> Result<&'v Value, FeatureError> {
    object
        .get(name)
        .ok_or_else(|| invalid(format!("missing feature field '{name}'")))
}

/// Decodes the block state provider field `name`.
fn state_provider(
    object: &Map<String, Value>,
    name: &str,
) -> Result<BlockStateProvider, FeatureError> {
    BlockStateProvider::decode(field(object, name)?).map_err(|error| invalid(error.to_string()))
}

/// Decodes the int provider field `name`.
fn int_provider(object: &Map<String, Value>, name: &str) -> Result<IntProvider, FeatureError> {
    IntProvider::decode(field(object, name)?).map_err(|error| invalid(error.to_string()))
}

/// Decodes the block predicate field `name`.
fn predicate(object: &Map<String, Value>, name: &str) -> Result<BlockPredicate, FeatureError> {
    BlockPredicate::decode(field(object, name)?).map_err(|error| invalid(error.to_string()))
}

/// Decodes the block set field `name`.
fn block_set(object: &Map<String, Value>, name: &str) -> Result<BlockSet, FeatureError> {
    BlockSet::decode(field(object, name)?).map_err(|error| invalid(error.to_string()))
}

/// Decodes the single block state field `name`.
fn state_field(object: &Map<String, Value>, name: &str) -> Result<u16, FeatureError> {
    block_state(field(object, name)?)
        .ok_or_else(|| invalid(format!("feature field '{name}' must be a block state")))
}

/// Whether `a` and `b` are states of the same block (`BlockState.is(Block)`).
pub(super) fn same_block(a: u16, b: u16) -> bool {
    match (blocks::block_of_state(a), blocks::block_of_state(b)) {
        (Some(a), Some(b)) => a.name == b.name,
        _ => a == b,
    }
}

/// The block name of `state`.
pub(super) fn block_name(state: u16) -> &'static str {
    blocks::block_of_state(state).map_or("", |block| block.name)
}

/// The default state of a block, by name.
pub(super) fn default_state(name: &str) -> u16 {
    blocks::default_state(name).unwrap_or(0)
}

/// Manhattan distance between two positions (`Vec3i.distManhattan`).
pub(super) const fn manhattan(a: BlockPos, b: BlockPos) -> i32 {
    (a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs()
}

// --- Iteration orders -------------------------------------------------------------------------

/// `BlockPos.withinBoxByManhattanDistance`: every position of the box `origin ± reach` in
/// rings of growing Manhattan distance. Each ring walks X from negative to positive, then Y,
/// and yields the positive Z offset before its mirror.
#[derive(Debug, Clone)]
pub(super) struct ManhattanBox {
    origin: BlockPos,
    reach: (i32, i32, i32),
    max_depth: i32,
    depth: i32,
    max_x: i32,
    max_y: i32,
    x: i32,
    y: i32,
    mirror: Option<BlockPos>,
    done: bool,
}

impl ManhattanBox {
    pub(super) const fn new(origin: BlockPos, reach_x: i32, reach_y: i32, reach_z: i32) -> Self {
        Self {
            origin,
            reach: (reach_x, reach_y, reach_z),
            max_depth: reach_x + reach_y + reach_z,
            depth: 0,
            max_x: 0,
            max_y: 0,
            x: 0,
            y: 0,
            mirror: None,
            done: false,
        }
    }
}

impl Iterator for ManhattanBox {
    type Item = BlockPos;

    fn next(&mut self) -> Option<BlockPos> {
        if let Some(mirror) = self.mirror.take() {
            return Some(mirror);
        }
        if self.done {
            return None;
        }
        loop {
            if self.y > self.max_y {
                self.x += 1;
                if self.x > self.max_x {
                    self.depth += 1;
                    if self.depth > self.max_depth {
                        self.done = true;
                        return None;
                    }
                    self.max_x = self.reach.0.min(self.depth);
                    self.x = -self.max_x;
                }
                self.max_y = self.reach.1.min(self.depth - self.x.abs());
                self.y = -self.max_y;
            }
            let (x, y) = (self.x, self.y);
            let z = self.depth - x.abs() - y.abs();
            self.y += 1;
            if z <= self.reach.2 {
                if z != 0 {
                    self.mirror = Some(offset(self.origin, x, y, -z));
                }
                return Some(offset(self.origin, x, y, z));
            }
        }
    }
}

/// `BlockPos.betweenClosed(min, max)`: X fastest, then Y, then Z.
pub(super) fn between_closed(min: BlockPos, max: BlockPos) -> impl Iterator<Item = BlockPos> {
    (min.z..=max.z).flat_map(move |z| {
        (min.y..=max.y).flat_map(move |y| (min.x..=max.x).map(move |x| BlockPos::new(x, y, z)))
    })
}

// --- random_neighbor_spread -----------------------------------------------------------------

/// `random_neighbor_spread`: sets the origin, then tries random offsets and sets each air (or
/// otherwise replaceable) spot that touches exactly one accepted neighbour.
#[derive(Debug)]
struct RandomNeighborSpread {
    block: BlockStateProvider,
    accepted_neighbors: BlockSet,
    can_replace: BlockPredicate,
    attempts: IntProvider,
    xz_offset: IntProvider,
    y_offset: IntProvider,
}

impl RandomNeighborSpread {
    /// Decodes the spread's block, accepted neighbours, replacement test and offset providers.
    fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        Ok(Self {
            block: state_provider(object, "block")?,
            accepted_neighbors: block_set(object, "accepted_neighbors")?,
            can_replace: predicate(object, "can_replace")?,
            attempts: int_provider(object, "attempts")?,
            xz_offset: int_provider(object, "xz_offset")?,
            y_offset: int_provider(object, "y_offset")?,
        })
    }
}

impl Placer for RandomNeighborSpread {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        let state = self.block.state(level, random, origin);
        level.set_block(origin, state, UPDATE_CLIENTS);
        let attempts = self.attempts.sample(random);
        for _ in 0..attempts {
            let dx = self.xz_offset.sample(random);
            let dy = self.y_offset.sample(random);
            let dz = self.xz_offset.sample(random);
            let pos = offset(origin, dx, dy, dz);
            if !self.can_replace.test(level, pos) {
                continue;
            }
            let mut neighbours = 0;
            for direction in Direction::ALL {
                if self
                    .accepted_neighbors
                    .contains(level.block(step(pos, direction)))
                {
                    neighbours += 1;
                }
                if neighbours > 1 {
                    break;
                }
            }
            if neighbours == 1 {
                let state = self.block.state(level, random, pos);
                level.set_block(pos, state, UPDATE_CLIENTS);
            }
        }
        true
    }
}

// --- single_block_pillar ----------------------------------------------------------------------

/// `single_block_pillar`: a column grown up or down while the predicate holds and a chance
/// roll succeeds, then an optional placed feature at its last block.
#[derive(Debug)]
struct SingleBlockPillar {
    block: BlockStateProvider,
    can_replace: Option<BlockPredicate>,
    direction: Direction,
    chance_to_continue: f32,
    cap_feature: Option<Arc<PlacedFeature>>,
}

impl SingleBlockPillar {
    /// Decodes the pillar's block, direction, optional replacement test, continue chance and
    /// cap feature.
    fn decode(
        object: &Map<String, Value>,
        resolver: &mut Resolver<'_>,
    ) -> Result<Self, FeatureError> {
        let direction = match field(object, "direction")?.as_str() {
            Some("up") => Direction::Up,
            Some("down") => Direction::Down,
            _ => return Err(invalid("single_block_pillar direction must be up or down")),
        };
        let can_replace = if object.contains_key("can_replace") {
            Some(predicate(object, "can_replace")?)
        } else {
            None
        };
        #[allow(clippy::cast_possible_truncation)] // a Java `float` field
        let chance_to_continue = match object.get("chance_to_continue") {
            None => 1.0,
            Some(value) => value
                .as_f64()
                .ok_or_else(|| invalid("chance_to_continue must be a number"))?
                as f32,
        };
        let cap_feature = match object.get("cap_feature") {
            None => None,
            Some(value) => Some(resolver.placed(value)?),
        };
        Ok(Self {
            block: state_provider(object, "block")?,
            can_replace,
            direction,
            chance_to_continue,
            cap_feature,
        })
    }
}

impl SingleBlockPillar {
    /// Whether the pillar may grow into one cell. Draw order matters: the
    /// continue float is drawn only when the cell is replaceable, before the
    /// build-height test.
    fn pillar_may_grow_into(
        &self,
        level: &FeatureLevel<'_>,
        random: &mut Random,
        cell: BlockPos,
    ) -> bool {
        let replaceable = self
            .can_replace
            .as_ref()
            .is_none_or(|predicate| predicate.test(level, cell));
        replaceable
            && random.next_float() < self.chance_to_continue
            && !level.is_outside_build_height(cell.y)
    }

    /// Grows the column from the origin while each next cell accepts it and
    /// returns the first cell it refused (or the cell past the last grown one).
    fn grow_the_pillar(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> BlockPos {
        let mut cursor = origin;
        while self.pillar_may_grow_into(level, random, cursor) {
            let state = self.block.state(level, random, cursor);
            level.set_block(cursor, state, UPDATE_CLIENTS);
            cursor = step(cursor, self.direction);
        }
        cursor
    }

    /// Places the optional cap feature one cell back from where growth stopped.
    fn place_cap_at_the_head(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        stopped_at: BlockPos,
    ) {
        if let Some(cap) = &self.cap_feature {
            let head = step(stopped_at, self.direction.opposite());
            cap.place(context, random, head);
        }
    }
}

impl Placer for SingleBlockPillar {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let stopped_at = self.grow_the_pillar(context.level, random, origin);
        self.place_cap_at_the_head(context, random, stopped_at);
        true
    }
}

// --- projected_random_patchy_square -------------------------------------------------------------

/// `projected_random_patchy_square`: a square whose corners are thinned out at random; each
/// kept column drops through the `project_through` blocks below it (up to a limit) before
/// the provider's state is set there.
#[derive(Debug)]
struct ProjectedRandomPatchySquare {
    block: BlockStateProvider,
    project_through: BlockPredicate,
    size: IntProvider,
    max_projection_height: i32,
}

impl ProjectedRandomPatchySquare {
    /// Decodes the square's block, projection test, size and projection limit.
    fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        let max_projection_height = field(object, "max_projection_height")?
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .filter(|value| *value >= 0)
            .ok_or_else(|| invalid("max_projection_height must be a non-negative integer"))?;
        Ok(Self {
            block: state_provider(object, "block")?,
            project_through: predicate(object, "project_through")?,
            size: int_provider(object, "size")?,
            max_projection_height,
        })
    }
}

impl ProjectedRandomPatchySquare {
    /// The thinning roll for one square cell. Draw order matters: one bounded
    /// draw per cell, taken before the cell is kept or skipped.
    fn cell_survives_the_thinning(
        random: &mut Random,
        roll_bound: i32,
        corner_weight: i32,
    ) -> bool {
        random.next_int_bounded(roll_bound) < roll_bound - corner_weight
    }

    /// Drops a start cell through the open cells below it, at most the
    /// projection limit of cells (and at least one when the cell below is open).
    fn landing_cell_below(&self, level: &FeatureLevel<'_>, start: BlockPos) -> BlockPos {
        let mut landing = start;
        for _ in 0..self.max_projection_height.max(1) {
            if !self.project_through.test(level, offset(landing, 0, -1, 0)) {
                break;
            }
            landing = offset(landing, 0, -1, 0);
        }
        landing
    }

    /// Projects one kept cell and sets the provider state at its landing cell.
    fn stamp_one_projected_cell(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
        east: i32,
        south: i32,
    ) {
        let landing = self.landing_cell_below(level, offset(origin, east, 0, south));
        if let Some(state) = self.block.optional_state(level, random, landing) {
            level.set_block(landing, state, UPDATE_CLIENTS);
        }
    }

    /// Scans the square in row order, thinning corner cells out by weight.
    fn scan_the_patchy_square(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
    ) {
        let span = self.size.sample(random);
        let roll_bound = span.wrapping_mul(span).wrapping_add(1);
        let cells = (-span..=span).flat_map(|east| (-span..=span).map(move |south| (east, south)));
        for (east, south) in cells {
            let corner_weight = east.abs() * south.abs();
            if !Self::cell_survives_the_thinning(random, roll_bound, corner_weight) {
                continue;
            }
            self.stamp_one_projected_cell(level, random, origin, east, south);
        }
    }
}

impl Placer for ProjectedRandomPatchySquare {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        self.scan_the_patchy_square(level, random, origin);
        true
    }
}

// --- delta_feature ------------------------------------------------------------------------------

/// Blocks a delta never replaces (`DeltaFeature.CANNOT_REPLACE`).
const DELTA_CANNOT_REPLACE: [&str; 7] = [
    "minecraft:bedrock",
    "minecraft:nether_bricks",
    "minecraft:nether_brick_fence",
    "minecraft:nether_brick_stairs",
    "minecraft:nether_wart",
    "minecraft:chest",
    "minecraft:spawner",
];

/// `delta_feature`: a lava pool shaped by Manhattan distance, offset from an optional rim of
/// magma blocks, on spots that are solid on five sides and open above.
#[derive(Debug)]
struct Delta {
    core: u16,
    skirt: u16,
    disc: IntProvider,
    skirt_size: IntProvider,
}

/// How one ring spot of the pool walk ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PoolVisit {
    BeyondCutoff,
    Stamped,
    Missed,
}

impl Delta {
    /// Decodes the delta's core and rim states and its disc and skirt sizes.
    fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        Ok(Self {
            core: state_field(object, "contents")?,
            skirt: state_field(object, "rim")?,
            disc: int_provider(object, "size")?,
            skirt_size: int_provider(object, "rim_size")?,
        })
    }

    /// Whether the spot is free for the delta: not its core or a protected block, solid on
    /// every side and open above.
    fn is_clear(&self, level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
        let state = level.block(pos);
        if same_block(state, self.core) || DELTA_CANNOT_REPLACE.contains(&block_name(state)) {
            return false;
        }
        Direction::ALL.into_iter().all(|direction| {
            let air = blocks::is_air(level.block(step(pos, direction)));
            air == (direction == Direction::Up)
        })
    }

    /// The roll for this pool's skirt: sampled ground-plane offset plus whether a
    /// skirt is grown at all. Draw order matters: the coin first, and only on a hit
    /// the east span and then the south span. The sampled offset shifts the core
    /// even when no skirt grows (a zero span on either axis), so the two are
    /// reported separately.
    fn skirt_roll(&self, random: &mut Random) -> (i32, i32, bool) {
        if random.next_double() >= 0.9 {
            return (0, 0, false);
        }
        let east_span = self.skirt_size.sample(random);
        let south_span = self.skirt_size.sample(random);
        (east_span, south_span, east_span != 0 && south_span != 0)
    }

    /// The pool disc's two spans. Draw order matters: east span first, then south.
    fn disc_spans(&self, random: &mut Random) -> (i32, i32) {
        let east_span = self.disc.sample(random);
        let south_span = self.disc.sample(random);
        (east_span, south_span)
    }

    /// One ring spot's verdict in the pool walk.
    ///
    /// Placement order matters inside a spot: its skirt block lands before its
    /// core block is even considered, and the core's own clearance test reads
    /// the level after that skirt placement.
    fn stamp_spot(
        &self,
        level: &mut FeatureLevel<'_>,
        origin: BlockPos,
        spot: BlockPos,
        skirt: (i32, i32, bool),
        cutoff: i32,
    ) -> PoolVisit {
        if manhattan(spot, origin) > cutoff {
            return PoolVisit::BeyondCutoff;
        }
        if !self.is_clear(level, spot) {
            return PoolVisit::Missed;
        }
        let mut stamped = false;
        if skirt.2 {
            stamped = true;
            level.set_block(spot, self.skirt, UPDATE_ALL);
        }
        let core_spot = offset(spot, skirt.0, 0, skirt.1);
        if self.is_clear(level, core_spot) {
            stamped = true;
            level.set_block(core_spot, self.core, UPDATE_ALL);
        }
        if stamped {
            PoolVisit::Stamped
        } else {
            PoolVisit::Missed
        }
    }

    /// Walks the disc in Manhattan ring order, stopping at the first spot past
    /// the cutoff distance.
    fn stamp_pool(
        &self,
        level: &mut FeatureLevel<'_>,
        origin: BlockPos,
        skirt: (i32, i32, bool),
        spans: (i32, i32),
    ) -> bool {
        let cutoff = spans.0.max(spans.1);
        let mut stamped_any = false;
        let ring = ManhattanBox::new(origin, spans.0, 0, spans.1);
        for spot in ring {
            match self.stamp_spot(level, origin, spot, skirt, cutoff) {
                PoolVisit::BeyondCutoff => break,
                PoolVisit::Stamped => stamped_any = true,
                PoolVisit::Missed => {}
            }
        }
        stamped_any
    }
}

impl Placer for Delta {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        // Draw order matters across the helpers: skirt coin and spans first, then
        // the disc spans, then placement.
        let skirt = self.skirt_roll(random);
        let spans = self.disc_spans(random);
        self.stamp_pool(&mut *context.level, origin, skirt, spans)
    }
}

// --- stepped_column_cluster ---------------------------------------------------------------------

/// `stepped_column_cluster`: the basalt deltas' columns. Random columns around the origin,
/// shorter with distance, each a square of stepped stacks that start on the nearest floor
/// below (or the nearest air above) and grow through the replaceable blocks.
#[derive(Debug)]
struct SteppedColumnCluster {
    block: BlockStateProvider,
    continue_through: BlockPredicate,
    can_replace: BlockPredicate,
    cannot_place_on: BlockSet,
    cluster_reach: IntProvider,
    column_count: IntProvider,
    column_reach: IntProvider,
    height: IntProvider,
}

impl SteppedColumnCluster {
    /// Decodes the cluster's block, through and replacement tests, excluded floor set and
    /// reach providers.
    fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        Ok(Self {
            block: state_provider(object, "block")?,
            continue_through: predicate(object, "continue_through")?,
            can_replace: predicate(object, "can_replace")?,
            cannot_place_on: block_set(object, "cannot_place_on")?,
            cluster_reach: int_provider(object, "cluster_reach")?,
            column_count: int_provider(object, "column_count")?,
            column_reach: int_provider(object, "column_reach")?,
            height: int_provider(object, "height")?,
        })
    }

    /// `canPlaceAt`: replaceable, on a block that is neither air nor excluded.
    fn can_place_at(&self, level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
        if !self.can_replace.test(level, pos) {
            return false;
        }
        let below = level.block(offset(pos, 0, -1, 0));
        !blocks::is_air(below) && !self.cannot_place_on.contains(below)
    }

    /// The first placeable cell at or below `start`, testing at most
    /// `max_steps_down` cells in descending order and never reaching the
    /// bottom bound cell.
    fn descend_to_a_placeable_cell(
        &self,
        level: &FeatureLevel<'_>,
        start: BlockPos,
        max_steps_down: i32,
    ) -> Option<BlockPos> {
        (0..max_steps_down)
            .map(|steps_down| offset(start, 0, -steps_down, 0))
            .take_while(|cell| cell.y > level.min_y() + 1)
            .find(|cell| self.can_place_at(level, *cell))
    }

    /// The first open air cell at or above `start`, testing at most `limit`
    /// cells in ascending order and stopping at an excluded block.
    fn ascend_to_open_air(
        &self,
        level: &FeatureLevel<'_>,
        start: BlockPos,
        limit: i32,
    ) -> Option<BlockPos> {
        for steps_up in 0..limit {
            let cell = offset(start, 0, steps_up, 0);
            if cell.y >= level.max_y() {
                return None;
            }
            let state = level.block(cell);
            if self.cannot_place_on.contains(state) {
                return None;
            }
            if blocks::is_air(state) {
                return Some(cell);
            }
        }
        None
    }

    /// Where one square cell's stack starts: from its surface when the cell
    /// itself is replaceable, otherwise from the open air above it.
    fn stack_start_for_cell(
        &self,
        level: &FeatureLevel<'_>,
        cell: BlockPos,
        step_limit: i32,
    ) -> Option<BlockPos> {
        if self.can_replace.test(level, cell) {
            self.descend_to_a_placeable_cell(level, cell, step_limit)
        } else {
            self.ascend_to_open_air(level, cell, step_limit)
        }
    }

    /// Grows one stack upward from its start. The block state is drawn only
    /// for replaceable cells, the stack steps up through both replaceable and
    /// continuable cells, and stops at the first cell that is neither.
    fn grow_one_stack(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        start: BlockPos,
        allowance: i32,
    ) -> bool {
        let mut cursor = start;
        let mut placed_any = false;
        for _ in 0..=allowance {
            if self.can_replace.test(level, cursor) {
                let state = self.block.state(level, random, cursor);
                level.set_block(cursor, state, UPDATE_ALL);
                cursor = offset(cursor, 0, 1, 0);
                placed_any = true;
            } else if !self.continue_through.test(level, cursor) {
                break;
            } else {
                cursor = offset(cursor, 0, 1, 0);
            }
        }
        placed_any
    }

    /// Raises every stack of one square in scan order, each shorter by half
    /// its Manhattan step from the square origin.
    fn raise_a_stack_square(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
        stack_height: i32,
        reach: i32,
    ) -> bool {
        let mut placed_any = false;
        let low_corner = offset(origin, -reach, 0, -reach);
        let high_corner = offset(origin, reach, 0, reach);
        for cell in between_closed(low_corner, high_corner) {
            let step_limit = manhattan(cell, origin);
            let Some(start) = self.stack_start_for_cell(level, cell, step_limit) else {
                continue;
            };
            let allowance = stack_height - step_limit / 2;
            placed_any |= self.grow_one_stack(level, random, start, allowance);
        }
        placed_any
    }
}

impl Placer for SteppedColumnCluster {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        if !self.can_place_at(level, origin) {
            return false;
        }
        let column_height = self.height.sample(random);
        let cluster_reach = column_height.min(self.cluster_reach.sample(random));
        let count = self.column_count.sample(random);
        let width = 2 * cluster_reach + 1;
        let mut placed = false;
        // `BlockPos.randomBetweenClosed`: each position is drawn just before it is used.
        for _ in 0..count {
            let x = origin.x - cluster_reach + random.next_int_bounded(width);
            let y = origin.y + random.next_int_bounded(1);
            let z = origin.z - cluster_reach + random.next_int_bounded(width);
            let pos = BlockPos::new(x, y, z);
            let blocks_y = column_height - manhattan(pos, origin);
            if blocks_y >= 0 {
                let reach = self.column_reach.sample(random);
                placed |= self.raise_a_stack_square(level, random, pos, blocks_y, reach);
            }
        }
        placed
    }
}

// --- netherrack_replace_blobs -------------------------------------------------------------------

/// `netherrack_replace_blobs`: finds the target block below the origin and replaces it within
/// a Manhattan-shaped blob around that spot.
#[derive(Debug)]
struct ReplaceBlobs {
    target: u16,
    state: u16,
    radius: IntProvider,
}

impl ReplaceBlobs {
    /// Decodes the blob's target and replacement states and its radius provider.
    fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        Ok(Self {
            target: state_field(object, "target")?,
            state: state_field(object, "state")?,
            radius: int_provider(object, "radius")?,
        })
    }
}

impl Placer for ReplaceBlobs {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        // The highest block Y is one below `max_y`.
        let top = level.max_y() - 1;
        let mut cursor = BlockPos::new(origin.x, origin.y.clamp(level.min_y() + 1, top), origin.z);
        let center = loop {
            if cursor.y <= level.min_y() + 1 {
                return false;
            }
            if same_block(level.block(cursor), self.target) {
                break cursor;
            }
            cursor = offset(cursor, 0, -1, 0);
        };
        let radius_x = self.radius.sample(random);
        let radius_y = self.radius.sample(random);
        let radius_z = self.radius.sample(random);
        let limit = radius_x.max(radius_y.max(radius_z));
        let mut replaced = false;
        for pos in ManhattanBox::new(center, radius_x, radius_y, radius_z) {
            if manhattan(pos, center) > limit {
                break;
            }
            if same_block(level.block(pos), self.target) {
                level.set_block(pos, self.state, UPDATE_ALL);
                replaced = true;
            }
        }
        replaced
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feature::level::ProtoChunk;
    use plank_data::{GameVersion, game_data};
    use plank_types::ChunkPos;
    use plank_world::Chunk;
    use rustc_hash::FxHashMap;

    /// A downward pillar grows through replaceable cells, drawing the continue
    /// float on each grown cell but not on the non-replaceable cell that stops
    /// it, and still reports placement.
    #[test]
    fn pillar_draws_no_float_on_the_cell_that_stops_it() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let dimension = plank_data::dimension::dimension_type("minecraft:the_nether").unwrap();
            let chunk_pos = ChunkPos::new(0, 0);
            let mut chunks = FxHashMap::default();
            chunks.insert(
                chunk_pos,
                ProtoChunk::new(Chunk::empty(chunk_pos, dimension, 0)),
            );
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = FeatureLevel::new(&mut chunks, chunk_pos, 1, 63, &fallback);
            let rack = plank_data::blocks::default_state("minecraft:netherrack").unwrap();
            for y in 0..=5 {
                level.set_block(BlockPos::new(8, y, 8), rack, 2);
            }
            let pillar = SingleBlockPillar {
                block: BlockStateProvider::decode(
                    &serde_json::json!({"id": "minecraft:basalt"}),
                )
                .unwrap(),
                can_replace: Some(
                    BlockPredicate::decode(
                        &serde_json::json!({"type": "minecraft:matching_blocks", "blocks": "minecraft:air"}),
                    )
                    .unwrap(),
                ),
                direction: Direction::Down,
                chance_to_continue: 1.0,
                cap_feature: None,
            };
            let mut context = FeatureContext {
                level: &mut level,
                heights: crate::feature::provider::HeightContext {
                    min_y: 0,
                    height: 128,
                    sea_level: 63,
                },
            };
            let mut random = Random::legacy(9);
            let placed = pillar.place(&mut context, &mut random, BlockPos::new(8, 10, 8));
            assert!(placed);
            let basalt = plank_data::blocks::default_state("minecraft:basalt").unwrap();
            for y in 6..=10 {
                assert_eq!(context.level.block(BlockPos::new(8, y, 8)), basalt, "y {y}");
            }
            assert_eq!(context.level.block(BlockPos::new(8, 5, 8)), rack);
            let mut expected = Random::legacy(9);
            for _ in 0..5 {
                let _ = expected.next_float();
            }
            assert_eq!(
                random, expected,
                "five grown cells draw five floats, the stop draws none"
            );
        });
    }

    /// A patchy square draws its keep roll for every cell in row order, drops
    /// kept cells through the open cells below up to the projection limit,
    /// and sets the provider state at the landing cell.
    #[test]
    fn patchy_square_draws_per_cell_and_drops_to_the_limit() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let dimension = plank_data::dimension::dimension_type("minecraft:the_nether").unwrap();
            let chunk_pos = ChunkPos::new(0, 0);
            let mut chunks = FxHashMap::default();
            chunks.insert(
                chunk_pos,
                ProtoChunk::new(Chunk::empty(chunk_pos, dimension, 0)),
            );
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = FeatureLevel::new(&mut chunks, chunk_pos, 1, 63, &fallback);
            let rack = plank_data::blocks::default_state("minecraft:netherrack").unwrap();
            for x in 7..=9 {
                for z in 7..=9 {
                    for y in 0..=5 {
                        level.set_block(BlockPos::new(x, y, z), rack, 2);
                    }
                }
            }
            let square = ProjectedRandomPatchySquare {
                block: BlockStateProvider::decode(
                    &serde_json::json!({"id": "minecraft:basalt"}),
                )
                .unwrap(),
                project_through: BlockPredicate::decode(
                    &serde_json::json!({"type": "minecraft:matching_blocks", "blocks": "minecraft:air"}),
                )
                .unwrap(),
                size: IntProvider::decode(&serde_json::json!(1)).unwrap(),
                max_projection_height: 2,
            };
            let mut context = FeatureContext {
                level: &mut level,
                heights: crate::feature::provider::HeightContext {
                    min_y: 0,
                    height: 128,
                    sea_level: 63,
                },
            };
            let mut random = Random::legacy(3);
            let placed = square.place(&mut context, &mut random, BlockPos::new(8, 10, 8));
            assert!(placed);
            let basalt = plank_data::blocks::default_state("minecraft:basalt").unwrap();
            for (x, z) in [(8, 8), (7, 8), (9, 8), (8, 7), (8, 9)] {
                assert_eq!(
                    context.level.block(BlockPos::new(x, 8, z)),
                    basalt,
                    "cross cell {x},{z} lands on the limit cell"
                );
                assert!(
                    blocks::is_air(context.level.block(BlockPos::new(x, 9, z))),
                    "cross cell {x},{z} drops through y9 unset"
                );
            }
            let mut expected = Random::legacy(3);
            for _dx in -1..=1 {
                for _dz in -1..=1 {
                    let _ = expected.next_int_bounded(2);
                }
            }
            assert_eq!(
                random, expected,
                "nine cells draw nine keep rolls in row order"
            );
        });
    }

    /// The surface and air searches test at most their limit of cells, counting
    /// the first cell, and return the first match from the starting side.
    #[test]
    fn stepped_searches_test_exactly_their_limit_of_cells() {
        plank_mojang::testing::install_templates().expect("official server jar");
        game_data::with_version(GameVersion::V26_4, || {
            let source = plank_data::worldgen::feature("minecraft:small_basalt_columns").unwrap();
            let value: serde_json::Value = serde_json::from_str(source).unwrap();
            let cluster_object = value["features"][0]["data"]["feature"]
                .as_object()
                .expect("stepped column cluster config");
            let cluster = SteppedColumnCluster::decode(cluster_object).unwrap();

            let dimension = plank_data::dimension::dimension_type("minecraft:the_nether").unwrap();
            let chunk_pos = ChunkPos::new(0, 0);
            let mut chunks = FxHashMap::default();
            chunks.insert(
                chunk_pos,
                ProtoChunk::new(Chunk::empty(chunk_pos, dimension, 0)),
            );
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = FeatureLevel::new(&mut chunks, chunk_pos, 1, 63, &fallback);
            let rack = plank_data::blocks::default_state("minecraft:netherrack").unwrap();
            for y in 0..=20 {
                level.set_block(BlockPos::new(8, y, 8), rack, 2);
            }
            let above_floor = BlockPos::new(8, 21, 8);
            assert_eq!(
                cluster.descend_to_a_placeable_cell(&level, BlockPos::new(8, 25, 8), 4),
                None,
                "four cells down from y25 do not reach the placeable cell"
            );
            assert_eq!(
                cluster.descend_to_a_placeable_cell(&level, BlockPos::new(8, 25, 8), 5),
                Some(above_floor)
            );
            assert_eq!(
                cluster.ascend_to_open_air(&level, BlockPos::new(8, 20, 8), 1),
                None,
                "one tested cell is not yet the air above the floor"
            );
            assert_eq!(
                cluster.ascend_to_open_air(&level, BlockPos::new(8, 20, 8), 2),
                Some(above_floor)
            );
        });
    }

    /// The box iterator visits a small box in the official ring order.
    #[test]
    fn manhattan_box_visits_rings_in_vanilla_order() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let origin = BlockPos::new(0, 0, 0);
        let positions: Vec<_> = ManhattanBox::new(origin, 1, 0, 1)
            .map(|pos| (pos.x, pos.z))
            .collect();
        assert_eq!(
            positions,
            vec![
                (0, 0),
                (-1, 0),
                (0, 1),
                (0, -1),
                (1, 0),
                (-1, 1),
                (-1, -1),
                (1, 1),
                (1, -1)
            ]
        );
    }

    /// The box iterator visits every position of the box exactly once.
    #[test]
    fn manhattan_box_covers_the_box_once() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let origin = BlockPos::new(5, 6, 7);
        let mut seen: Vec<_> = ManhattanBox::new(origin, 2, 1, 3).collect();
        assert_eq!(seen.len(), 5 * 3 * 7);
        seen.sort_by_key(|pos| (pos.x, pos.y, pos.z));
        seen.dedup();
        assert_eq!(seen.len(), 5 * 3 * 7);
    }
}
