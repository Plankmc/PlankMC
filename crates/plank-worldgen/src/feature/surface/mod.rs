//! The `surface` family of configured features (M12 layer 6): snow and ice on the top layer
//! (`freeze_top_layer`), ice spikes (`spike`), icebergs, blue ice, forest rocks
//! (`block_blob`), and the structure-template features: fossils (`fossil`) and the desert
//! well and sulfur springs (`template`), placed through the structure template module.

use std::sync::{Arc, OnceLock};

use serde_json::Value;

use plank_game::environment::climate;
use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use super::blockset::{block_index, block_named};
use super::config::FeatureKind;
use super::level::{FeatureLevel, UPDATE_ALL, UPDATE_CLIENTS, offset};
use super::predicate::BlockPredicate;
use super::provider::{block_state, property, with_property};
use super::{FeatureContext, FeatureError, Placer, Resolver, invalid};
use crate::random::Random;
use crate::structure::template;

/// Decodes the feature types of this family; `None` for other types.
pub(super) fn decode(
    kind: FeatureKind,
    value: &Value,
    _resolver: &mut Resolver<'_>,
) -> Result<Option<Arc<dyn Placer>>, FeatureError> {
    Ok(Some(match kind {
        FeatureKind::FreezeTopLayer => Arc::new(FreezeTopLayer),
        FeatureKind::Spike => Arc::new(Spike {
            state: state_field(value, "state")?,
            can_place_on: predicate_field(value, "can_place_on")?,
            can_replace: predicate_field(value, "can_replace")?,
        }),
        FeatureKind::Iceberg => Arc::new(Iceberg {
            state: state_field(value, "state")?,
        }),
        FeatureKind::BlueIce => Arc::new(BlueIce),
        FeatureKind::BlockBlob => Arc::new(BlockBlob {
            state: state_field(value, "state")?,
            can_place_on: predicate_field(value, "can_place_on")?,
        }),
        FeatureKind::Fossil => Arc::new(Fossil::decode(value)?),
        FeatureKind::Template => Arc::new(TemplateFeature::decode(value)?),
        _ => return Ok(None),
    }))
}

fn state_field(value: &Value, name: &str) -> Result<u16, FeatureError> {
    value
        .get(name)
        .and_then(block_state)
        .ok_or_else(|| invalid(format!("invalid or missing block state '{name}'")))
}

fn predicate_field(value: &Value, name: &str) -> Result<BlockPredicate, FeatureError> {
    BlockPredicate::decode(
        value
            .get(name)
            .ok_or_else(|| invalid(format!("missing predicate '{name}'")))?,
    )
    .map_err(|error| invalid(error.to_string()))
}

/// The block ids and default states this family compares against.
struct Known {
    air: u16,
    water: u16,
    ice: u16,
    snow: u16,
    snow_block: u16,
    blue_ice: u16,
    water_block: u32,
    ice_block: u32,
    packed_ice_block: u32,
    blue_ice_block: u32,
    snow_block_block: u32,
    snow_layer_block: u32,
    lava_block: u32,
}

fn known() -> &'static Known {
    static KNOWN: OnceLock<Known> = OnceLock::new();
    KNOWN.get_or_init(|| {
        let state = |name: &str| plank_data::blocks::default_state(name).unwrap_or(0);
        let id = |name: &str| block_named(name).unwrap_or(u32::MAX);
        Known {
            air: state("minecraft:air"),
            water: state("minecraft:water"),
            ice: state("minecraft:ice"),
            snow: state("minecraft:snow"),
            snow_block: state("minecraft:snow_block"),
            blue_ice: state("minecraft:blue_ice"),
            water_block: id("minecraft:water"),
            ice_block: id("minecraft:ice"),
            packed_ice_block: id("minecraft:packed_ice"),
            blue_ice_block: id("minecraft:blue_ice"),
            snow_block_block: id("minecraft:snow_block"),
            snow_layer_block: id("minecraft:snow"),
            lava_block: id("minecraft:lava"),
        }
    })
}

fn is_air(state: u16) -> bool {
    plank_data::blocks::is_air(state)
}

// ---------------------------------------------------------------------------------------------
// freeze_top_layer

/// `SnowAndFreezeFeature`: over the 16×16 columns from the origin, freezes the water below the
/// `MOTION_BLOCKING` surface and lays snow on it where the biome allows, marking snowy blocks.
#[derive(Debug)]
struct FreezeTopLayer;

impl Placer for FreezeTopLayer {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        _: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        for along_x in 0..16 {
            for along_z in 0..16 {
                let column_top = BlockPos::new(origin.x + along_x, origin.y, origin.z + along_z);
                let top = level.heightmap_pos(HeightmapKind::MotionBlocking, column_top);
                freeze_and_snow_column(level, top);
            }
        }
        true
    }
}

/// Works one surface column: freeze first, then snow, in that order. The biome is
/// read once for the column and serves both tests.
fn freeze_and_snow_column(level: &mut FeatureLevel<'_>, top: BlockPos) {
    let below = offset(top, 0, -1, 0);
    let biome = level.biome(top);
    freeze_column_below(level, biome, below);
    snow_column_top(level, biome, top, below);
}

/// Freezes the block below the surface when the biome is cold enough there and it
/// holds water.
fn freeze_column_below(level: &mut FeatureLevel<'_>, biome: u32, below: BlockPos) {
    if should_freeze(level, biome, below) {
        level.set_block(below, known().ice, UPDATE_CLIENTS);
    }
}

/// Lays snow on the surface when it can settle there, and marks the block below as
/// snowy when it carries that property.
fn snow_column_top(level: &mut FeatureLevel<'_>, biome: u32, top: BlockPos, below: BlockPos) {
    if !snow_can_settle(level, biome, top) {
        return;
    }
    level.set_block(top, known().snow, UPDATE_CLIENTS);
    let below_state = level.block(below);
    if property(below_state, "snowy").is_some() {
        level.set_block(
            below,
            with_property(below_state, "snowy", "true"),
            UPDATE_CLIENTS,
        );
    }
}

/// `Biome.shouldFreeze(level, pos, false)`: cold enough, inside the build height, block light
/// below 10 (always so: nothing is lit while features are placed) and a water source block.
fn should_freeze(level: &FeatureLevel<'_>, biome: u32, pos: BlockPos) -> bool {
    if climate::warm_enough_to_rain(biome, pos, level.sea_level()) {
        return false;
    }
    if level.is_outside_build_height(pos.y) {
        return false;
    }
    level.block(pos) == known().water
}

/// Snow settles here when the biome precipitates snow at this height, the spot is inside
/// the build height, the cover is bare air or an existing snow layer, and a fresh snow
/// layer survives on it. The tests run in that order, and the cover read happens once,
/// between the height test and the survive test.
fn snow_can_settle(level: &FeatureLevel<'_>, biome: u32, pos: BlockPos) -> bool {
    let precipitation = climate::precipitation_at(biome, pos, level.sea_level());
    if precipitation != plank_game::world::precipitation::Precipitation::Snow {
        return false;
    }
    if level.is_outside_build_height(pos.y) {
        return false;
    }
    let existing_cover = level.block(pos);
    bare_or_snowy_cover(existing_cover) && level.can_survive(known().snow, pos)
}

/// Whether the cover snow would land on is bare air or already a snow layer.
fn bare_or_snowy_cover(state: u16) -> bool {
    is_air(state) || block_index(state) == known().snow_layer_block
}

// ---------------------------------------------------------------------------------------------
// spike

/// `SpikeFeature` (ice spikes): a tapering spike mirrored below its base, on a pillar reaching
/// down to Y 50.
#[derive(Debug)]
struct Spike {
    state: u16,
    can_place_on: BlockPredicate,
    can_replace: BlockPredicate,
}

impl Spike {
    fn replaceable(&self, level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
        is_air(level.block(pos)) || self.can_replace.test(level, pos)
    }
}

impl Placer for Spike {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        let base = settle_on_support(level, origin);
        if !self.can_place_on.test(level, base) {
            return false;
        }
        let (raised, height, width) = draw_spike_dimensions(random, base);
        let cells = spike_layer_cells(random, raised, height, width);
        self.lay_spike_cells(level, &cells);
        self.grow_spike_pillar(level, random, raised, width);
        true
    }
}

impl Spike {
    /// Lays the collected spike cells in visit order: the cell above the base first,
    /// then its mirror below when the layer has one.
    fn lay_spike_cells(
        &self,
        level: &mut FeatureLevel<'_>,
        cells: &[(BlockPos, Option<BlockPos>)],
    ) {
        for &(up, down) in cells {
            if self.replaceable(level, up) {
                level.set_block(up, self.state, UPDATE_ALL);
            }
            if let Some(down_cell) = down
                && self.replaceable(level, down_cell)
            {
                level.set_block(down_cell, self.state, UPDATE_ALL);
            }
        }
    }

    /// Grows the pillar below the spike down towards the middle of the world,
    /// skipping random gaps; corner columns draw their first run length up front.
    fn grow_spike_pillar(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        base: BlockPos,
        width: i32,
    ) {
        let pillar_half = (width - 1).clamp(0, 1);
        for xo in -pillar_half..=pillar_half {
            for zo in -pillar_half..=pillar_half {
                let mut cursor = offset(base, xo, -1, zo);
                let mut run_left = if xo.abs() == 1 && zo.abs() == 1 {
                    random.next_int_bounded(5)
                } else {
                    50
                };
                while cursor.y > 50 {
                    let state = level.block(cursor);
                    if !is_air(state)
                        && !self.can_replace.test(level, cursor)
                        && state != self.state
                    {
                        break;
                    }
                    level.set_block(cursor, self.state, UPDATE_ALL);
                    cursor = offset(cursor, 0, -1, 0);
                    run_left -= 1;
                    if run_left <= 0 {
                        cursor = offset(cursor, 0, -(random.next_int_bounded(5) + 1), 0);
                        run_left = random.next_int_bounded(5);
                    }
                }
            }
        }
    }
}

/// Drops the spike origin through air until it rests on a solid block (or comes
/// close to the bottom of the world).
fn settle_on_support(level: &FeatureLevel<'_>, origin: BlockPos) -> BlockPos {
    let mut settled = origin;
    while level.is_empty(settled) && settled.y > level.min_y() + 2 {
        settled = offset(settled, 0, -1, 0);
    }
    settled
}

/// Draws the spike size and its raised base. Draw order matters: the base lift,
/// then height, then the width bonus, then only for a wide spike the tall-base
/// chance draw and (when it hits) the tall lift draw.
fn draw_spike_dimensions(random: &mut Random, base: BlockPos) -> (BlockPos, i32, i32) {
    let raised = offset(base, 0, random.next_int_bounded(4), 0);
    let height = random.next_int_bounded(4) + 7;
    let width = height / 4 + random.next_int_bounded(2);
    let raised = if width > 1 && random.next_int_bounded(60) == 0 {
        offset(raised, 0, 10 + random.next_int_bounded(30), 0)
    } else {
        raised
    };
    (raised, height, width)
}

/// Collects the spike body cells layer by layer, bottom layer first. Edge cells
/// draw a float in visit order and are dropped when it exceeds the threshold;
/// collecting first does not change that draw order, and the cells keep the
/// up-then-down placement order used when they are laid.
#[allow(clippy::cast_precision_loss, reason = "Java's int-to-float promotion")]
fn spike_layer_cells(
    random: &mut Random,
    base: BlockPos,
    height: i32,
    width: i32,
) -> Vec<(BlockPos, Option<BlockPos>)> {
    let mut cells = Vec::new();
    for lift in 0..height {
        let (scale, half_width) = spike_layer_half_width(lift, height, width);
        for xo in -half_width..=half_width {
            let along_x = xo.abs() as f32 - 0.25;
            for zo in -half_width..=half_width {
                let along_z = zo.abs() as f32 - 0.25;
                if !spike_cell_inside(xo, zo, scale, along_x, along_z) {
                    continue;
                }
                let on_edge =
                    xo == -half_width || xo == half_width || zo == -half_width || zo == half_width;
                if on_edge && random.next_float() > 0.75 {
                    continue;
                }
                let up = offset(base, xo, lift, zo);
                let down = (lift != 0 && half_width > 1).then(|| offset(base, xo, -lift, zo));
                cells.push((up, down));
            }
        }
    }
    cells
}

/// The taper scale and rounded half-width of one spike layer.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "Java's int/float conversions"
)]
fn spike_layer_half_width(lift: i32, height: i32, width: i32) -> (f32, i32) {
    let scale = (1.0 - lift as f32 / height as f32) * width as f32;
    (scale, mth_ceil(scale))
}

/// Whether a layer cell is inside the tapered outline; the centre column always is.
fn spike_cell_inside(xo: i32, zo: i32, scale: f32, along_x: f32, along_z: f32) -> bool {
    (xo == 0 && zo == 0) || along_x * along_x + along_z * along_z <= scale * scale
}

/// `Mth.ceil(float)`.
#[allow(clippy::cast_possible_truncation, reason = "Java's float-to-int cast")]
fn mth_ceil(value: f32) -> i32 {
    let truncated = value as i32;
    #[allow(clippy::cast_precision_loss, reason = "Java's int-to-float promotion")]
    if value > truncated as f32 {
        truncated + 1
    } else {
        truncated
    }
}

// ---------------------------------------------------------------------------------------------
// blue_ice

/// `BlueIceFeature`: a blue ice seed in water next to packed ice, grown by 200 random attempts
/// that each need a blue ice neighbour.
#[derive(Debug)]
struct BlueIce;

const DIRECTIONS: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

impl Placer for BlueIce {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        if !blue_ice_seed_fits(level, origin) {
            return false;
        }
        level.set_block(origin, known().blue_ice, UPDATE_CLIENTS);
        for _ in 0..200 {
            if let Some(cell) = drawn_attempt_cell(random, origin) {
                grow_blue_ice_at(level, cell);
            }
        }
        true
    }
}

/// Whether a blue ice seed can start at the origin: at or below the sea surface,
/// in water here or directly below, with packed ice beside it (the cell below
/// does not count as beside). Tests run in that order.
fn blue_ice_seed_fits(level: &FeatureLevel<'_>, origin: BlockPos) -> bool {
    if origin.y > level.sea_level() - 1 {
        return false;
    }
    let known = known();
    if block_index(level.block(origin)) != known.water_block
        && block_index(level.block(offset(origin, 0, -1, 0))) != known.water_block
    {
        return false;
    }
    DIRECTIONS[1..].iter().any(|&(dx, dy, dz)| {
        block_index(level.block(offset(origin, dx, dy, dz))) == known.packed_ice_block
    })
}

/// Draws one growth attempt cell around the seed. Attempt draw order matters: the
/// vertical offset draws come first, and when the resulting spread is too small the
/// attempt is spent without the sideways draws.
fn drawn_attempt_cell(random: &mut Random, origin: BlockPos) -> Option<BlockPos> {
    let rise = random.next_int_bounded(5) - random.next_int_bounded(6);
    let mut spread = 3;
    if rise < 2 {
        spread += rise / 2;
    }
    if spread < 1 {
        return None;
    }
    let sideways = random.next_int_bounded(spread) - random.next_int_bounded(spread);
    let depthwise = random.next_int_bounded(spread) - random.next_int_bounded(spread);
    Some(offset(origin, sideways, rise, depthwise))
}

/// Grows blue ice into one attempt cell when it holds air, water, packed ice or ice
/// and touches blue ice somewhere around it.
fn grow_blue_ice_at(level: &mut FeatureLevel<'_>, pos: BlockPos) {
    let known = known();
    let state = level.block(pos);
    let block = block_index(state);
    if !(is_air(state)
        || block == known.water_block
        || block == known.packed_ice_block
        || block == known.ice_block)
    {
        return;
    }
    let touches_blue_ice = DIRECTIONS.iter().any(|&(dx, dy, dz)| {
        block_index(level.block(offset(pos, dx, dy, dz))) == known.blue_ice_block
    });
    if touches_blue_ice {
        level.set_block(pos, known.blue_ice, UPDATE_CLIENTS);
    }
}

// ---------------------------------------------------------------------------------------------
// block_blob

/// `BlockBlobFeature` (forest rocks): sinks to a block it may rest on, then three overlapping
/// small balls, each shifted from the previous one.
#[derive(Debug)]
struct BlockBlob {
    state: u16,
    can_place_on: BlockPredicate,
}

impl Placer for BlockBlob {
    #[allow(clippy::cast_precision_loss, reason = "Java's int-to-float promotion")]
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        let mut origin = origin;
        while origin.y > level.min_y() + 3
            && !self.can_place_on.test(level, offset(origin, 0, -1, 0))
        {
            origin = offset(origin, 0, -1, 0);
        }
        if origin.y <= level.min_y() + 3 {
            return false;
        }
        for _ in 0..3 {
            let xr = random.next_int_bounded(2);
            let yr = random.next_int_bounded(2);
            let zr = random.next_int_bounded(2);
            let radius = (xr + yr + zr) as f32 * 0.333 + 0.5;
            let limit = f64::from(radius * radius);
            // `BlockPos.betweenClosed`: x fastest, then y, then z.
            for z in -zr..=zr {
                for y in -yr..=yr {
                    for x in -xr..=xr {
                        let distance = f64::from(x * x + y * y + z * z);
                        if distance <= limit {
                            level.set_block(offset(origin, x, y, z), self.state, UPDATE_ALL);
                        }
                    }
                }
            }
            let dx = -1 + random.next_int_bounded(2);
            let dy = -random.next_int_bounded(2);
            let dz = -1 + random.next_int_bounded(2);
            origin = offset(origin, dx, dy, dz);
        }
        true
    }
}

// ---------------------------------------------------------------------------------------------
// iceberg

/// `IcebergFeature`: a round or elliptic iceberg of `state` at sea level, its part below the
/// water steeper, optionally snow-capped and with a carved-out notch.
#[derive(Debug)]
struct Iceberg {
    state: u16,
}

/// The shape parameters drawn once per iceberg.
struct IcebergShape {
    origin: BlockPos,
    snow_on_top: bool,
    angle: f64,
    ellipse_a: i32,
    ellipse_c: i32,
    ellipse: bool,
    height_above_water: i32,
    depth_below_water: i32,
    width: i32,
    horizontal_span: i32,
}

fn is_iceberg_state(state: u16) -> bool {
    let known = known();
    let block = block_index(state);
    block == known.packed_ice_block
        || block == known.snow_block_block
        || block == known.blue_ice_block
}

/// Draws the berg outline: whether snow caps it, its turn angle, the ellipse axes
/// and whether it is elliptic at all. Draw order matters and is exactly this order.
fn draw_iceberg_orientation(random: &mut Random) -> (bool, f64, i32, i32, bool) {
    let snow_on_top = random.next_double() > 0.7;
    let angle = random.next_double() * 2.0 * std::f64::consts::PI;
    let ellipse_long = 11 - random.next_int_bounded(5);
    let ellipse_short = 3 + random.next_int_bounded(3);
    let elliptic = random.next_double() > 0.7;
    (snow_on_top, angle, ellipse_long, ellipse_short, elliptic)
}

/// Draws the berg heights and width: above-water height, then below-water depth,
/// then the width pair. Draw order matters: the height bound depends on the
/// outline, the tall bonus draws only for a round berg past its chance test, and
/// the width draws run wider-then-narrower.
fn draw_iceberg_heights(random: &mut Random, elliptic: bool) -> (i32, i32, i32) {
    let mut above = if elliptic {
        random.next_int_bounded(6) + 6
    } else {
        random.next_int_bounded(15) + 3
    };
    if !elliptic && random.next_double() > 0.9 {
        above += random.next_int_bounded(19) + 7;
    }
    let below = (above + random.next_int_bounded(11)).min(18);
    let width = (above + random.next_int_bounded(7) - random.next_int_bounded(5)).min(11);
    (above, below, width)
}

/// Whether this berg gets its notch carved out: most elliptic bergs do, fewer
/// round ones. Draws once either way.
fn draw_notch_decision(random: &mut Random, elliptic: bool) -> bool {
    if elliptic {
        random.next_double() > 0.1
    } else {
        random.next_double() > 0.7
    }
}

/// The horizontal span of the berg at a depth below the water: an elliptic berg
/// narrows with the square of the depth, a round one keeps its span.
#[allow(clippy::cast_precision_loss, reason = "Java's int-to-float")]
fn underwater_span(shape: &IcebergShape, lift: i32) -> i32 {
    if !shape.ellipse {
        return shape.horizontal_span;
    }
    let scale = shape.horizontal_span as f32
        * (1.0 - (lift * lift) as f32 / (shape.depth_below_water as f32 * 8.0));
    mth_ceil(scale)
}

impl Placer for Iceberg {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        let sea_origin = BlockPos::new(origin.x, level.sea_level(), origin.z);
        // All shape draws come first, in draw_iceberg_orientation then
        // draw_iceberg_heights order.
        let (snow_on_top, angle, ellipse_a, ellipse_c, elliptic) = draw_iceberg_orientation(random);
        let (above, below, width) = draw_iceberg_heights(random, elliptic);
        let shape = IcebergShape {
            origin: sea_origin,
            snow_on_top,
            angle,
            ellipse_a,
            ellipse_c,
            ellipse: elliptic,
            height_above_water: above,
            depth_below_water: below,
            width,
            horizontal_span: if elliptic { ellipse_a } else { 11 },
        };
        self.raise_above_waterline(level, random, &shape);
        prune_floating_ice(
            level,
            shape.origin,
            shape.width,
            shape.height_above_water,
            shape.ellipse,
            shape.ellipse_a,
        );
        self.sink_below_waterline(level, random, &shape);
        if draw_notch_decision(random, shape.ellipse) {
            cut_notch_into_iceberg(level, random, &shape, shape.width, shape.height_above_water);
        }
        true
    }
}

impl Iceberg {
    /// Raises the part of the berg above the waterline, column by column. The layer
    /// radius is drawn for every cell of a round berg (in visit order, interleaved
    /// with the cell decisions), while an elliptic berg always offers its cells.
    fn raise_above_waterline(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        shape: &IcebergShape,
    ) {
        let span = shape.horizontal_span;
        for xo in -span..span {
            for zo in -span..span {
                for lift in 0..shape.height_above_water {
                    let radius = if shape.ellipse {
                        radius_ellipse(lift, shape.height_above_water, shape.width)
                    } else {
                        tapered_round_radius(random, lift, shape.height_above_water, shape.width)
                    };
                    if shape.ellipse || xo < radius {
                        self.fill_iceberg_cell(
                            level,
                            random,
                            shape,
                            shape.height_above_water,
                            (xo, lift, zo),
                            radius,
                            span,
                        );
                    }
                }
            }
        }
    }

    /// Sinks the steeper part of the berg below the waterline, nearest the surface
    /// first. As above water, a round berg draws its layer radius for every cell.
    fn sink_below_waterline(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        shape: &IcebergShape,
    ) {
        let span = shape.horizontal_span;
        for xo in -span..span {
            for zo in -span..span {
                for lift in (-shape.depth_below_water + 1..=-1).rev() {
                    let span_here = underwater_span(shape, lift);
                    let radius = radius_steep(random, -lift, shape.depth_below_water, shape.width);
                    if xo < radius {
                        self.fill_iceberg_cell(
                            level,
                            random,
                            shape,
                            shape.depth_below_water,
                            (xo, lift, zo),
                            radius,
                            span_here,
                        );
                    }
                }
            }
        }
    }

    /// Fills one berg cell when it lies inside the shape and passes the edge screen.
    /// Draw order matters: a round berg draws its circle fuzz first (inside the
    /// distance), then the compare draw, then the probability draw only when the
    /// distance exceeds the compare value.
    #[allow(
        clippy::too_many_arguments,
        reason = "one call per berg cell with its layer data"
    )]
    fn fill_iceberg_cell(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        shape: &IcebergShape,
        height: i32,
        (xo, y_off, zo): (i32, i32, i32),
        radius: i32,
        a: i32,
    ) {
        let distance = cell_shape_distance(shape, xo, zo, y_off, height, radius, a, random);
        // NaN (a zero ellipse axis) counts as outside: only a strictly-less
        // comparison result is inside.
        let inside = distance.partial_cmp(&0.0) == Some(std::cmp::Ordering::Less);
        if !inside {
            return;
        }
        if !passes_edge_screen(distance, shape.ellipse, random) {
            return;
        }
        let pos = offset(shape.origin, xo, y_off, zo);
        self.iceberg_set(level, random, shape, pos, height - y_off, height);
    }

    /// `setIcebergBlock`.
    fn iceberg_set(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        shape: &IcebergShape,
        pos: BlockPos,
        height_diff: i32,
        height: i32,
    ) {
        let known = known();
        let state = level.block(pos);
        let block = block_index(state);
        let water = block == known.water_block;
        if !(is_air(state) || block == known.snow_block_block || block == known.ice_block || water)
        {
            return;
        }
        let randomness = !shape.ellipse || random.next_double() > 0.05;
        let divisor = if shape.ellipse { 3 } else { 2 };
        let snow = shape.snow_on_top
            && !water
            && f64::from(height_diff)
                <= f64::from(random.next_int_bounded((height / divisor).max(1)))
                    + f64::from(height) * 0.6
            && randomness;
        level.set_block(
            pos,
            if snow { known.snow_block } else { self.state },
            UPDATE_ALL,
        );
    }
}

/// Signed distance of a cell from the berg outline: a negative value is inside.
/// Only the round outline draws (its fuzz); the ellipse outline is pure geometry.
#[allow(
    clippy::too_many_arguments,
    reason = "the cell, its layer and the shape axes"
)]
fn cell_shape_distance(
    shape: &IcebergShape,
    xo: i32,
    zo: i32,
    y_off: i32,
    height: i32,
    radius: i32,
    axis_a: i32,
    random: &mut Random,
) -> f64 {
    if shape.ellipse {
        ellipse_distance(
            xo,
            zo,
            (0, 0),
            axis_a,
            ellipse_c(y_off, height, shape.ellipse_c),
            shape.angle,
        )
    } else {
        circle_distance(xo, zo, radius, random)
    }
}

/// The edge screen for a cell already known to be inside: near the outline a cell
/// survives only when its probability draw allows it. The compare draw happens
/// for round bergs only, and the probability draw only past the compare value.
fn passes_edge_screen(distance: f64, ellipse: bool, random: &mut Random) -> bool {
    let compare = if ellipse {
        -0.5
    } else {
        f64::from(-6 - random.next_int_bounded(3))
    };
    !(distance > compare && random.next_double() > 0.9)
}

/// `getEllipseC`: the ellipse narrows over the top three layers.
fn ellipse_c(y_off: i32, height: i32, c: i32) -> i32 {
    if y_off > 0 && height - y_off <= 3 {
        c - (4 - (height - y_off))
    } else {
        c
    }
}

/// `signedDistanceCircle` around the origin, with a random fuzz.
fn circle_distance(xo: i32, zo: i32, radius: i32, random: &mut Random) -> f64 {
    #[allow(clippy::cast_precision_loss, reason = "Java's int-to-float promotion")]
    let fuzz = 10.0 * random.next_float().clamp(0.2, 0.8) / radius as f32;
    let (x, z, r) = (f64::from(xo), f64::from(zo), f64::from(radius));
    f64::from(fuzz) + x * x + z * z - r * r
}

/// `signedDistanceEllipse` around `centre`.
fn ellipse_distance(
    xo: i32,
    zo: i32,
    centre: (i32, i32),
    axis_a: i32,
    axis_c: i32,
    angle: f64,
) -> f64 {
    let dx = f64::from(xo - centre.0);
    let dz = f64::from(zo - centre.1);
    let (sin, cos) = (angle.sin(), angle.cos());
    let along = (dx * cos - dz * sin) / f64::from(axis_a);
    let across = (dx * sin + dz * cos) / f64::from(axis_c);
    along * along + across * across - 1.0
}

/// Half-width of a round iceberg layer at `lift`, tapering with height. Draw order
/// matters: the falloff draw comes first, then the tall-berg test draw, then (only
/// for a tall berg) the draw that jogs the lift used by the second taper.
#[allow(clippy::cast_precision_loss, reason = "Java's int-to-float promotions")]
fn tapered_round_radius(random: &mut Random, lift: i32, total_height: i32, girth: i32) -> i32 {
    let falloff = 3.5 - random.next_float();
    let plain_radius =
        radius_from_falloff((lift * lift) as f32, total_height as f32 * falloff, girth);
    let chosen_radius = if is_tall_berg(random, total_height) {
        radius_from_falloff(
            jogged_lift(random, lift) as f32,
            total_height as f32 * falloff * 0.4,
            girth,
        )
    } else {
        plain_radius
    };
    mth_ceil(chosen_radius / 2.0)
}

/// Layer width for a height drop over a falloff span, before halving.
#[allow(clippy::cast_precision_loss, reason = "Java's int-to-float promotion")]
fn radius_from_falloff(drop: f32, span: f32, girth: i32) -> f32 {
    (1.0 - drop / span) * girth as f32
}

/// Whether this berg counts as tall enough for the jogged taper. Draws once.
fn is_tall_berg(random: &mut Random, total_height: i32) -> bool {
    total_height > 15 + random.next_int_bounded(5)
}

/// The lift the tall taper uses: halved for low layers, whole lift above the margin.
fn jogged_lift(random: &mut Random, lift: i32) -> i32 {
    let margin = 3 + random.next_int_bounded(6);
    if lift < margin { lift / 2 } else { lift }
}

/// `heightDependentRadiusEllipse`.
#[allow(clippy::cast_precision_loss, reason = "Java's int-to-float promotions")]
fn radius_ellipse(y_off: i32, height: i32, width: i32) -> i32 {
    let scale = (1.0 - (y_off * y_off) as f32 / (height as f32 * 1.0)) * width as f32;
    mth_ceil(scale / 2.0)
}

/// `heightDependentRadiusSteep`.
#[allow(clippy::cast_precision_loss, reason = "Java's int-to-float promotions")]
fn radius_steep(random: &mut Random, y_off: i32, height: i32, width: i32) -> i32 {
    let k = 1.0 + random.next_float() / 2.0;
    let scale = (1.0 - y_off as f32 / (height as f32 * k)) * width as f32;
    mth_ceil(scale / 2.0)
}

/// Drops berg cells that lost their support: a cell over air goes together with the
/// cell above it, and a berg cell with three or more open sides is a thin spur and
/// goes on its own. Scan order matters (x, then z, then height) because clearing a
/// cell changes what later cells read.
fn prune_floating_ice(
    level: &mut FeatureLevel<'_>,
    origin: BlockPos,
    width: i32,
    height: i32,
    ellipse: bool,
    ellipse_a: i32,
) {
    let scan_half = if ellipse { ellipse_a } else { width / 2 };
    for x in -scan_half..=scan_half {
        for z in -scan_half..=scan_half {
            for y_off in 0..=height {
                let pos = offset(origin, x, y_off, z);
                prune_unsupported_cell(level, pos);
            }
        }
    }
}

/// Prunes one scanned cell when it is berg material or a snow layer and either sits
/// over air or sticks out as a spur. The below-air test runs before the spur test.
fn prune_unsupported_cell(level: &mut FeatureLevel<'_>, pos: BlockPos) {
    let state = level.block(pos);
    if !ice_or_snow_layer(state) {
        return;
    }
    if is_air(level.block(offset(pos, 0, -1, 0))) {
        clear_cell_and_above(level, pos);
    } else if is_iceberg_state(state) && open_side_count(level, pos) >= 3 {
        level.set_block(pos, known().air, UPDATE_ALL);
    }
}

/// Whether the cell is iceberg material or only a snow layer resting on it.
fn ice_or_snow_layer(state: u16) -> bool {
    is_iceberg_state(state) || block_index(state) == known().snow_layer_block
}

/// Clears a cell and the cell directly above it, in that order.
fn clear_cell_and_above(level: &mut FeatureLevel<'_>, pos: BlockPos) {
    let air = known().air;
    level.set_block(pos, air, UPDATE_ALL);
    level.set_block(offset(pos, 0, 1, 0), air, UPDATE_ALL);
}

/// How many of the cell's four horizontal neighbours are not iceberg material.
fn open_side_count(level: &FeatureLevel<'_>, pos: BlockPos) -> usize {
    [(-1, 0), (1, 0), (0, -1), (0, 1)]
        .iter()
        .filter(|&&(dx, dz)| !is_iceberg_state(level.block(offset(pos, dx, 0, dz))))
        .count()
}

/// Carves an elliptic notch into the berg, above and below the water. Every draw of
/// the centre selection stays in sequence (see `draw_notch_centre`), and the
/// downward loop redraws its bound on every check.
fn cut_notch_into_iceberg(
    level: &mut FeatureLevel<'_>,
    random: &mut Random,
    shape: &IcebergShape,
    width: i32,
    height: i32,
) {
    let (centre, angle) = draw_notch_centre(random, shape, width);
    for lift in 0..height - 3 {
        let radius = tapered_round_radius(random, lift, height, width);
        carve_elliptic_layer(level, shape, radius, lift, false, angle, centre);
    }
    let mut lift = -1;
    while lift > -height + random.next_int_bounded(5) {
        let radius = radius_steep(random, -lift, height, width);
        carve_elliptic_layer(level, shape, radius, lift, true, angle, centre);
        lift -= 1;
    }
}

/// Draws the notch centre and ellipse angle. Draw order matters: both signs first,
/// then each axis offset (each with its own redraw chance), then, for an elliptic
/// berg, the single shared offset draw that overrides both axes; the angle draws
/// only for a round berg.
fn draw_notch_centre(random: &mut Random, shape: &IcebergShape, width: i32) -> ((i32, i32), f64) {
    let sign_x = drawn_sign(random);
    let sign_z = drawn_sign(random);
    let mut along_x = drawn_axis_offset(random, width);
    let mut along_z = drawn_axis_offset(random, width);
    if shape.ellipse {
        along_x = random.next_int_bounded((shape.ellipse_a - 5).max(1));
        along_z = along_x;
    }
    let centre = (sign_x * along_x, sign_z * along_z);
    let angle = if shape.ellipse {
        shape.angle + std::f64::consts::FRAC_PI_2
    } else {
        random.next_double() * 2.0 * std::f64::consts::PI
    };
    (centre, angle)
}

/// One sign draw: true places the notch on the negative side of the axis.
fn drawn_sign(random: &mut Random) -> i32 {
    if random.next_boolean() { -1 } else { 1 }
}

/// One axis offset of the notch centre: a draw near the middle of the berg, redrawn
/// towards the far half when the boolean draw says so.
fn drawn_axis_offset(random: &mut Random, width: i32) -> i32 {
    let mut place = random.next_int_bounded((width / 2 - 2).max(1));
    if random.next_boolean() {
        place = width / 2 + 1 - random.next_int_bounded((width - width / 2 - 1).max(1));
    }
    place
}

/// Clears the berg blocks inside one elliptic notch layer: water below the sea level,
/// air above it, and on the air path a snow layer left sitting on a cleared cell is
/// removed too. Cells scan x then z over the exclusive axis bounds.
fn carve_elliptic_layer(
    level: &mut FeatureLevel<'_>,
    shape: &IcebergShape,
    radius: i32,
    y_off: i32,
    under_water: bool,
    angle: f64,
    centre: (i32, i32),
) {
    let (axis_a, axis_c) = ellipse_axes_for_layer(radius, shape);
    for xo in -axis_a..axis_a {
        for zo in -axis_a..axis_a {
            if ellipse_distance(xo, zo, centre, axis_a, axis_c, angle) < 0.0 {
                let pos = offset(shape.origin, xo, y_off, zo);
                clear_layer_cell(level, pos, under_water);
            }
        }
    }
}

/// The notch ellipse axes for one layer: the long axis grows with the layer radius,
/// the short axis is capped.
fn ellipse_axes_for_layer(radius: i32, shape: &IcebergShape) -> (i32, i32) {
    let axis_a = radius + 1 + shape.ellipse_a / 3;
    let axis_c = (radius - 3).min(3) + shape.ellipse_c / 2 - 1;
    (axis_a, axis_c)
}

/// Clears one notch cell when it holds berg material (or a snow block): water in the
/// underwater layer, air above the sea level, where a snow layer resting on the
/// cleared cell goes with it.
fn clear_layer_cell(level: &mut FeatureLevel<'_>, pos: BlockPos, under_water: bool) {
    let known = known();
    let state = level.block(pos);
    if !(is_iceberg_state(state) || block_index(state) == known.snow_block_block) {
        return;
    }
    if under_water {
        level.set_block(pos, known.water, UPDATE_ALL);
    } else {
        level.set_block(pos, known.air, UPDATE_ALL);
        let above = offset(pos, 0, 1, 0);
        if block_index(level.block(above)) == known.snow_layer_block {
            level.set_block(above, known.air, UPDATE_ALL);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// fossil

/// `FossilFeature`: a random fossil and its overlay (ores), in a random rotation, buried 15 to
/// 24 blocks under the lowest ocean floor of its footprint, unless too many corners of its box
/// are open.
#[derive(Debug)]
struct Fossil {
    fossils: Vec<Arc<template::Template>>,
    overlays: Vec<Arc<template::Template>>,
    base_processors: Vec<template::Processor>,
    overlay_processors: Vec<template::Processor>,
    max_empty_corners: i32,
}

impl Fossil {
    fn decode(value: &Value) -> Result<Self, FeatureError> {
        let templates = |name: &str| -> Result<Vec<Arc<template::Template>>, FeatureError> {
            value
                .get(name)
                .and_then(Value::as_array)
                .ok_or_else(|| invalid(format!("fossil without {name}")))?
                .iter()
                .map(|id| {
                    template::template(
                        id.as_str()
                            .ok_or_else(|| invalid("fossil template ids must be strings"))?,
                    )
                })
                .collect()
        };
        let processors = |name: &str| {
            template::decode_processors(
                value
                    .get(name)
                    .ok_or_else(|| invalid(format!("fossil without {name}")))?,
            )
        };
        let fossils = templates("fossil_structures")?;
        let overlays = templates("overlay_structures")?;
        if fossils.is_empty() || fossils.len() != overlays.len() {
            return Err(invalid(
                "fossil structure lists must be equal, non-empty lengths",
            ));
        }
        Ok(Self {
            fossils,
            overlays,
            base_processors: processors("fossil_processors")?,
            overlay_processors: processors("overlay_processors")?,
            max_empty_corners: value
                .get("max_empty_corners_allowed")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .ok_or_else(|| invalid("fossil without max_empty_corners_allowed"))?,
        })
    }
}

impl Fossil {
    /// Stamps the base template and then its overlay (ores) at the target. The base
    /// goes first: each stamping consumes its own random draws from the shared random.
    #[allow(
        clippy::too_many_arguments,
        reason = "the pair, its box, turn and target"
    )]
    fn stamp_fossil_pair(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        fossil: &Arc<template::Template>,
        overlay: &Arc<template::Template>,
        bounds: template::BoundingBox,
        rotation: template::Rotation,
        target: BlockPos,
    ) {
        for (layer, processors) in [
            (fossil, &self.base_processors),
            (overlay, &self.overlay_processors),
        ] {
            let settings = template::PlaceSettings {
                rotation,
                bounds: Some(bounds),
                random: template::SettingsRandom::Placement,
                processors: processors.clone(),
                ..template::PlaceSettings::default()
            };
            template::place_in_world(level, layer, target, target, &settings, random, 260);
        }
    }
}

impl Placer for Fossil {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        // Draw order matters: the rotation draw comes before the template index draw.
        let rotation = template::Rotation::random(random);
        let count = i32::try_from(self.fossils.len()).unwrap_or(1);
        let index = usize::try_from(random.next_int_bounded(count)).unwrap_or(0);
        let fossil = &self.fossils[index];
        let overlay = &self.overlays[index];
        let bounds = fossil_search_bounds(level, origin);
        let size = fossil.size(rotation);
        let low_corner = offset(origin, -size.0 / 2, 0, -size.2 / 2);
        let lowest_floor = lowest_ocean_floor(level, low_corner, size);
        // The depth draw comes after the ocean-floor scan.
        let bury_depth = 15 + random.next_int_bounded(10);
        let target_y = (lowest_floor - bury_depth).max(level.min_y() + 10);
        let target = template::zero_position(
            BlockPos::new(low_corner.x, target_y, low_corner.z),
            rotation,
            fossil.raw_size(),
        );
        if open_corner_count(level, fossil, rotation, target) > self.max_empty_corners {
            return false;
        }
        self.stamp_fossil_pair(level, random, fossil, overlay, bounds, rotation, target);
        true
    }
}

/// The box a fossil may stamp into: the origin chunk plus one chunk to each side,
/// spanning the whole build height.
fn fossil_search_bounds(level: &FeatureLevel<'_>, origin: BlockPos) -> template::BoundingBox {
    let chunk_x = origin.x >> 4 << 4;
    let chunk_z = origin.z >> 4 << 4;
    template::BoundingBox::new(
        chunk_x - 16,
        level.min_y(),
        chunk_z - 16,
        chunk_x + 15 + 16,
        level.max_y() - 1,
        chunk_z + 15 + 16,
    )
}

/// The lowest ocean floor over the fossil footprint, scanning x then z.
fn lowest_ocean_floor(
    level: &FeatureLevel<'_>,
    low_corner: BlockPos,
    size: (i32, i32, i32),
) -> i32 {
    let mut lowest = low_corner.y;
    for along_x in 0..size.0 {
        for along_z in 0..size.2 {
            lowest = lowest.min(level.height_at(
                HeightmapKind::OceanFloorWg,
                low_corner.x + along_x,
                low_corner.z + along_z,
            ));
        }
    }
    lowest
}

/// How many of the fossil box corners sit in air, lava or water. Too many open
/// corners means the burial spot is too exposed to stamp.
fn open_corner_count(
    level: &FeatureLevel<'_>,
    fossil: &template::Template,
    rotation: template::Rotation,
    target: BlockPos,
) -> i32 {
    let known = known();
    let open = template::bounding_box(fossil, rotation, target)
        .corners()
        .iter()
        .filter(|&&corner| {
            let state = level.block(corner);
            let block = block_index(state);
            is_air(state) || block == known.lava_block || block == known.water_block
        })
        .count();
    i32::try_from(open).unwrap_or(i32::MAX)
}

// ---------------------------------------------------------------------------------------------
// template

/// `TemplateFeature`: a weighted random template in one of its allowed rotations, centred on
/// the origin.
#[derive(Debug)]
struct TemplateFeature {
    entries: Vec<TemplateEntry>,
    total_weight: i32,
    processors: Vec<template::Processor>,
}

#[derive(Debug)]
struct TemplateEntry {
    template: Arc<template::Template>,
    rotations: Vec<template::Rotation>,
    weight: i32,
}

impl TemplateFeature {
    fn decode(value: &Value) -> Result<Self, FeatureError> {
        let entries = value
            .get("templates")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("template feature without templates"))?
            .iter()
            .map(TemplateEntry::decode)
            .collect::<Result<Vec<_>, FeatureError>>()?;
        if entries.is_empty() {
            return Err(invalid("template feature without templates"));
        }
        let total_weight = entries.iter().map(|entry| entry.weight).sum();
        let processors = match value.get("processors") {
            Some(list) => template::decode_processors(list)?,
            None => Vec::new(),
        };
        Ok(Self {
            entries,
            total_weight,
            processors,
        })
    }
}

impl TemplateEntry {
    fn decode(entry: &Value) -> Result<Self, FeatureError> {
        let data = entry
            .get("data")
            .ok_or_else(|| invalid("template entry without data"))?;
        let id = data
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("template entry without id"))?;
        let rotations = match data.get("rotations") {
            None => template::Rotation::ALL.to_vec(),
            Some(list) => list
                .as_array()
                .ok_or_else(|| invalid("template rotations must be a list"))?
                .iter()
                .map(|name| {
                    name.as_str()
                        .and_then(template::Rotation::decode)
                        .ok_or_else(|| invalid("invalid template rotation"))
                })
                .collect::<Result<Vec<_>, _>>()?,
        };
        if rotations.is_empty() {
            return Err(invalid("template rotations must not be empty"));
        }
        Ok(Self {
            template: template::template(id)?,
            rotations,
            weight: entry
                .get("weight")
                .and_then(Value::as_i64)
                .and_then(|w| i32::try_from(w).ok())
                .filter(|w| *w > 0)
                .ok_or_else(|| invalid("invalid template weight"))?,
        })
    }
}

impl Placer for TemplateFeature {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        // `WeightedList.getRandomOrThrow`.
        let mut selection = random.next_int_bounded(self.total_weight);
        let mut chosen = &self.entries[0];
        for entry in &self.entries {
            if selection < entry.weight {
                chosen = entry;
                break;
            }
            selection -= entry.weight;
        }
        let count = i32::try_from(chosen.rotations.len()).unwrap_or(1);
        let rotation =
            chosen.rotations[usize::try_from(random.next_int_bounded(count)).unwrap_or(0)];
        let size = chosen.template.raw_size();
        // `getRotatedOffset`: the rotated negative axis direction times half the size.
        let step_of = |direction: Direction, length: i32| -> (i32, i32) {
            match rotation.rotate_direction(direction) {
                Direction::North => (0, -length),
                Direction::South => (0, length),
                Direction::West => (-length, 0),
                Direction::East => (length, 0),
                _ => (0, 0),
            }
        };
        let (ax, az) = step_of(Direction::West, size.0 / 2);
        let (bx, bz) = step_of(Direction::North, size.2 / 2);
        let pos = offset(origin, ax + bx, 0, az + bz);
        let settings = template::PlaceSettings {
            rotation,
            random: template::SettingsRandom::Placement,
            processors: self.processors.clone(),
            ..template::PlaceSettings::default()
        };
        template::place_in_world(level, &chosen.template, pos, pos, &settings, random, 3).placed
    }
}
