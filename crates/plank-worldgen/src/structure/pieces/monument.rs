//! Ocean monuments (`OceanMonumentStructure` and `OceanMonumentPieces`): the room graph, the
//! one-, two- and three-room fits, the wings and the penthouse.
//!
//! **Start.** A candidate chunk keeps its start only when every noise biome within 29 blocks
//! of block (9, sea level, 9) of the chunk is in `#required_ocean_monument_surrounding`; the
//! generation point is then on top of the chunk centre (`OCEAN_FLOOR_WG`), like other
//! single-piece structures. The start has one piece, the 58 × 23 × 58 building, whose corner
//! is 29 blocks west and north of the start chunk's corner, at y 39, facing a random
//! horizontal direction.
//!
//! **Building.** The building plans its rooms when it is created, from the start random:
//! * A grid of 5 × 4 rooms on two floors plus 3 × 2 rooms on the top floor, each 8 × 4 × 8,
//!   connected to its neighbours. Grid z grows towards the building's local north. The entry
//!   room is (2, 0, 0); the top floor's room (2, 2, 0) opens up into the penthouse and the
//!   rooms (0, 1, 0) and (4, 1, 0) open south into the wings.
//! * The 2 × 2 × 2 core room takes a random column of the third row.
//! * In a shuffled order, every room tries up to five times to close a random opening; a
//!   closure is kept only when both sides still reach the entry room. The search marks
//!   rooms with an increasing scan index; a reverted closure reopens both sides, which can
//!   give a wing an opening back towards the grid.
//! * Every unclaimed room, in that order, takes the first fit that matches: two rooms east
//!   and up, two rooms north and up, two north, two east, two up, a closed top room (wet
//!   sponges), or a simple room with one of three designs.
//! * Two wing rooms (designs from one random int, the right wing using it plus one) and the
//!   penthouse.
//!
//! Only the building is saved (`id`, `BB`, `O`, `GD`; no fields of its own): vanilla rebuilds
//! the rooms after loading from the start chunk's random, which [`regenerate_after_load`]
//! mirrors.
//!
//! **Placement.** The building writes its shell (water box, wings, entrance, roof, walls,
//! pillars filled down to the ground and a water moat sloping down around it), then every
//! room intersecting the chunk. Water boxes leave ice, packed ice, blue ice and water alone
//! and put air instead of water at or above sea level. The simple rooms' centre pillar and
//! the top rooms' sponges draw from the decoration random.
//!
//! **Elder guardians.** One in the penthouse and one in each wing, spawned into the chunk
//! being decorated (`crate::structure::spawn`) after `finalizeSpawn` drew their follow-range
//! bonus and handedness from the level random (`WorldGenRegion.getRandom`). The building also
//! keeps a copy of each ([`MonumentBuilding::take_entities`]).

#![allow(
    clippy::too_many_lines,
    reason = "the room builders follow vanilla's long block-by-block layouts"
)]

use std::sync::{Arc, OnceLock};

use serde_json::Value;

use plank_game::world::Direction;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, ChunkPos};
use plank_world::HeightmapKind;

use crate::feature::level::FeatureLevel;
use crate::random::{Random, RandomSource};
use crate::structure::bbox::BoundingBox;
use crate::structure::piece::make_bounding_box;
use crate::structure::registry::biome_set;
use crate::structure::types::{BiomeSet, random_horizontal};
use crate::structure::{
    GenerationContext, GenerationStub, Piece, PieceExt, PieceHeader, PostProcessContext,
    StructureEnv, StructureError, StructureGenerator, StructureType,
};

/// The piece id of the building (`OMB`).
pub const BUILDING_ID: &str = "minecraft:omb";

/// The biome tag every biome around a monument must be in.
const SURROUNDING_TAG: &str = "#minecraft:required_ocean_monument_surrounding";

/// The radius of the surrounding biome check, in blocks.
const BIOME_RANGE_CHECK: i32 = 29;

/// The generator of `minecraft:ocean_monument`.
pub(crate) fn generator(
    kind: StructureType,
    _config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    if kind != StructureType::OceanMonument {
        return Ok(None);
    }
    let surrounding = biome_set(&Value::String(SURROUNDING_TAG.to_owned()))?;
    Ok(Some(Arc::new(MonumentGenerator { surrounding })))
}

/// `OceanMonumentStructure`.
#[derive(Debug)]
struct MonumentGenerator {
    /// `#required_ocean_monument_surrounding`.
    surrounding: BiomeSet,
}

impl MonumentGenerator {
    /// Whether every noise biome of `getBiomesWithin(x, y, z, radius)` is a surrounding biome.
    fn surrounded(&self, env: &StructureEnv<'_>, x: i32, y: i32, z: i32, radius: i32) -> bool {
        let (x0, y0, z0) = ((x - radius) >> 2, (y - radius) >> 2, (z - radius) >> 2);
        let (x1, y1, z1) = ((x + radius) >> 2, (y + radius) >> 2, (z + radius) >> 2);
        (z0..=z1).all(|qz| {
            (x0..=x1).all(|qx| {
                (y0..=y1).all(|qy| self.surrounding.contains(env.noise_biome(qx, qy, qz)))
            })
        })
    }
}

impl StructureGenerator for MonumentGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        let chunk = context.chunk;
        let env = context.env;
        if !self.surrounded(
            &env,
            chunk.x * 16 + 9,
            env.heights.sea_level,
            chunk.z * 16 + 9,
            BIOME_RANGE_CHECK,
        ) {
            return None;
        }
        if !context.could_valid_biome_exist_on_top_of_chunk_center() {
            return None;
        }
        let (x, z) = (chunk.x * 16 + 8, chunk.z * 16 + 8);
        let y = env.first_occupied_height(x, z, HeightmapKind::OceanFloorWg);
        Some(GenerationStub {
            position: BlockPos::new(x, y, z),
            generator: Box::new(move |builder, context| {
                let direction = random_horizontal(&mut context.random);
                builder.add(Box::new(MonumentBuilding::new(
                    &mut context.random,
                    chunk.x * 16 - BIOME_RANGE_CHECK,
                    chunk.z * 16 - BIOME_RANGE_CHECK,
                    direction,
                )));
            }),
        })
    }
}

/// `OceanMonumentStructure.regeneratePiecesAfterLoad`: the building of the start at `chunk`
/// rebuilt from its saved box corner (`west`, `north`) and orientation. The rooms come from
/// the start chunk's random again; a direction is drawn first, as in the original start, and
/// used only when no orientation was saved.
pub fn regenerate_after_load(
    seed: i64,
    chunk: ChunkPos,
    west: i32,
    north: i32,
    orientation: Option<Direction>,
) -> MonumentBuilding {
    let mut random = crate::structure::large_feature_random(seed, chunk);
    let drawn = random_horizontal(&mut random);
    MonumentBuilding::new(&mut random, west, north, orientation.unwrap_or(drawn))
}

// ---------------------------------------------------------------------------------------------
// Blocks

/// The states the monument places and the blocks its water boxes keep.
struct Palette {
    /// `BASE_GRAY`: prismarine.
    gray: u16,
    /// `BASE_LIGHT` (and `DOT_DECO_DATA`): prismarine bricks.
    light: u16,
    /// `BASE_BLACK`: dark prismarine.
    black: u16,
    /// `LAMP_BLOCK`: sea lantern.
    lamp: u16,
    /// `FILL_BLOCK`: water (level 0).
    water: u16,
    /// The core room's gold blocks.
    gold: u16,
    /// The top rooms' wet sponges.
    sponge: u16,
    /// `FILL_KEEP`: ice, packed ice, blue ice and water.
    keep: [u32; 4],
}

fn palette() -> &'static Palette {
    static PALETTE: OnceLock<Palette> = OnceLock::new();
    PALETTE.get_or_init(|| {
        let state = |name: &str| plank_data::blocks::default_state(name).unwrap_or(0);
        let block = |name: &str| crate::feature::blockset::block_named(name).unwrap_or(u32::MAX);
        Palette {
            gray: state("minecraft:prismarine"),
            light: state("minecraft:prismarine_bricks"),
            black: state("minecraft:dark_prismarine"),
            lamp: state("minecraft:sea_lantern"),
            water: state("minecraft:water"),
            gold: state("minecraft:gold_block"),
            sponge: state("minecraft:wet_sponge"),
            keep: [
                block("minecraft:ice"),
                block("minecraft:packed_ice"),
                block("minecraft:blue_ice"),
                block("minecraft:water"),
            ],
        }
    })
}

/// The `OceanMonumentPiece` helpers over one piece, writing into one chunk.
struct Painter<'p, 'l, 'a, P: Piece + ?Sized> {
    piece: &'p P,
    level: &'l mut FeatureLevel<'a>,
    chunk_box: BoundingBox,
}

impl<P: Piece + ?Sized> Painter<'_, '_, '_, P> {
    /// `generateBox` of one state over the local box `[x0, y0, z0, x1, y1, z1]`.
    fn fill(&mut self, [x0, y0, z0, x1, y1, z1]: [i32; 6], state: u16) {
        self.piece.generate_box(
            self.level,
            &self.chunk_box,
            (x0, y0, z0),
            (x1, y1, z1),
            state,
            state,
            false,
        );
    }

    /// [`Self::fill`] for every box of `boxes`, in order.
    fn fill_all(&mut self, boxes: &[[i32; 6]], state: u16) {
        for &bounds in boxes {
            self.fill(bounds, state);
        }
    }

    /// One slab described by its near corner and its extent on each axis.
    fn near_corner_fill(&mut self, near: [i32; 3], extent: [i32; 3], state: u16) {
        self.fill(
            [
                near[0],
                near[1],
                near[2],
                near[0] + extent[0] - 1,
                near[1] + extent[1] - 1,
                near[2] + extent[2] - 1,
            ],
            state,
        );
    }

    /// [`Self::water`] over one slab described like [`Self::near_corner_fill`].
    fn water_span(&mut self, near: [i32; 3], extent: [i32; 3]) {
        self.water([
            near[0],
            near[1],
            near[2],
            near[0] + extent[0] - 1,
            near[1] + extent[1] - 1,
            near[2] + extent[2] - 1,
        ]);
    }

    /// [`Self::fill_on_water`] over one slab described like [`Self::near_corner_fill`].
    fn on_water_span(&mut self, near: [i32; 3], extent: [i32; 3], state: u16) {
        self.fill_on_water(
            [
                near[0],
                near[1],
                near[2],
                near[0] + extent[0] - 1,
                near[1] + extent[1] - 1,
                near[2] + extent[2] - 1,
            ],
            state,
        );
    }

    /// [`Self::near_corner_fill`] for every (near corner, extent) pair, in order.
    fn spans(&mut self, slabs: &[([i32; 3], [i32; 3])], state: u16) {
        for &(near, extent) in slabs {
            self.near_corner_fill(near, extent, state);
        }
    }

    /// Single blocks at the listed points, in list order.
    fn dot_at(&mut self, state: u16, points: &[(i32, i32, i32)]) {
        for &(px, py, pz) in points {
            self.set(state, px, py, pz);
        }
    }

    /// Single blocks along a straight dotted line: `count` points starting at
    /// `start`, each `stride` past the one before.
    fn dot_run(&mut self, state: u16, start: [i32; 3], stride: [i32; 3], count: i32) {
        (0..count).for_each(|step| {
            self.set(
                state,
                start[0] + stride[0] * step,
                start[1] + stride[1] * step,
                start[2] + stride[2] * step,
            );
        });
    }

    /// Four light lines climbing away from the wall's outer edge: line `t` sits
    /// `t` blocks in from the edge and `t` blocks above the tier's lowest line,
    /// running along z from the band's start to its far end, shortened by the
    /// tier's per-step shortening.
    fn stepped_ridge(&mut self, tier: &BandTier, side: &BandSide, state: u16) {
        (0..4).for_each(|step| {
            let run = tier.ridge_far_z - tier.ridge_shrink * step - tier.start_z + 1;
            self.near_corner_fill(
                [
                    side.edge_x + side.inward * step,
                    tier.ridge_top + step,
                    tier.start_z,
                ],
                [1, 1, run],
                state,
            );
        });
    }

    /// `placeBlock` at a local position.
    fn set(&mut self, state: u16, x: i32, y: i32, z: i32) {
        self.piece
            .place_block(self.level, state, x, y, z, &self.chunk_box);
    }

    /// `generateWaterBox`: water below sea level and air from it up, keeping ice and water.
    fn water(&mut self, [x0, y0, z0, x1, y1, z1]: [i32; 6]) {
        let palette = palette();
        let sea_level = self.level.sea_level();
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    let current = self.piece.get_block(self.level, x, y, z, &self.chunk_box);
                    let block = crate::feature::blockset::block_index(current);
                    if palette.keep.contains(&block) {
                        continue;
                    }
                    let state = if self.piece.header().world_y(y) >= sea_level
                        && current != palette.water
                    {
                        0
                    } else {
                        palette.water
                    };
                    self.set(state, x, y, z);
                }
            }
        }
    }

    /// `generateBoxOnFillOnly`: `state` where the box holds still water.
    fn fill_on_water(&mut self, [x0, y0, z0, x1, y1, z1]: [i32; 6], state: u16) {
        let water = palette().water;
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    if self.piece.get_block(self.level, x, y, z, &self.chunk_box) == water {
                        self.set(state, x, y, z);
                    }
                }
            }
        }
    }

    /// `generateDefaultFloor` of the 8 × 8 room at (`dx`, `dz`): solid, or with a hole and a
    /// light rim when the room opens downwards.
    fn floor(&mut self, dx: i32, dz: i32, down_opening: bool) {
        let palette = palette();
        if down_opening {
            for [x0, z0, x1, z1] in [[0, 0, 2, 7], [5, 0, 7, 7], [3, 0, 4, 2], [3, 5, 4, 7]] {
                self.fill([dx + x0, 0, dz + z0, dx + x1, 0, dz + z1], palette.gray);
            }
            for [x0, z0, x1, z1] in [[3, 2, 4, 2], [3, 5, 4, 5], [2, 3, 2, 4], [5, 3, 5, 4]] {
                self.fill([dx + x0, 0, dz + z0, dx + x1, 0, dz + z1], palette.light);
            }
        } else {
            self.fill([dx, 0, dz, dx + 7, 0, dz + 7], palette.gray);
        }
    }

    /// `chunkIntersects`: whether the local columns `x0..=x1`, `z0..=z1` meet the chunk.
    fn intersects(&self, x0: i32, z0: i32, x1: i32, z1: i32) -> bool {
        let header = self.piece.header();
        let (ax, az) = (header.world_x(x0, z0), header.world_z(x0, z0));
        let (bx, bz) = (header.world_x(x1, z1), header.world_z(x1, z1));
        self.chunk_box
            .intersects_xz(ax.min(bx), az.min(bz), ax.max(bx), az.max(bz))
    }

    /// `spawnElder`: records an elder guardian at the local position when it is in the
    /// chunk, drawing what `finalizeSpawn` draws from the level random.
    fn elder(&mut self, x: i32, y: i32, z: i32, entities: &mut Vec<Compound>) {
        let pos = self.piece.header().world_pos(x, y, z);
        if !self.chunk_box.is_inside(pos) {
            return;
        }
        // An elder guardian is persistent from its creation.
        let elder = crate::structure::spawn::structure_mob(
            self.level,
            "minecraft:elder_guardian",
            pos,
            crate::structure::spawn::Place::Elsewhere,
        );
        self.level.add_entity(elder.clone());
        entities.push(elder);
    }

    /// One wall band along z, shared by the three wall tiers: a grey floor slab,
    /// the water above it, the grey trim strip on the inner side, the climbing
    /// light lines, and the dotted deco row. `tier` carries what changes between
    /// tiers and `side` what changes between the two sides of the building.
    /// Placement order matters: trim before the climbing lines, dots after them,
    /// and the crossed grey pair (where a tier has one) last of all.
    fn paint_side_band(&mut self, tier: &BandTier, side: &BandSide) {
        if !self.intersects(side.guard[0], side.guard[1], side.guard[2], side.guard[3]) {
            return;
        }
        let pal = palette();
        let band_width = 7;
        let trim_width = 3;
        self.near_corner_fill(
            [side.floor_x, 0, tier.start_z],
            [band_width, 1, side.floor_depth],
            pal.gray,
        );
        self.water_span(
            [side.floor_x, 1, tier.water_start_z],
            [
                band_width,
                tier.water_top,
                side.floor_depth + tier.start_z - tier.water_start_z,
            ],
        );
        self.near_corner_fill(
            [side.trim_x, tier.trim_y, tier.trim_start_z],
            [trim_width, 1, tier.trim_depth],
            pal.gray,
        );
        if tier.bright_strip {
            self.near_corner_fill(
                [side.trim_x, tier.trim_y, tier.start_z],
                [trim_width, 1, 1],
                pal.light,
            );
        }
        self.stepped_ridge(tier, side, pal.light);
        let dot_x = side.edge_x + side.inward * 5;
        self.dot_run(
            pal.light,
            [dot_x, tier.dot_y, tier.dot_start_z],
            [0, 0, 3],
            tier.dot_count,
        );
        if let Some(extra_z) = tier.extra_dot_z {
            self.set(pal.light, dot_x, tier.dot_y, extra_z);
        }
        if side.repeat_ridge {
            self.stepped_ridge(tier, side, pal.light);
        }
        if let Some(cross_z) = tier.pair_z {
            self.near_corner_fill([side.trim_x, 1, cross_z], [trim_width, 3, 1], pal.gray);
            self.near_corner_fill([dot_x, 1, cross_z - 1], [1, 3, 3], pal.gray);
        }
    }
}

/// What a wall tier adds to its two side bands.
struct BandTier {
    /// The z the bands start at.
    start_z: i32,
    /// The water extent upward from y 1.
    water_top: i32,
    /// The z the water starts at (one past the floor on the top tier).
    water_start_z: i32,
    /// The trim strip's height and z run.
    trim_y: i32,
    trim_start_z: i32,
    trim_depth: i32,
    /// A single bright trim row at the band's start, before the climbing lines.
    bright_strip: bool,
    /// The climbing lines: height of the lowest, far z, and per-step shortening.
    ridge_top: i32,
    ridge_far_z: i32,
    ridge_shrink: i32,
    /// The dotted deco row: height, first z, and how many dots.
    dot_y: i32,
    dot_start_z: i32,
    dot_count: i32,
    /// One extra dot past the row, where a tier has one.
    extra_dot_z: Option<i32>,
    /// The z of the crossed pair painted last, where a tier has one.
    pair_z: Option<i32>,
}

/// One side of a wall band: its guard box, floor column, trim column, outer
/// edge and inward step, and whether the climbing lines are painted twice.
struct BandSide {
    /// The chunk-intersection guard box (x0, z0, x1, z1).
    guard: [i32; 4],
    floor_x: i32,
    floor_depth: i32,
    trim_x: i32,
    edge_x: i32,
    inward: i32,
    repeat_ridge: bool,
}

/// The NBT of an elder guardian spawned by a monument at `pos`: centred on the block, facing
/// south, at full health (80), persistent, with the follow-range bonus and handedness its
/// `finalizeSpawn` drew. No `UUID`: the entity gets one when it is created.
pub fn elder_guardian_nbt(pos: BlockPos, follow_range_bonus: f64, left_handed: bool) -> Compound {
    let modifier = Compound::new()
        .with("id", "minecraft:random_spawn_bonus")
        .with("amount", follow_range_bonus)
        .with("operation", "add_multiplied_base");
    let follow_range = Compound::new()
        .with("id", "minecraft:follow_range")
        .with("base", 16.0)
        .with("modifiers", Tag::List(vec![Tag::Compound(modifier)]));
    Compound::new()
        .with("id", "minecraft:elder_guardian")
        .with(
            "Pos",
            Tag::List(vec![
                Tag::Double(f64::from(pos.x) + 0.5),
                Tag::Double(f64::from(pos.y)),
                Tag::Double(f64::from(pos.z) + 0.5),
            ]),
        )
        .with("Motion", Tag::List(vec![Tag::Double(0.0); 3]))
        .with("Rotation", Tag::List(vec![Tag::Float(0.0); 2]))
        .with("Health", 80.0f32)
        .with("PersistenceRequired", true)
        .with("LeftHanded", left_handed)
        .with("attributes", Tag::List(vec![Tag::Compound(follow_range)]))
}

// ---------------------------------------------------------------------------------------------
// Room graph

/// `Direction.get3DDataValue()` of the six faces.
const DOWN: usize = 0;
const UP: usize = 1;
const NORTH: usize = 2;
const SOUTH: usize = 3;
const WEST: usize = 4;
const EAST: usize = 5;

/// The grid step of each face, in `Direction.values()` order.
const FACE_STEPS: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

/// The opposite face.
const fn opposite(face: usize) -> usize {
    face ^ 1
}

/// `getRoomIndex(x, y, z)`.
const fn room_index(x: i32, y: i32, z: i32) -> i32 {
    y * 25 + z * 5 + x
}

/// A grid index as an array slot.
fn slot(index: i32) -> usize {
    usize::try_from(index).unwrap_or(0)
}

/// The index of the room under the penthouse.
const TOP_CONNECT_INDEX: i32 = room_index(2, 2, 0);
/// The index of the room opening into the left wing.
const LEFT_WING_CONNECT_INDEX: i32 = room_index(0, 1, 0);
/// The index of the room opening into the right wing.
const RIGHT_WING_CONNECT_INDEX: i32 = room_index(4, 1, 0);
/// The entry room's index.
const SOURCE_INDEX: i32 = room_index(2, 0, 0);

/// `RoomDefinition`.
#[derive(Debug, Clone)]
struct RoomDef {
    /// The grid index (`y * 25 + z * 5 + x`), or 1001-1003 for the wings and the penthouse.
    index: i32,
    /// The neighbour behind each face (an index into the graph).
    connections: [Option<usize>; 6],
    /// Whether each face is open.
    has_opening: [bool; 6],
    claimed: bool,
    is_source: bool,
    scan_index: i32,
}

impl RoomDef {
    fn new(index: i32) -> Self {
        Self {
            index,
            connections: [None; 6],
            has_opening: [false; 6],
            claimed: false,
            is_source: false,
            scan_index: 0,
        }
    }

    /// `isSpecial()`: a wing or the penthouse.
    const fn is_special(&self) -> bool {
        self.index >= 75
    }

    /// `countOpenings()`.
    fn count_openings(&self) -> usize {
        self.has_opening.iter().filter(|&&open| open).count()
    }

    /// The room's floor in the grid (`index / 25`).
    const fn floor_level(&self) -> i32 {
        self.index / 25
    }
}

/// The rooms, linked by index.
#[derive(Debug, Clone, Default)]
struct RoomGraph {
    rooms: Vec<RoomDef>,
}

impl RoomGraph {
    fn add(&mut self, index: i32) -> usize {
        self.rooms.push(RoomDef::new(index));
        self.rooms.len() - 1
    }

    /// `setConnection(face, other)`: links both ways.
    fn connect(&mut self, room: usize, face: usize, other: usize) {
        self.rooms[room].connections[face] = Some(other);
        self.rooms[other].connections[opposite(face)] = Some(room);
    }

    /// The neighbour behind `face`.
    fn link(&self, room: usize, face: usize) -> Option<usize> {
        self.rooms[room].connections[face]
    }

    /// The room reached from `room` through `faces`, in order.
    fn walk(&self, room: usize, faces: &[usize]) -> Option<usize> {
        faces
            .iter()
            .try_fold(room, |room, &face| self.link(room, face))
    }

    /// Claims the room reached through `faces` (nothing when the path is broken).
    fn claim(&mut self, room: usize, faces: &[usize]) {
        if let Some(target) = self.walk(room, faces) {
            self.rooms[target].claimed = true;
        }
    }

    /// The face is open and its neighbour unclaimed.
    fn open_unclaimed(&self, room: usize, face: usize) -> bool {
        self.rooms[room].has_opening[face]
            && self
                .link(room, face)
                .is_some_and(|other| !self.rooms[other].claimed)
    }

    /// `updateOpenings()`: every connected face is open.
    fn update_openings(&mut self, room: usize) {
        let def = &mut self.rooms[room];
        for face in 0..6 {
            def.has_opening[face] = def.connections[face].is_some();
        }
    }

    /// Whether the entry room is reachable from `room` through open faces,
    /// marking visited rooms with `scan`.
    fn find_source(&mut self, room: usize, scan: i32) -> bool {
        self.reach_entry(room, scan)
    }

    /// The reachability walk behind [`Self::find_source`]. Order matters: the
    /// entry test comes before marking (the entry room itself is never
    /// marked), marking comes before any neighbour is explored, faces are
    /// tried in order, and the walk stops at the first successful face.
    fn reach_entry(&mut self, from: usize, stamp: i32) -> bool {
        let is_entry = self.rooms[from].is_source;
        let linked = self.rooms[from].connections;
        let opened = self.rooms[from].has_opening;
        is_entry || {
            self.rooms[from].scan_index = stamp;
            (0..FACE_STEPS.len()).any(|via| {
                linked[via].is_some_and(|next_room| {
                    let unvisited = self.rooms[next_room].scan_index != stamp;
                    opened[via] && unvisited && self.reach_entry(next_room, stamp)
                })
            })
        }
    }
}

/// The planned rooms: the graph, the entry and core rooms and the fitting order (the
/// shuffled grid rooms, then the penthouse and the two wings).
struct RoomPlan {
    graph: RoomGraph,
    source: usize,
    core: usize,
    order: Vec<usize>,
}

/// The planned room graph: the linked rooms, the entry and core rooms, and
/// the order the fitting step visits them in.
fn generate_room_graph(random: &mut Random) -> RoomPlan {
    plan_room_graph(random)
}

/// Plans the room graph from `random`. The phases run in a fixed order and
/// the random draws inside them are load-bearing (see the notes at the core
/// pick, the shuffle and the closing attempts).
fn plan_room_graph(random: &mut Random) -> RoomPlan {
    let mut graph = RoomGraph::default();
    let mut grid: [Option<usize>; 75] = [None; 75];
    // Room creation, floor by floor: two full floors, then the narrower top
    // floor. Creation order matters: it fixes each room's place in the graph.
    for (level, cols, rows) in [(0, 0..5, 0..4), (1, 0..5, 0..4), (2, 1..4, 0..2)] {
        for col in cols {
            for row in rows.clone() {
                let index = room_index(col, level, row);
                grid[slot(index)] = Some(graph.add(index));
            }
        }
    }
    let at = |index: i32| grid[slot(index)].unwrap_or(0);
    let source = at(SOURCE_INDEX);

    // Neighbour connections in column, row, level order, faces in grid order.
    for col in 0..5 {
        for row in 0..5 {
            for level in 0..3 {
                let Some(room) = grid[slot(room_index(col, level, row))] else {
                    continue;
                };
                for (face, (step_col, step_level, step_row)) in FACE_STEPS.into_iter().enumerate() {
                    let (next_col, next_level, next_row) =
                        (col + step_col, level + step_level, row + step_row);
                    if !(0..5).contains(&next_col)
                        || !(0..5).contains(&next_row)
                        || !(0..3).contains(&next_level)
                    {
                        continue;
                    }
                    let Some(partner) = grid[slot(room_index(next_col, next_level, next_row))]
                    else {
                        continue;
                    };
                    // Grid rows run opposite to local north, so a step in the
                    // row direction links through the swapped face.
                    let via = if next_row == row {
                        face
                    } else {
                        opposite(face)
                    };
                    graph.connect(room, via, partner);
                }
            }
        }
    }

    // The three special rooms, appended after the grid rooms and claimed.
    let crown = graph.add(1003);
    let west_flank = graph.add(1001);
    let east_flank = graph.add(1002);
    graph.connect(at(TOP_CONNECT_INDEX), UP, crown);
    graph.connect(at(LEFT_WING_CONNECT_INDEX), SOUTH, west_flank);
    graph.connect(at(RIGHT_WING_CONNECT_INDEX), SOUTH, east_flank);
    graph.rooms[crown].claimed = true;
    graph.rooms[west_flank].claimed = true;
    graph.rooms[east_flank].claimed = true;
    graph.rooms[source].is_source = true;

    // Draw order matters: the core column is the first draw of the plan,
    // taken before the fitting order is shuffled below.
    let core = at(room_index(random.next_int_bounded(4), 0, 2));
    // The core's claimed neighbourhood: every room reachable by these paths.
    for path in [
        &[][..],
        &[EAST],
        &[NORTH],
        &[EAST, NORTH],
        &[UP],
        &[EAST, UP],
        &[NORTH, UP],
        &[EAST, NORTH, UP],
    ] {
        graph.claim(core, path);
    }

    // Openings follow the connections, grid rooms first, then the crown room.
    let mut order: Vec<usize> = grid.iter().flatten().copied().collect();
    for &room in &order {
        graph.update_openings(room);
    }
    graph.update_openings(crown);
    // Draw order matters: the shuffle comes before any closing attempt draws.
    crate::structure::shuffle(&mut order, random);

    // Closing attempts, in shuffled order. Each attempt draws its face first;
    // a closure is kept only when both sides still reach the entry room, and
    // the scan stamps advance in the same short-circuit order either way.
    let mut stamp = 1;
    for &room in &order {
        let mut shut = 0;
        (0..5).for_each(|_| {
            if shut >= 2 {
                return;
            }
            let side = usize::try_from(random.next_int_bounded(6)).unwrap_or(0);
            if !graph.rooms[room].has_opening[side] {
                return;
            }
            let Some(partner) = graph.link(room, side) else {
                return;
            };
            let reverse_side = opposite(side);
            graph.rooms[room].has_opening[side] = false;
            graph.rooms[partner].has_opening[reverse_side] = false;
            let first_stamp = stamp;
            stamp += 1;
            let holds = graph.find_source(room, first_stamp) && {
                let second_stamp = stamp;
                stamp += 1;
                graph.find_source(partner, second_stamp)
            };
            if holds {
                shut += 1;
            } else {
                graph.rooms[room].has_opening[side] = true;
                graph.rooms[partner].has_opening[reverse_side] = true;
            }
        });
    }

    // The special rooms are visited last, after every shuffled grid room.
    order.extend([crown, west_flank, east_flank]);
    RoomPlan {
        graph,
        source,
        core,
        order,
    }
}

/// `MonumentRoomFitter`, in the order the building tries them.
#[derive(Debug, Clone, Copy)]
enum Fitter {
    DoubleXY,
    DoubleYZ,
    DoubleZ,
    DoubleX,
    DoubleY,
    SimpleTop,
    Simple,
}

impl Fitter {
    const ALL: [Self; 7] = [
        Self::DoubleXY,
        Self::DoubleYZ,
        Self::DoubleZ,
        Self::DoubleX,
        Self::DoubleY,
        Self::SimpleTop,
        Self::Simple,
    ];

    /// `fits(definition)`.
    fn fits(self, graph: &RoomGraph, room: usize) -> bool {
        let def = &graph.rooms[room];
        match self {
            Self::DoubleXY => {
                graph.open_unclaimed(room, EAST)
                    && graph.open_unclaimed(room, UP)
                    && graph
                        .link(room, EAST)
                        .is_some_and(|east| graph.open_unclaimed(east, UP))
            }
            Self::DoubleYZ => {
                graph.open_unclaimed(room, NORTH)
                    && graph.open_unclaimed(room, UP)
                    && graph
                        .link(room, NORTH)
                        .is_some_and(|north| graph.open_unclaimed(north, UP))
            }
            Self::DoubleZ => graph.open_unclaimed(room, NORTH),
            Self::DoubleX => graph.open_unclaimed(room, EAST),
            Self::DoubleY => graph.open_unclaimed(room, UP),
            Self::SimpleTop => {
                !def.has_opening[WEST]
                    && !def.has_opening[EAST]
                    && !def.has_opening[NORTH]
                    && !def.has_opening[SOUTH]
                    && !def.has_opening[UP]
            }
            Self::Simple => true,
        }
    }

    /// `create(orientation, definition, random)`: claims the rooms the piece covers and
    /// returns its kind and room (a simple room draws its design).
    fn create(self, graph: &mut RoomGraph, room: usize, random: &mut Random) -> (PartKind, usize) {
        match self {
            Self::DoubleXY => {
                for path in [&[][..], &[EAST], &[UP], &[EAST, UP]] {
                    graph.claim(room, path);
                }
                (PartKind::DoubleXY, room)
            }
            Self::DoubleYZ => {
                for path in [&[][..], &[NORTH], &[UP], &[NORTH, UP]] {
                    graph.claim(room, path);
                }
                (PartKind::DoubleYZ, room)
            }
            Self::DoubleZ => {
                let source = if graph.open_unclaimed(room, NORTH) {
                    room
                } else {
                    graph.link(room, SOUTH).unwrap_or(room)
                };
                graph.claim(source, &[]);
                graph.claim(source, &[NORTH]);
                (PartKind::DoubleZ, source)
            }
            Self::DoubleX => {
                graph.claim(room, &[]);
                graph.claim(room, &[EAST]);
                (PartKind::DoubleX, room)
            }
            Self::DoubleY => {
                graph.claim(room, &[]);
                graph.claim(room, &[UP]);
                (PartKind::DoubleY, room)
            }
            Self::SimpleTop => {
                graph.claim(room, &[]);
                (PartKind::SimpleTop, room)
            }
            Self::Simple => {
                graph.claim(room, &[]);
                let design = random.next_int_bounded(3);
                (PartKind::Simple { design }, room)
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Pieces

/// The kind of a building part (one `OceanMonumentPiece` subclass).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartKind {
    /// `OceanMonumentEntryRoom` (`OMEntry`).
    Entry,
    /// `OceanMonumentCoreRoom` (`OMCR`), 2 × 2 × 2 rooms.
    Core,
    /// `OceanMonumentDoubleXRoom` (`OMDXR`).
    DoubleX,
    /// `OceanMonumentDoubleXYRoom` (`OMDXYR`).
    DoubleXY,
    /// `OceanMonumentDoubleYRoom` (`OMDYR`).
    DoubleY,
    /// `OceanMonumentDoubleYZRoom` (`OMDYZR`).
    DoubleYZ,
    /// `OceanMonumentDoubleZRoom` (`OMDZR`).
    DoubleZ,
    /// `OceanMonumentSimpleRoom` (`OMSimple`) with its design (0..3).
    Simple {
        /// `mainDesign`.
        design: i32,
    },
    /// `OceanMonumentSimpleTopRoom` (`OMSimpleT`).
    SimpleTop,
    /// `OceanMonumentWingRoom` (`OMWR`) with its design (0 or 1).
    Wing {
        /// `mainDesign`.
        design: i32,
    },
    /// `OceanMonumentPenthouse` (`OMPenthouse`).
    Penthouse,
}

impl PartKind {
    /// The piece id.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Entry => "minecraft:omentry",
            Self::Core => "minecraft:omcr",
            Self::DoubleX => "minecraft:omdxr",
            Self::DoubleXY => "minecraft:omdxyr",
            Self::DoubleY => "minecraft:omdyr",
            Self::DoubleYZ => "minecraft:omdyzr",
            Self::DoubleZ => "minecraft:omdzr",
            Self::Simple { .. } => "minecraft:omsimple",
            Self::SimpleTop => "minecraft:omsimplet",
            Self::Wing { .. } => "minecraft:omwr",
            Self::Penthouse => "minecraft:ompenthouse",
        }
    }

    /// The size of a grid room piece in rooms (width, height, depth).
    const fn rooms(self) -> (i32, i32, i32) {
        match self {
            Self::Core => (2, 2, 2),
            Self::DoubleX => (2, 1, 1),
            Self::DoubleXY => (2, 2, 1),
            Self::DoubleY => (1, 2, 1),
            Self::DoubleYZ => (1, 2, 2),
            Self::DoubleZ => (1, 1, 2),
            _ => (1, 1, 1),
        }
    }
}

/// The box of a grid room piece (`OceanMonumentPiece.makeBoundingBox`), relative to the
/// grid's origin.
fn room_box(direction: Direction, index: i32, kind: PartKind) -> BoundingBox {
    let (width, height, depth) = kind.rooms();
    let (x, z, y) = (index % 5, index / 5 % 5, index / 25);
    let bbox = make_bounding_box(0, 0, 0, direction, width * 8, height * 4, depth * 8);
    match direction {
        Direction::North => bbox.moved(x * 8, y * 4, -(z + depth) * 8 + 1),
        Direction::South => bbox.moved(x * 8, y * 4, z * 8),
        Direction::West => bbox.moved(-(z + depth) * 8 + 1, y * 4, x * 8),
        _ => bbox.moved(z * 8, y * 4, x * 8),
    }
}

/// One part of the building: a grid room, a wing or the penthouse. Parts are not saved
/// (vanilla rebuilds them after loading).
#[derive(Debug, Clone)]
pub struct MonumentPart {
    header: PieceHeader,
    kind: PartKind,
    /// The room in `graph` (grid rooms only).
    room: Option<usize>,
    graph: Arc<RoomGraph>,
}

impl MonumentPart {
    /// The part's kind.
    pub const fn kind(&self) -> PartKind {
        self.kind
    }

    /// The part's grid room index (`y * 25 + z * 5 + x`); `None` for wings and the penthouse.
    pub fn room_index(&self) -> Option<i32> {
        self.room.map(|room| self.graph.rooms[room].index)
    }

    /// The face openings of the part's room, in `get3DDataValue` order.
    pub fn openings(&self) -> Option<[bool; 6]> {
        self.room.map(|room| self.graph.rooms[room].has_opening)
    }

    fn def(&self, room: usize) -> &RoomDef {
        &self.graph.rooms[room]
    }

    /// `postProcess`, recording elder guardians into `entities`.
    fn build(&self, context: &mut PostProcessContext<'_, '_>, entities: &mut Vec<Compound>) {
        let mut painter = Painter {
            piece: self,
            level: &mut *context.level,
            chunk_box: context.chunk_box,
        };
        let random = &mut *context.random;
        match self.kind {
            PartKind::Entry => self.entry(&mut painter),
            PartKind::Core => core_room(&mut painter),
            PartKind::DoubleX => self.double_x(&mut painter),
            PartKind::DoubleXY => self.double_xy(&mut painter),
            PartKind::DoubleY => self.double_y(&mut painter),
            PartKind::DoubleYZ => self.double_yz(&mut painter),
            PartKind::DoubleZ => self.double_z(&mut painter),
            PartKind::Simple { design } => self.simple(&mut painter, random, design),
            PartKind::SimpleTop => self.simple_top(&mut painter, random),
            PartKind::Wing { design } => wing_room(&mut painter, design, entities),
            PartKind::Penthouse => penthouse(&mut painter, entities),
        }
    }

    /// The common start of the grid rooms: the floor when above the ground floor and the
    /// ceiling when nothing is above (`fill_on_water` over `ceiling`).
    fn floor_and_ceiling(&self, painter: &mut Painter<'_, '_, '_, Self>, ceiling: [i32; 6]) {
        let Some(room) = self.room else { return };
        let def = self.def(room);
        if def.floor_level() > 0 {
            painter.floor(0, 0, def.has_opening[DOWN]);
        }
        if def.connections[UP].is_none() {
            painter.fill_on_water(ceiling, palette().gray);
        }
    }

    fn entry(&self, p: &mut Painter<'_, '_, '_, Self>) {
        let Some(room) = self.room else { return };
        let def = self.def(room);
        p.fill_all(
            &[
                [0, 3, 0, 2, 3, 7],
                [5, 3, 0, 7, 3, 7],
                [0, 2, 0, 1, 2, 7],
                [6, 2, 0, 7, 2, 7],
                [0, 1, 0, 0, 1, 7],
                [7, 1, 0, 7, 1, 7],
                [0, 1, 7, 7, 3, 7],
                [1, 1, 0, 2, 3, 0],
                [5, 1, 0, 6, 3, 0],
            ],
            palette().light,
        );
        if def.has_opening[NORTH] {
            p.water([3, 1, 7, 4, 2, 7]);
        }
        if def.has_opening[WEST] {
            p.water([0, 1, 3, 1, 2, 4]);
        }
        if def.has_opening[EAST] {
            p.water([6, 1, 3, 7, 2, 4]);
        }
    }

    fn double_x(&self, p: &mut Painter<'_, '_, '_, Self>) {
        let Some(west) = self.room else { return };
        let Some(east) = self.graph.link(west, EAST) else {
            return;
        };
        let (k, w, e) = (palette(), self.def(west), self.def(east));
        if w.floor_level() > 0 {
            p.floor(8, 0, e.has_opening[DOWN]);
            p.floor(0, 0, w.has_opening[DOWN]);
        }
        if w.connections[UP].is_none() {
            p.fill_on_water([1, 4, 1, 7, 4, 6], k.gray);
        }
        if e.connections[UP].is_none() {
            p.fill_on_water([8, 4, 1, 14, 4, 6], k.gray);
        }
        for (y, state) in [(3, k.light), (2, k.gray), (1, k.light)] {
            p.fill_all(
                &[
                    [0, y, 0, 0, y, 7],
                    [15, y, 0, 15, y, 7],
                    [1, y, 0, 15, y, 0],
                    [1, y, 7, 14, y, 7],
                ],
                state,
            );
        }
        p.fill([5, 1, 0, 10, 1, 4], k.light);
        p.fill([6, 2, 0, 9, 2, 3], k.gray);
        p.fill([5, 3, 0, 10, 3, 4], k.light);
        p.set(k.lamp, 6, 2, 3);
        p.set(k.lamp, 9, 2, 3);
        door_waters(
            p,
            w,
            &[
                (SOUTH, [3, 1, 0, 4, 2, 0]),
                (NORTH, [3, 1, 7, 4, 2, 7]),
                (WEST, [0, 1, 3, 0, 2, 4]),
            ],
        );
        door_waters(
            p,
            e,
            &[
                (SOUTH, [11, 1, 0, 12, 2, 0]),
                (NORTH, [11, 1, 7, 12, 2, 7]),
                (EAST, [15, 1, 3, 15, 2, 4]),
            ],
        );
    }

    fn double_xy(&self, p: &mut Painter<'_, '_, '_, Self>) {
        let Some(west) = self.room else { return };
        let graph = &self.graph;
        let (Some(east), Some(west_up)) = (graph.link(west, EAST), graph.link(west, UP)) else {
            return;
        };
        let Some(east_up) = graph.link(east, UP) else {
            return;
        };
        let k = palette();
        let (w, e, wu, eu) = (
            self.def(west),
            self.def(east),
            self.def(west_up),
            self.def(east_up),
        );
        if w.floor_level() > 0 {
            p.floor(8, 0, e.has_opening[DOWN]);
            p.floor(0, 0, w.has_opening[DOWN]);
        }
        if wu.connections[UP].is_none() {
            p.fill_on_water([1, 8, 1, 7, 8, 6], k.gray);
        }
        if eu.connections[UP].is_none() {
            p.fill_on_water([8, 8, 1, 14, 8, 6], k.gray);
        }
        for y in 1..=7 {
            let state = if y == 2 || y == 6 { k.gray } else { k.light };
            p.fill_all(
                &[
                    [0, y, 0, 0, y, 7],
                    [15, y, 0, 15, y, 7],
                    [1, y, 0, 15, y, 0],
                    [1, y, 7, 14, y, 7],
                ],
                state,
            );
        }
        p.fill_all(
            &[
                [2, 1, 3, 2, 7, 4],
                [3, 1, 2, 4, 7, 2],
                [3, 1, 5, 4, 7, 5],
                [13, 1, 3, 13, 7, 4],
                [11, 1, 2, 12, 7, 2],
                [11, 1, 5, 12, 7, 5],
                [5, 1, 3, 5, 3, 4],
                [10, 1, 3, 10, 3, 4],
                [5, 7, 2, 10, 7, 5],
                [5, 5, 2, 5, 7, 2],
                [10, 5, 2, 10, 7, 2],
                [5, 5, 5, 5, 7, 5],
                [10, 5, 5, 10, 7, 5],
            ],
            k.light,
        );
        for (x, z) in [(6, 2), (9, 2), (6, 5), (9, 5)] {
            p.set(k.light, x, 6, z);
        }
        p.fill([5, 4, 3, 6, 4, 4], k.light);
        p.fill([9, 4, 3, 10, 4, 4], k.light);
        for (x, z) in [(5, 2), (5, 5), (10, 2), (10, 5)] {
            p.set(k.lamp, x, 4, z);
        }
        door_waters(
            p,
            w,
            &[
                (SOUTH, [3, 1, 0, 4, 2, 0]),
                (NORTH, [3, 1, 7, 4, 2, 7]),
                (WEST, [0, 1, 3, 0, 2, 4]),
            ],
        );
        door_waters(
            p,
            e,
            &[
                (SOUTH, [11, 1, 0, 12, 2, 0]),
                (NORTH, [11, 1, 7, 12, 2, 7]),
                (EAST, [15, 1, 3, 15, 2, 4]),
            ],
        );
        door_waters(
            p,
            wu,
            &[
                (SOUTH, [3, 5, 0, 4, 6, 0]),
                (NORTH, [3, 5, 7, 4, 6, 7]),
                (WEST, [0, 5, 3, 0, 6, 4]),
            ],
        );
        door_waters(
            p,
            eu,
            &[
                (SOUTH, [11, 5, 0, 12, 6, 0]),
                (NORTH, [11, 5, 7, 12, 6, 7]),
                (EAST, [15, 5, 3, 15, 6, 4]),
            ],
        );
    }

    fn double_y(&self, p: &mut Painter<'_, '_, '_, Self>) {
        let Some(room) = self.room else { return };
        let Some(above) = self.graph.link(room, UP) else {
            return;
        };
        let k = palette();
        let def = self.def(room);
        if def.floor_level() > 0 {
            p.floor(0, 0, def.has_opening[DOWN]);
        }
        if self.def(above).connections[UP].is_none() {
            p.fill_on_water([1, 8, 1, 6, 8, 6], k.gray);
        }
        p.fill_all(
            &[
                [0, 4, 0, 0, 4, 7],
                [7, 4, 0, 7, 4, 7],
                [1, 4, 0, 6, 4, 0],
                [1, 4, 7, 6, 4, 7],
                [2, 4, 1, 2, 4, 2],
                [1, 4, 2, 1, 4, 2],
                [5, 4, 1, 5, 4, 2],
                [6, 4, 2, 6, 4, 2],
                [2, 4, 5, 2, 4, 6],
                [1, 4, 5, 1, 4, 5],
                [5, 4, 5, 5, 4, 6],
                [6, 4, 5, 6, 4, 5],
            ],
            k.light,
        );
        for (y, level) in [(1, room), (5, above)] {
            let open = self.def(level).has_opening;
            // The z = 0, z = 7, x = 0 and x = 7 walls: a door frame when open, otherwise a
            // light wall with a gray middle row.
            for (face, z) in [(SOUTH, 0), (NORTH, 7)] {
                if open[face] {
                    p.fill([2, y, z, 2, y + 2, z], k.light);
                    p.fill([5, y, z, 5, y + 2, z], k.light);
                    p.fill([3, y + 2, z, 4, y + 2, z], k.light);
                } else {
                    p.fill([0, y, z, 7, y + 2, z], k.light);
                    p.fill([0, y + 1, z, 7, y + 1, z], k.gray);
                }
            }
            for (face, x) in [(WEST, 0), (EAST, 7)] {
                if open[face] {
                    p.fill([x, y, 2, x, y + 2, 2], k.light);
                    p.fill([x, y, 5, x, y + 2, 5], k.light);
                    p.fill([x, y + 2, 3, x, y + 2, 4], k.light);
                } else {
                    p.fill([x, y, 0, x, y + 2, 7], k.light);
                    p.fill([x, y + 1, 0, x, y + 1, 7], k.gray);
                }
            }
        }
    }

    fn double_yz(&self, p: &mut Painter<'_, '_, '_, Self>) {
        let Some(south) = self.room else { return };
        let graph = &self.graph;
        let (Some(north), Some(south_up)) = (graph.link(south, NORTH), graph.link(south, UP))
        else {
            return;
        };
        let Some(north_up) = graph.link(north, UP) else {
            return;
        };
        let k = palette();
        let (s, n, su, nu) = (
            self.def(south),
            self.def(north),
            self.def(south_up),
            self.def(north_up),
        );
        if s.floor_level() > 0 {
            p.floor(0, 8, n.has_opening[DOWN]);
            p.floor(0, 0, s.has_opening[DOWN]);
        }
        if su.connections[UP].is_none() {
            p.fill_on_water([1, 8, 1, 6, 8, 7], k.gray);
        }
        if nu.connections[UP].is_none() {
            p.fill_on_water([1, 8, 8, 6, 8, 14], k.gray);
        }
        for y in 1..=7 {
            let state = if y == 2 || y == 6 { k.gray } else { k.light };
            p.fill_all(
                &[
                    [0, y, 0, 0, y, 15],
                    [7, y, 0, 7, y, 15],
                    [1, y, 0, 6, y, 0],
                    [1, y, 15, 6, y, 15],
                ],
                state,
            );
        }
        for y in 1..=7 {
            let state = if y == 2 || y == 6 { k.lamp } else { k.black };
            p.fill([3, y, 7, 4, y, 8], state);
        }
        door_waters(
            p,
            s,
            &[
                (SOUTH, [3, 1, 0, 4, 2, 0]),
                (EAST, [7, 1, 3, 7, 2, 4]),
                (WEST, [0, 1, 3, 0, 2, 4]),
            ],
        );
        door_waters(
            p,
            n,
            &[
                (NORTH, [3, 1, 15, 4, 2, 15]),
                (WEST, [0, 1, 11, 0, 2, 12]),
                (EAST, [7, 1, 11, 7, 2, 12]),
            ],
        );
        if su.has_opening[SOUTH] {
            p.water([3, 5, 0, 4, 6, 0]);
        }
        if su.has_opening[EAST] {
            p.water([7, 5, 3, 7, 6, 4]);
            p.fill_all(
                &[[5, 4, 2, 6, 4, 5], [6, 1, 2, 6, 3, 2], [6, 1, 5, 6, 3, 5]],
                k.light,
            );
        }
        if su.has_opening[WEST] {
            p.water([0, 5, 3, 0, 6, 4]);
            p.fill_all(
                &[[1, 4, 2, 2, 4, 5], [1, 1, 2, 1, 3, 2], [1, 1, 5, 1, 3, 5]],
                k.light,
            );
        }
        if nu.has_opening[NORTH] {
            p.water([3, 5, 15, 4, 6, 15]);
        }
        if nu.has_opening[WEST] {
            p.water([0, 5, 11, 0, 6, 12]);
            p.fill_all(
                &[
                    [1, 4, 10, 2, 4, 13],
                    [1, 1, 10, 1, 3, 10],
                    [1, 1, 13, 1, 3, 13],
                ],
                k.light,
            );
        }
        if nu.has_opening[EAST] {
            p.water([7, 5, 11, 7, 6, 12]);
            p.fill_all(
                &[
                    [5, 4, 10, 6, 4, 13],
                    [6, 1, 10, 6, 3, 10],
                    [6, 1, 13, 6, 3, 13],
                ],
                k.light,
            );
        }
    }

    fn double_z(&self, p: &mut Painter<'_, '_, '_, Self>) {
        let Some(south) = self.room else { return };
        let Some(north) = self.graph.link(south, NORTH) else {
            return;
        };
        let (k, s, n) = (palette(), self.def(south), self.def(north));
        if s.floor_level() > 0 {
            p.floor(0, 8, n.has_opening[DOWN]);
            p.floor(0, 0, s.has_opening[DOWN]);
        }
        if s.connections[UP].is_none() {
            p.fill_on_water([1, 4, 1, 6, 4, 7], k.gray);
        }
        if n.connections[UP].is_none() {
            p.fill_on_water([1, 4, 8, 6, 4, 14], k.gray);
        }
        for (y, state) in [(3, k.light), (2, k.gray)] {
            p.fill_all(
                &[
                    [0, y, 0, 0, y, 15],
                    [7, y, 0, 7, y, 15],
                    [1, y, 0, 7, y, 0],
                    [1, y, 15, 6, y, 15],
                ],
                state,
            );
        }
        p.fill_all(
            &[
                [0, 1, 0, 0, 1, 15],
                [7, 1, 0, 7, 1, 15],
                [1, 1, 0, 7, 1, 0],
                [1, 1, 15, 6, 1, 15],
                [1, 1, 1, 1, 1, 2],
                [6, 1, 1, 6, 1, 2],
                [1, 3, 1, 1, 3, 2],
                [6, 3, 1, 6, 3, 2],
                [1, 1, 13, 1, 1, 14],
                [6, 1, 13, 6, 1, 14],
                [1, 3, 13, 1, 3, 14],
                [6, 3, 13, 6, 3, 14],
                [2, 1, 6, 2, 3, 6],
                [5, 1, 6, 5, 3, 6],
                [2, 1, 9, 2, 3, 9],
                [5, 1, 9, 5, 3, 9],
                [3, 2, 6, 4, 2, 6],
                [3, 2, 9, 4, 2, 9],
                [2, 2, 7, 2, 2, 8],
                [5, 2, 7, 5, 2, 8],
            ],
            k.light,
        );
        for (x, z) in [(2, 5), (5, 5), (2, 10), (5, 10)] {
            p.set(k.lamp, x, 2, z);
        }
        for (x, z) in [(2, 5), (5, 5), (2, 10), (5, 10)] {
            p.set(k.light, x, 3, z);
        }
        door_waters(
            p,
            s,
            &[
                (SOUTH, [3, 1, 0, 4, 2, 0]),
                (EAST, [7, 1, 3, 7, 2, 4]),
                (WEST, [0, 1, 3, 0, 2, 4]),
            ],
        );
        door_waters(
            p,
            n,
            &[
                (NORTH, [3, 1, 15, 4, 2, 15]),
                (WEST, [0, 1, 11, 0, 2, 12]),
                (EAST, [7, 1, 11, 7, 2, 12]),
            ],
        );
    }

    fn simple(&self, p: &mut Painter<'_, '_, '_, Self>, random: &mut Random, design: i32) {
        let Some(room) = self.room else { return };
        self.floor_and_ceiling(p, [1, 4, 1, 6, 4, 6]);
        let (k, def) = (palette(), self.def(room));
        let open = def.has_opening;
        let center_pillar = design != 0
            && random.next_boolean()
            && !open[DOWN]
            && !open[UP]
            && def.count_openings() > 1;
        match design {
            0 => {
                // Four corner alcoves, each with a lamp.
                for (x0, x1, z0, z1, side, front, lamp) in [
                    (0, 2, 0, 2, [0, 2, 0, 0, 2, 2], [1, 2, 0, 2, 2, 0], (1, 1)),
                    (5, 7, 0, 2, [7, 2, 0, 7, 2, 2], [5, 2, 0, 6, 2, 0], (6, 1)),
                    (0, 2, 5, 7, [0, 2, 5, 0, 2, 7], [1, 2, 7, 2, 2, 7], (1, 6)),
                    (5, 7, 5, 7, [7, 2, 5, 7, 2, 7], [5, 2, 7, 6, 2, 7], (6, 6)),
                ] {
                    p.fill([x0, 1, z0, x1, 1, z1], k.light);
                    p.fill([x0, 3, z0, x1, 3, z1], k.light);
                    p.fill(side, k.gray);
                    p.fill(front, k.gray);
                    p.set(k.lamp, lamp.0, 2, lamp.1);
                }
                // Each side: a lintel over an open door, otherwise a closed wall segment.
                for (face, lintel, top, middle, bottom) in [
                    (
                        SOUTH,
                        [3, 3, 0, 4, 3, 0],
                        [3, 3, 0, 4, 3, 1],
                        [3, 2, 0, 4, 2, 0],
                        [3, 1, 0, 4, 1, 1],
                    ),
                    (
                        NORTH,
                        [3, 3, 7, 4, 3, 7],
                        [3, 3, 6, 4, 3, 7],
                        [3, 2, 7, 4, 2, 7],
                        [3, 1, 6, 4, 1, 7],
                    ),
                    (
                        WEST,
                        [0, 3, 3, 0, 3, 4],
                        [0, 3, 3, 1, 3, 4],
                        [0, 2, 3, 0, 2, 4],
                        [0, 1, 3, 1, 1, 4],
                    ),
                    (
                        EAST,
                        [7, 3, 3, 7, 3, 4],
                        [6, 3, 3, 7, 3, 4],
                        [7, 2, 3, 7, 2, 4],
                        [6, 1, 3, 7, 1, 4],
                    ),
                ] {
                    if open[face] {
                        p.fill(lintel, k.light);
                    } else {
                        p.fill(top, k.light);
                        p.fill(middle, k.gray);
                        p.fill(bottom, k.light);
                    }
                }
            }
            1 => {
                p.fill_all(
                    &[
                        [2, 1, 2, 2, 3, 2],
                        [2, 1, 5, 2, 3, 5],
                        [5, 1, 5, 5, 3, 5],
                        [5, 1, 2, 5, 3, 2],
                    ],
                    k.light,
                );
                for (x, z) in [(2, 2), (2, 5), (5, 5), (5, 2)] {
                    p.set(k.lamp, x, 2, z);
                }
                p.fill_all(
                    &[
                        [0, 1, 0, 1, 3, 0],
                        [0, 1, 1, 0, 3, 1],
                        [0, 1, 7, 1, 3, 7],
                        [0, 1, 6, 0, 3, 6],
                        [6, 1, 7, 7, 3, 7],
                        [7, 1, 6, 7, 3, 6],
                        [6, 1, 0, 7, 3, 0],
                        [7, 1, 1, 7, 3, 1],
                    ],
                    k.light,
                );
                for (x, z) in [
                    (1, 0),
                    (0, 1),
                    (1, 7),
                    (0, 6),
                    (6, 7),
                    (7, 6),
                    (6, 0),
                    (7, 1),
                ] {
                    p.set(k.gray, x, 2, z);
                }
                for (face, [x0, z0, x1, z1]) in [
                    (SOUTH, [1, 0, 6, 0]),
                    (NORTH, [1, 7, 6, 7]),
                    (WEST, [0, 1, 0, 6]),
                    (EAST, [7, 1, 7, 6]),
                ] {
                    if !open[face] {
                        p.fill([x0, 3, z0, x1, 3, z1], k.light);
                        p.fill([x0, 2, z0, x1, 2, z1], k.gray);
                        p.fill([x0, 1, z0, x1, 1, z1], k.light);
                    }
                }
            }
            2 => {
                closed_room_walls(p);
                door_waters(
                    p,
                    def,
                    &[
                        (SOUTH, [3, 1, 0, 4, 2, 0]),
                        (NORTH, [3, 1, 7, 4, 2, 7]),
                        (WEST, [0, 1, 3, 0, 2, 4]),
                        (EAST, [7, 1, 3, 7, 2, 4]),
                    ],
                );
            }
            _ => {}
        }
        if center_pillar {
            p.fill([3, 1, 3, 4, 1, 4], k.light);
            p.fill([3, 2, 3, 4, 2, 4], k.gray);
            p.fill([3, 3, 3, 4, 3, 4], k.light);
        }
    }

    fn simple_top(&self, p: &mut Painter<'_, '_, '_, Self>, random: &mut Random) {
        let Some(room) = self.room else { return };
        self.floor_and_ceiling(p, [1, 4, 1, 6, 4, 6]);
        let sponge = palette().sponge;
        for x in 1..=6 {
            for z in 1..=6 {
                if random.next_int_bounded(3) != 0 {
                    let y0 = 2 + i32::from(random.next_int_bounded(4) != 0);
                    p.fill([x, y0, z, x, 3, z], sponge);
                }
            }
        }
        closed_room_walls(p);
        if self.def(room).has_opening[SOUTH] {
            p.water([3, 1, 0, 4, 2, 0]);
        }
    }
}

/// Water in each listed door of `def` that is open.
fn door_waters<P: Piece + ?Sized>(
    p: &mut Painter<'_, '_, '_, P>,
    def: &RoomDef,
    doors: &[(usize, [i32; 6])],
) {
    for &(face, bounds) in doors {
        if def.has_opening[face] {
            p.water(bounds);
        }
    }
}

/// The walls of the third simple design and of the top room: light rows with a dark middle
/// row and dark door frames on every side.
fn closed_room_walls<P: Piece + ?Sized>(p: &mut Painter<'_, '_, '_, P>) {
    let k = palette();
    for (y, state) in [(1, k.light), (2, k.black), (3, k.light)] {
        p.fill_all(
            &[
                [0, y, 0, 0, y, 7],
                [7, y, 0, 7, y, 7],
                [1, y, 0, 6, y, 0],
                [1, y, 7, 6, y, 7],
            ],
            state,
        );
    }
    p.fill_all(
        &[
            [0, 1, 3, 0, 2, 4],
            [7, 1, 3, 7, 2, 4],
            [3, 1, 0, 4, 2, 0],
            [3, 1, 7, 4, 2, 7],
        ],
        k.black,
    );
}

/// The treasure chamber.
fn core_room<P: Piece + ?Sized>(p: &mut Painter<'_, '_, '_, P>) {
    paint_treasure_room(p);
}

/// The treasure chamber's blocks. Placement order matters: the grey slab on
/// the water first, then the ceiling rim, then the wall storeys, the black
/// slab and gold, the lamps over the slab's corners, and the light pillars
/// and beams last.
fn paint_treasure_room<P: Piece + ?Sized>(brush: &mut Painter<'_, '_, '_, P>) {
    let pal = palette();
    brush.on_water_span([1, 8, 0], [14, 1, 15], pal.gray);
    brush.spans(
        &[
            ([0, 7, 0], [1, 1, 16]),
            ([15, 7, 0], [1, 1, 16]),
            ([1, 7, 0], [15, 1, 1]),
            ([1, 7, 15], [14, 1, 1]),
        ],
        pal.light,
    );
    // Wall storeys, lowest first; the second and sixth are grey, the rest light.
    for (storey, wall_state) in [
        (1, pal.light),
        (2, pal.gray),
        (3, pal.light),
        (4, pal.light),
        (5, pal.light),
        (6, pal.gray),
    ] {
        for edge in [0, 15] {
            brush.spans(
                &[
                    ([edge, storey, 0], [1, 1, 2]),
                    ([edge, storey, 6], [1, 1, 4]),
                    ([edge, storey, 14], [1, 1, 2]),
                ],
                wall_state,
            );
        }
        brush.spans(
            &[
                ([1, storey, 0], [1, 1, 1]),
                ([6, storey, 0], [4, 1, 1]),
                ([14, storey, 0], [1, 1, 1]),
                ([1, storey, 15], [14, 1, 1]),
            ],
            wall_state,
        );
    }
    brush.near_corner_fill([6, 3, 6], [4, 4, 4], pal.black);
    brush.near_corner_fill([7, 4, 7], [2, 2, 2], pal.gold);
    // Lamp order matters: height by height, each corner's near lamp before its
    // far one, and all lamps after the gold they sit beside.
    for lamp_y in [3, 6] {
        for lamp_x in [6, 9] {
            brush.set(pal.lamp, lamp_x, lamp_y, 6);
            brush.set(pal.lamp, lamp_x, lamp_y, 9);
        }
    }
    // The light dressing, group by group in placement order: the short
    // pillars that carry the slab lamps, the tall corner pillars, the
    // ceiling beams along each axis, then the corner stubs.
    for pillar_x in [5, 10] {
        for pillar_z in [6, 9] {
            brush.near_corner_fill([pillar_x, 1, pillar_z], [1, 2, 1], pal.light);
        }
    }
    for pillar_x in [6, 9] {
        for pillar_z in [5, 10] {
            brush.near_corner_fill([pillar_x, 1, pillar_z], [1, 2, 1], pal.light);
        }
    }
    for pillar_x in [5, 10] {
        for pillar_z in [5, 10] {
            brush.near_corner_fill([pillar_x, 2, pillar_z], [1, 5, 1], pal.light);
        }
    }
    for beam_z in [1, 9] {
        for beam_x in [5, 10] {
            brush.near_corner_fill([beam_x, 7, beam_z], [1, 1, 6], pal.light);
        }
    }
    for beam_x in [1, 9] {
        for beam_z in [5, 10] {
            brush.near_corner_fill([beam_x, 7, beam_z], [6, 1, 1], pal.light);
        }
    }
    for (corner_x, corner_z, step_x, second_z) in [
        (2, 2, 1, 2),
        (13, 2, -1, 2),
        (2, 12, 1, 13),
        (13, 12, -1, 13),
    ] {
        brush.near_corner_fill([corner_x, 1, corner_z], [1, 1, 2], pal.light);
        brush.near_corner_fill([corner_x + step_x, 1, second_z], [1, 1, 1], pal.light);
    }
}

/// A wing room in one of its two designs.
fn wing_room<P: Piece + ?Sized>(
    p: &mut Painter<'_, '_, '_, P>,
    design: i32,
    entities: &mut Vec<Compound>,
) {
    paint_wing_room(p, design, entities);
}

/// Design dispatch for the wing rooms. Each design paints its own blocks and
/// spawns its elder guardian last (see the design painters).
fn paint_wing_room<P: Piece + ?Sized>(
    brush: &mut Painter<'_, '_, '_, P>,
    design: i32,
    entities: &mut Vec<Compound>,
) {
    match design {
        0 => paint_wing_terraced(brush, entities),
        1 => paint_wing_columned(brush, entities),
        _ => {}
    }
}

/// The terraced wing design: stepped light slabs at the far end, the side
/// walls and floor dressing, lamps down both sides, corner stacks, and the
/// elder guardian last.
fn paint_wing_terraced<P: Piece + ?Sized>(
    brush: &mut Painter<'_, '_, '_, P>,
    entities: &mut Vec<Compound>,
) {
    let pal = palette();
    // The steps climb toward the far end, widening as they rise.
    (0..4).for_each(|step| {
        brush.near_corner_fill(
            [10 - step, 3 - step, 20 - step],
            [3 + step * 2, 1, step + 1],
            pal.light,
        );
    });
    brush.spans(
        &[
            ([7, 0, 6], [9, 1, 11]),
            ([6, 0, 6], [1, 4, 15]),
            ([16, 0, 6], [1, 4, 15]),
            ([7, 1, 7], [1, 1, 14]),
            ([15, 1, 7], [1, 1, 14]),
            ([7, 1, 6], [3, 3, 1]),
            ([13, 1, 6], [3, 3, 1]),
            ([8, 1, 7], [2, 1, 1]),
            ([13, 1, 7], [2, 1, 1]),
            ([9, 0, 5], [5, 1, 1]),
        ],
        pal.light,
    );
    brush.spans(
        &[
            ([10, 0, 7], [3, 1, 1]),
            ([8, 0, 10], [1, 1, 3]),
            ([14, 0, 10], [1, 1, 3]),
        ],
        pal.black,
    );
    // Lamp placement order matters: down each side from the far end, the
    // west lamp before the east one at every step.
    for lamp_z in [18, 15, 12, 9] {
        brush.set(pal.lamp, 6, 3, lamp_z);
        brush.set(pal.lamp, 16, 3, lamp_z);
    }
    brush.dot_at(
        pal.lamp,
        &[
            (10, 0, 10),
            (12, 0, 10),
            (10, 0, 12),
            (12, 0, 12),
            (8, 3, 6),
            (14, 3, 6),
        ],
    );
    // Corner stacks, in corner order: light over lamp over light.
    for (stack_x, stack_z) in [(4, 4), (18, 4), (4, 18), (18, 18)] {
        brush.set(pal.light, stack_x, 2, stack_z);
        brush.set(pal.lamp, stack_x, 1, stack_z);
        brush.set(pal.light, stack_x, 0, stack_z);
    }
    brush.dot_at(pal.light, &[(9, 7, 20), (13, 7, 20)]);
    brush.spans(
        &[([6, 0, 21], [2, 5, 1]), ([15, 0, 21], [2, 5, 1])],
        pal.light,
    );
    // The elder spawn comes last, after every placement of this design.
    brush.elder(11, 2, 16, entities);
}

/// The columned wing design: a light slab at the far end with lamp stacks,
/// four pillars with lamps set into them, side posts, black bars, and the
/// elder guardian last.
fn paint_wing_columned<P: Piece + ?Sized>(
    brush: &mut Painter<'_, '_, '_, P>,
    entities: &mut Vec<Compound>,
) {
    let pal = palette();
    brush.spans(
        &[
            ([9, 3, 18], [5, 1, 3]),
            ([9, 0, 18], [1, 3, 1]),
            ([13, 0, 18], [1, 3, 1]),
        ],
        pal.light,
    );
    for stack_x in [9, 13] {
        brush.set(pal.light, stack_x, 6, 20);
        brush.set(pal.lamp, stack_x, 5, 20);
        brush.set(pal.light, stack_x, 4, 20);
    }
    brush.near_corner_fill([7, 3, 7], [9, 1, 8], pal.light);
    // Lamp order matters within each pillar: the pillar is painted first,
    // then its low lamps (near row before far row), then its high lamps.
    for pillar_x in [10, 12] {
        brush.near_corner_fill([pillar_x, 0, 10], [1, 7, 1], pal.light);
        brush.near_corner_fill([pillar_x, 0, 12], [1, 7, 1], pal.light);
        brush.set(pal.lamp, pillar_x, 0, 10);
        brush.set(pal.lamp, pillar_x, 0, 12);
        brush.set(pal.lamp, pillar_x, 4, 10);
        brush.set(pal.lamp, pillar_x, 4, 12);
    }
    for side_x in [8, 14] {
        brush.spans(
            &[([side_x, 0, 7], [1, 3, 1]), ([side_x, 0, 14], [1, 3, 1])],
            pal.light,
        );
    }
    brush.spans(
        &[([8, 3, 8], [1, 1, 6]), ([14, 3, 8], [1, 1, 6])],
        pal.black,
    );
    // The elder spawn comes last, after every placement of this design.
    brush.elder(11, 5, 13, entities);
}

/// The penthouse room.
fn penthouse<P: Piece + ?Sized>(p: &mut Painter<'_, '_, '_, P>, entities: &mut Vec<Compound>) {
    paint_roof_room(p, entities);
}

/// The penthouse's blocks. Placement order matters: the light floor, its
/// grey rim and the light rim above, the lamps over the rim, the floor
/// dressing, the black insets, the pillar lights over them, and lastly the
/// black patch below, the water over the floor, and the elder guardian.
fn paint_roof_room<P: Piece + ?Sized>(
    brush: &mut Painter<'_, '_, '_, P>,
    entities: &mut Vec<Compound>,
) {
    let pal = palette();
    brush.near_corner_fill([2, -1, 2], [10, 1, 10], pal.light);
    brush.spans(
        &[
            ([0, -1, 0], [2, 1, 12]),
            ([12, -1, 0], [2, 1, 12]),
            ([2, -1, 0], [10, 1, 2]),
            ([2, -1, 12], [10, 1, 2]),
        ],
        pal.gray,
    );
    brush.spans(
        &[
            ([0, 0, 0], [1, 1, 14]),
            ([13, 0, 0], [1, 1, 14]),
            ([1, 0, 0], [12, 1, 1]),
            ([1, 0, 13], [12, 1, 1]),
        ],
        pal.light,
    );
    // Lamp order matters: at each listed position the west lamp, then the
    // east lamp, then the front lamp.
    for lamp_at in [2, 5, 8, 11] {
        brush.set(pal.lamp, 0, 0, lamp_at);
        brush.set(pal.lamp, 13, 0, lamp_at);
        brush.set(pal.lamp, lamp_at, 0, 0);
    }
    brush.spans(
        &[
            ([2, 0, 3], [3, 1, 7]),
            ([9, 0, 3], [3, 1, 7]),
            ([4, 0, 9], [6, 1, 3]),
        ],
        pal.light,
    );
    brush.dot_at(pal.light, &[(5, 0, 8), (8, 0, 8), (10, 0, 10), (3, 0, 10)]);
    brush.spans(
        &[
            ([3, 0, 3], [1, 1, 5]),
            ([10, 0, 3], [1, 1, 5]),
            ([6, 0, 10], [2, 1, 1]),
        ],
        pal.black,
    );
    // Pillar columns at the listed x positions, each column's heights in
    // turn, painted over the black insets.
    for pillar_x in [3, 10] {
        for pillar_z in [2, 5, 8] {
            brush.near_corner_fill([pillar_x, 0, pillar_z], [1, 3, 1], pal.light);
        }
    }
    brush.spans(
        &[([5, 0, 10], [1, 3, 1]), ([8, 0, 10], [1, 3, 1])],
        pal.light,
    );
    brush.near_corner_fill([6, -1, 7], [2, 1, 2], pal.black);
    brush.water_span([6, -1, 3], [2, 1, 2]);
    // The elder spawn comes last, after every placement of this room.
    brush.elder(6, 1, 6, entities);
}

impl Piece for MonumentPart {
    fn header(&self) -> &PieceHeader {
        &self.header
    }

    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.header
    }

    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let mut entities = Vec::new();
        self.build(context, &mut entities);
    }

    fn save(&self, _tag: &mut Compound) {}
}

/// `OceanMonumentPieces.MonumentBuilding`: the whole monument, holding its planned parts.
#[derive(Debug, Clone)]
pub struct MonumentBuilding {
    header: PieceHeader,
    children: Vec<MonumentPart>,
    /// Elder guardians recorded while post-processing, not yet taken.
    entities: Vec<Compound>,
}

impl MonumentBuilding {
    /// The building with its corner at (`west`, 39, `north`), facing `direction`, its rooms
    /// planned from `random`.
    pub fn new(random: &mut Random, west: i32, north: i32, direction: Direction) -> Self {
        let mut header = PieceHeader::new(
            BUILDING_ID,
            0,
            make_bounding_box(west, 39, north, direction, 58, 23, 58),
        );
        header.set_orientation(Some(direction));

        let RoomPlan {
            mut graph,
            source,
            core,
            order,
        } = generate_room_graph(random);
        graph.rooms[source].claimed = true;
        let mut planned = vec![(PartKind::Entry, source), (PartKind::Core, core)];
        for &room in &order {
            let def = &graph.rooms[room];
            if def.claimed || def.is_special() {
                continue;
            }
            if let Some(fitter) = Fitter::ALL.into_iter().find(|f| f.fits(&graph, room)) {
                planned.push(fitter.create(&mut graph, room, random));
            }
        }

        let graph = Arc::new(graph);
        let offset = header.world_pos(9, 0, 22);
        let part = |kind: PartKind, room: Option<usize>, bbox: BoundingBox| {
            let mut part_header = PieceHeader::new(kind.id(), 1, bbox);
            part_header.set_orientation(Some(direction));
            MonumentPart {
                header: part_header,
                kind,
                room,
                graph: Arc::clone(&graph),
            }
        };
        let mut children: Vec<MonumentPart> = planned
            .into_iter()
            .map(|(kind, room)| {
                let bbox = room_box(direction, graph.rooms[room].index, kind)
                    .moved(offset.x, offset.y, offset.z);
                part(kind, Some(room), bbox)
            })
            .collect();

        let corners = |a: (i32, i32, i32), b: (i32, i32, i32)| {
            BoundingBox::from_corners(
                header.world_pos(a.0, a.1, a.2),
                header.world_pos(b.0, b.1, b.2),
            )
        };
        let left_wing = corners((1, 1, 1), (23, 8, 21));
        let right_wing = corners((34, 1, 1), (56, 8, 21));
        let penthouse = corners((22, 13, 22), (35, 17, 35));
        let wing_random = random.next_int();
        children.push(part(
            PartKind::Wing {
                design: wing_random & 1,
            },
            None,
            left_wing,
        ));
        children.push(part(
            PartKind::Wing {
                design: wing_random.wrapping_add(1) & 1,
            },
            None,
            right_wing,
        ));
        children.push(part(PartKind::Penthouse, None, penthouse));

        Self {
            header,
            children,
            entities: Vec::new(),
        }
    }

    /// The planned parts in placement order: the entry room, the core room, the fitted rooms,
    /// the two wings and the penthouse.
    pub fn parts(&self) -> &[MonumentPart] {
        &self.children
    }

    /// The elder guardians recorded since the last call, as entity NBT.
    pub fn take_entities(&mut self) -> Vec<Compound> {
        std::mem::take(&mut self.entities)
    }

    /// `generateWing` of the left (`flipped` false, `dx` 0) or right wing shell.
    fn wing_shell(p: &mut Painter<'_, '_, '_, Self>, flipped: bool, dx: i32) {
        if !p.intersects(dx, 0, dx + 23, 20) {
            return;
        }
        let k = palette();
        p.fill([dx, 0, 0, dx + 24, 0, 20], k.gray);
        p.water([dx, 1, 0, dx + 24, 10, 20]);
        for i in 0..4 {
            p.fill_all(
                &[
                    [dx + i, i + 1, i, dx + i, i + 1, 20],
                    [dx + i + 7, i + 5, i + 7, dx + i + 7, i + 5, 20],
                    [dx + 17 - i, i + 5, i + 7, dx + 17 - i, i + 5, 20],
                    [dx + 24 - i, i + 1, i, dx + 24 - i, i + 1, 20],
                    [dx + i + 1, i + 1, i, dx + 23 - i, i + 1, i],
                    [dx + i + 8, i + 5, i + 7, dx + 16 - i, i + 5, i + 7],
                ],
                k.light,
            );
        }
        p.fill_all(
            &[
                [dx + 4, 4, 4, dx + 6, 4, 20],
                [dx + 7, 4, 4, dx + 17, 4, 6],
                [dx + 18, 4, 4, dx + 20, 4, 20],
                [dx + 11, 8, 11, dx + 13, 8, 20],
            ],
            k.gray,
        );
        for z in [12, 15, 18] {
            p.set(k.light, dx + 12, 9, z);
        }
        let left = dx + if flipped { 19 } else { 5 };
        let right = dx + if flipped { 5 } else { 19 };
        for z in [20, 17, 14, 11, 8, 5] {
            p.set(k.light, left, 5, z);
        }
        for z in [19, 16, 13, 10, 7] {
            p.set(k.light, right, 5, z);
        }
        for i in 0..4 {
            let x = if flipped {
                dx + 24 - (17 - i * 3)
            } else {
                dx + 17 - i * 3
            };
            p.set(k.light, x, 5, 5);
        }
        p.set(k.light, right, 5, 5);
        p.fill([dx + 11, 1, 12, dx + 13, 7, 12], k.gray);
        p.fill([dx + 12, 1, 11, dx + 12, 7, 13], k.gray);
    }

    /// `generateEntranceArchs`.
    fn entrance_archs(p: &mut Painter<'_, '_, '_, Self>) {
        if !p.intersects(22, 5, 35, 17) {
            return;
        }
        let k = palette();
        p.water([25, 0, 0, 32, 8, 20]);
        for i in 0..4 {
            let z = 5 + i * 4;
            p.fill([24, 2, z, 24, 4, z], k.light);
            p.fill([22, 4, z, 23, 4, z], k.light);
            p.set(k.light, 25, 5, z);
            p.set(k.light, 26, 6, z);
            p.set(k.lamp, 26, 5, z);
            p.fill([33, 2, z, 33, 4, z], k.light);
            p.fill([34, 4, z, 35, 4, z], k.light);
            p.set(k.light, 32, 5, z);
            p.set(k.light, 31, 6, z);
            p.set(k.lamp, 31, 5, z);
            p.fill([27, 6, z, 30, 6, z], k.gray);
        }
    }

    /// `generateEntranceWall`.
    fn entrance_wall(p: &mut Painter<'_, '_, '_, Self>) {
        if !p.intersects(15, 20, 42, 21) {
            return;
        }
        let k = palette();
        p.fill([15, 0, 21, 42, 0, 21], k.gray);
        p.water([26, 1, 21, 31, 3, 21]);
        for [x0, y0, x1, y1] in [
            [21, 12, 36, 12],
            [17, 11, 40, 11],
            [16, 10, 41, 10],
            [15, 7, 42, 9],
            [16, 6, 41, 6],
            [17, 5, 40, 5],
            [21, 4, 36, 4],
            [22, 3, 26, 3],
            [31, 3, 35, 3],
            [23, 2, 25, 2],
            [32, 2, 34, 2],
        ] {
            p.fill([x0, y0, 21, x1, y1, 21], k.gray);
        }
        p.fill([28, 4, 20, 29, 4, 21], k.light);
        for (x, y) in [(27, 3), (30, 3), (26, 2), (31, 2), (25, 1), (32, 1)] {
            p.set(k.light, x, y, 21);
        }
        for i in 0..7 {
            p.set(k.black, 28 - i, 6 + i, 21);
            p.set(k.black, 29 + i, 6 + i, 21);
        }
        for i in 0..4 {
            p.set(k.black, 28 - i, 9 + i, 21);
            p.set(k.black, 29 + i, 9 + i, 21);
        }
        p.set(k.black, 28, 12, 21);
        p.set(k.black, 29, 12, 21);
        for i in 0..3 {
            p.set(k.black, 22 - i * 2, 8, 21);
            p.set(k.black, 22 - i * 2, 9, 21);
            p.set(k.black, 35 + i * 2, 8, 21);
            p.set(k.black, 35 + i * 2, 9, 21);
        }
        for [x0, y0, x1, y1] in [
            [15, 13, 42, 15],
            [15, 1, 15, 6],
            [16, 1, 16, 5],
            [17, 1, 20, 4],
            [21, 1, 21, 3],
            [22, 1, 22, 2],
            [23, 1, 24, 1],
            [42, 1, 42, 6],
            [41, 1, 41, 5],
            [37, 1, 40, 4],
            [36, 1, 36, 3],
            [33, 1, 34, 1],
            [35, 1, 35, 2],
        ] {
            p.water([x0, y0, 21, x1, y1, 21]);
        }
    }

    /// `generateRoofPiece`.
    fn roof(p: &mut Painter<'_, '_, '_, Self>) {
        if !p.intersects(21, 21, 36, 36) {
            return;
        }
        let k = palette();
        p.fill([21, 0, 22, 36, 0, 36], k.gray);
        p.water([21, 1, 22, 36, 23, 36]);
        for i in 0..4 {
            p.fill_all(
                &[
                    [21 + i, 13 + i, 21 + i, 36 - i, 13 + i, 21 + i],
                    [21 + i, 13 + i, 36 - i, 36 - i, 13 + i, 36 - i],
                    [21 + i, 13 + i, 22 + i, 21 + i, 13 + i, 35 - i],
                    [36 - i, 13 + i, 22 + i, 36 - i, 13 + i, 35 - i],
                ],
                k.light,
            );
        }
        p.fill([25, 16, 25, 32, 16, 32], k.gray);
        p.fill_all(
            &[
                [25, 17, 25, 25, 19, 25],
                [32, 17, 25, 32, 19, 25],
                [25, 17, 32, 25, 19, 32],
                [32, 17, 32, 32, 19, 32],
            ],
            k.light,
        );
        for ((x0, z0), (x1, z1)) in [
            ((26, 26), (27, 27)),
            ((26, 31), (27, 30)),
            ((31, 31), (30, 30)),
            ((31, 26), (30, 27)),
        ] {
            p.set(k.light, x0, 20, z0);
            p.set(k.light, x1, 21, z1);
            p.set(k.lamp, x1, 20, z1);
        }
        p.fill_all(
            &[
                [28, 21, 27, 29, 21, 27],
                [27, 21, 28, 27, 21, 29],
                [28, 21, 30, 29, 21, 30],
                [30, 21, 28, 30, 21, 29],
            ],
            k.gray,
        );
    }

    /// The lowest wall band: two side bands at the building's outer edge and
    /// the front band joining them.
    fn lower_wall(p: &mut Painter<'_, '_, '_, Self>) {
        Self::paint_low_band(p);
    }

    /// The lowest tier's bands. Placement order matters: the two side bands
    /// first (west, then east), then the front band's floor, water and
    /// climbing rows.
    fn paint_low_band(p: &mut Painter<'_, '_, '_, Self>) {
        let tier = BandTier {
            start_z: 21,
            water_top: 7,
            water_start_z: 21,
            trim_y: 4,
            trim_start_z: 21,
            trim_depth: 33,
            bright_strip: false,
            ridge_top: 1,
            ridge_far_z: 57,
            ridge_shrink: 1,
            dot_y: 5,
            dot_start_z: 23,
            dot_count: 10,
            extra_dot_z: Some(52),
            pair_z: Some(52),
        };
        let west = BandSide {
            guard: [0, 21, 6, 58],
            floor_x: 0,
            floor_depth: 37,
            trim_x: 4,
            edge_x: 0,
            inward: 1,
            repeat_ridge: true,
        };
        let east = BandSide {
            guard: [51, 21, 58, 58],
            floor_x: 51,
            floor_depth: 37,
            trim_x: 51,
            edge_x: 57,
            inward: -1,
            repeat_ridge: false,
        };
        p.paint_side_band(&tier, &west);
        p.paint_side_band(&tier, &east);
        if p.intersects(0, 51, 57, 57) {
            let pal = palette();
            p.near_corner_fill([7, 0, 51], [44, 1, 7], pal.gray);
            p.water_span([7, 1, 51], [44, 10, 7]);
            (0..4).for_each(|step| {
                let run = 56 - step * 2;
                p.near_corner_fill([step + 1, step + 1, 57 - step], [run, 1, 1], pal.light);
            });
        }
    }

    /// The middle wall band: two side bands one step in from the outer edge
    /// and the front band joining them.
    fn middle_wall(p: &mut Painter<'_, '_, '_, Self>) {
        Self::paint_mid_band(p);
    }

    /// The middle tier's bands. Placement order matters: the side bands
    /// (west, then east), then the front band's floor and water, the dotted
    /// rows with their clusters, and only then the stepped grey rows, the
    /// light row and the grey trim.
    fn paint_mid_band(p: &mut Painter<'_, '_, '_, Self>) {
        let tier = BandTier {
            start_z: 21,
            water_top: 10,
            water_start_z: 21,
            trim_y: 8,
            trim_start_z: 21,
            trim_depth: 33,
            bright_strip: false,
            ridge_top: 5,
            ridge_far_z: 54,
            ridge_shrink: 0,
            dot_y: 9,
            dot_start_z: 21,
            dot_count: 9,
            extra_dot_z: None,
            pair_z: None,
        };
        let west = BandSide {
            guard: [7, 21, 13, 50],
            floor_x: 7,
            floor_depth: 30,
            trim_x: 11,
            edge_x: 7,
            inward: 1,
            repeat_ridge: false,
        };
        let east = BandSide {
            guard: [44, 21, 50, 54],
            floor_x: 44,
            floor_depth: 30,
            trim_x: 44,
            edge_x: 50,
            inward: -1,
            repeat_ridge: false,
        };
        p.paint_side_band(&tier, &west);
        p.paint_side_band(&tier, &east);
        if p.intersects(8, 44, 49, 54) {
            let pal = palette();
            p.near_corner_fill([14, 0, 44], [30, 1, 7], pal.gray);
            p.water_span([14, 1, 44], [30, 10, 7]);
            // Dot order matters: each column's two row dots first, then its
            // cluster (where the column has one) in height order. The cluster
            // cells are the ones above the row within a small diamond above
            // the front row, generated level by level.
            (0..12).for_each(|step| {
                let col = 12 + step * 3;
                p.set(pal.light, col, 9, 45);
                p.set(pal.light, col, 9, 52);
                if [12, 18, 24, 33, 39, 45].contains(&col) {
                    (0..4).for_each(|rise| {
                        (0..8).for_each(|along| {
                            let in_cluster = match rise {
                                0 | 2 => along == 2 || along == 5,
                                1 => !(2..=5).contains(&along),
                                _ => along == 3 || along == 4,
                            };
                            if in_cluster {
                                p.set(pal.light, col, 9 + rise, 45 + along);
                            }
                        });
                    });
                }
            });
            (0..3).for_each(|step| {
                p.near_corner_fill([8 + step, 5 + step, 54], [42 - step * 2, 1, 1], pal.gray);
            });
            p.near_corner_fill([11, 8, 54], [36, 1, 1], pal.light);
            p.near_corner_fill([14, 8, 44], [30, 1, 10], pal.gray);
        }
    }

    /// The upper wall band: two side bands two steps in and the front band
    /// joining them.
    fn upper_wall(p: &mut Painter<'_, '_, '_, Self>) {
        Self::paint_high_band(p);
    }

    /// The top tier's bands. Placement order matters: the side bands (west,
    /// then east), then the front band's floor, water, grey trim, climbing
    /// rows and dotted row.
    fn paint_high_band(p: &mut Painter<'_, '_, '_, Self>) {
        let tier = BandTier {
            start_z: 21,
            water_top: 14,
            water_start_z: 22,
            trim_y: 12,
            trim_start_z: 22,
            trim_depth: 18,
            bright_strip: true,
            ridge_top: 9,
            ridge_far_z: 43,
            ridge_shrink: 1,
            dot_y: 13,
            dot_start_z: 23,
            dot_count: 6,
            extra_dot_z: None,
            pair_z: None,
        };
        let west = BandSide {
            guard: [14, 21, 20, 43],
            floor_x: 14,
            floor_depth: 23,
            trim_x: 18,
            edge_x: 14,
            inward: 1,
            repeat_ridge: false,
        };
        let east = BandSide {
            guard: [37, 21, 43, 43],
            floor_x: 37,
            floor_depth: 23,
            trim_x: 37,
            edge_x: 43,
            inward: -1,
            repeat_ridge: false,
        };
        p.paint_side_band(&tier, &west);
        p.paint_side_band(&tier, &east);
        if p.intersects(15, 37, 42, 43) {
            let pal = palette();
            p.near_corner_fill([21, 0, 37], [16, 1, 7], pal.gray);
            p.water_span([21, 1, 37], [16, 14, 7]);
            p.near_corner_fill([21, 12, 37], [16, 1, 3], pal.gray);
            (0..4).for_each(|step| {
                let run = 28 - step * 2;
                p.near_corner_fill([15 + step, 9 + step, 43 - step], [run, 1, 1], pal.light);
            });
            p.dot_run(pal.light, [21, 13, 38], [3, 0, 0], 6);
        }
    }

    /// The building's own blocks (everything but the parts).
    fn shell(&self, p: &mut Painter<'_, '_, '_, Self>) {
        Self::paint_outer_shell(self, p);
    }

    /// The shell in paint order: the water fill first, then the wings, the
    /// entrance pieces, the roof and the three wall tiers, then the pillars
    /// under the building and the moat rings around it. Order matters: later
    /// pieces overwrite the water fill and the wall floors where they meet.
    fn paint_outer_shell(&self, p: &mut Painter<'_, '_, '_, Self>) {
        let pal = palette();
        let fill_top = p.level.sea_level().max(64) - self.header.bbox.min_y;
        p.water_span([0, 0, 0], [59, fill_top + 1, 59]);
        Self::wing_shell(p, false, 0);
        Self::wing_shell(p, true, 33);
        Self::entrance_archs(p);
        Self::entrance_wall(p);
        Self::roof(p);
        Self::lower_wall(p);
        Self::middle_wall(p);
        Self::upper_wall(p);

        // The pillars under the building: the outer columns of the 7 by 7 grid
        // of 4 by 4 footprints, without the one under the entrance. Traversal
        // order matters: edge columns visit every row, inner columns only the
        // first and far rows, and the entrance column skips its first row and
        // paints the far one instead. Within a footprint, each cell's cap is
        // placed before its column is filled down.
        (0..7).for_each(|col| {
            (0..7)
                .filter(|&row| col == 0 || col == 6 || row == 6 || (row == 0 && col != 3))
                .for_each(|row| {
                    (0..4).for_each(|across| {
                        (0..4).for_each(|along| {
                            let px = col * 9 + across;
                            let pz = row * 9 + along;
                            p.set(pal.light, px, 0, pz);
                            p.piece
                                .fill_column_down(p.level, pal.light, px, -1, pz, &p.chunk_box);
                        });
                    });
                });
        });

        // The moat: five water rings, each one step wider and two blocks higher.
        (0..5).for_each(|ring| {
            let rise = ring * 2;
            let tall = 24 - rise;
            let along_z = 60 + ring * 2;
            let along_x = 58 + ring * 2;
            p.water_span([-1 - ring, rise, -1 - ring], [1, tall, along_z]);
            p.water_span([58 + ring, rise, -1 - ring], [1, tall, along_z]);
            p.water_span([-ring, rise, -1 - ring], [along_x, tall, 1]);
            p.water_span([-ring, rise, 58 + ring], [along_x, tall, 1]);
        });
    }
}

impl Piece for MonumentBuilding {
    fn header(&self) -> &PieceHeader {
        &self.header
    }

    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.header
    }

    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let chunk_box = context.chunk_box;
        {
            let mut painter = Painter {
                piece: &*self,
                level: &mut *context.level,
                chunk_box,
            };
            self.shell(&mut painter);
        }
        let mut entities = Vec::new();
        for child in &self.children {
            if child.bbox().intersects(&chunk_box) {
                child.build(context, &mut entities);
            }
        }
        self.entities.append(&mut entities);
    }

    /// The building has no fields of its own.
    fn save(&self, _tag: &mut Compound) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::pipeline::OverworldGenerator;
    use crate::structure::nbt::{fnv1a_64, start_tag};
    use crate::structure::starts::StartCache;

    /// A legacy random at a fixed seed, for planning without a world.
    fn plan(seed: i64, direction: Direction) -> MonumentBuilding {
        let mut random = Random::legacy(seed);
        MonumentBuilding::new(&mut random, 0, 0, direction)
    }

    #[test]
    fn every_grid_room_is_covered_once() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (seed, direction) in (0..64).zip(HORIZONTAL_FOR_TEST.into_iter().cycle()) {
            let building = plan(seed, direction);
            let mut covered = std::collections::BTreeMap::new();
            for part in building.parts() {
                let Some(index) = part.room_index() else {
                    continue;
                };
                let (w, h, d) = part.kind().rooms();
                for dy in 0..h {
                    for dz in 0..d {
                        for dx in 0..w {
                            *covered.entry(index + dy * 25 + dz * 5 + dx).or_insert(0) += 1;
                        }
                    }
                }
            }
            // 20 + 20 + 6 grid rooms, each covered by exactly one part.
            assert_eq!(covered.len(), 46, "seed {seed}");
            assert!(covered.values().all(|&count| count == 1), "seed {seed}");
            let tail: Vec<_> = building.parts()[building.parts().len() - 3..]
                .iter()
                .map(|part| part.kind().id())
                .collect();
            assert_eq!(
                tail,
                ["minecraft:omwr", "minecraft:omwr", "minecraft:ompenthouse"]
            );
            assert_eq!(building.parts()[0].kind(), PartKind::Entry);
            assert_eq!(building.parts()[0].room_index(), Some(SOURCE_INDEX));
            assert_eq!(building.parts()[1].kind(), PartKind::Core);
        }
    }

    const HORIZONTAL_FOR_TEST: [Direction; 4] = [
        Direction::North,
        Direction::East,
        Direction::South,
        Direction::West,
    ];

    #[test]
    fn every_room_reaches_the_entry() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for seed in 0..32 {
            let mut random = Random::legacy(seed);
            let RoomPlan {
                mut graph, order, ..
            } = generate_room_graph(&mut random);
            for (scan, &room) in (1_000..).zip(&order) {
                if !graph.rooms[room].is_special() {
                    assert!(graph.find_source(room, scan), "seed {seed} room {room}");
                }
            }
        }
    }

    #[test]
    fn parts_sit_inside_the_building() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (seed, direction) in (0..16).zip(HORIZONTAL_FOR_TEST.into_iter().cycle()) {
            let building = plan(seed, direction);
            let outer = building.bbox();
            for part in building.parts() {
                let bbox = part.bbox();
                assert!(
                    outer.min_x <= bbox.min_x
                        && bbox.max_x <= outer.max_x
                        && outer.min_z <= bbox.min_z
                        && bbox.max_z <= outer.max_z
                        && outer.min_y <= bbox.min_y
                        && bbox.max_y <= outer.max_y,
                    "{direction:?} {:?} {bbox:?} outside {outer:?}",
                    part.kind()
                );
            }
        }
    }

    #[test]
    fn regeneration_after_load_matches_the_start() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let seed = 1234;
        let chunk = ChunkPos::new(-21, 13);
        let mut random = crate::structure::large_feature_random(seed, chunk);
        let direction = random_horizontal(&mut random);
        let original = MonumentBuilding::new(&mut random, -365, 179, direction);
        let reloaded = regenerate_after_load(seed, chunk, -365, 179, Some(direction));
        let summary = |building: &MonumentBuilding| -> Vec<(PartKind, [i32; 6])> {
            building
                .parts()
                .iter()
                .map(|part| (part.kind(), part.bbox().to_array()))
                .collect()
        };
        assert_eq!(summary(&original), summary(&reloaded));
        assert_eq!(original.bbox(), reloaded.bbox());
    }

    /// Places a building into empty chunks, one chunk at a time as decoration does.
    #[test]
    fn placement_builds_the_treasure_and_three_elders() {
        use rustc_hash::FxHashMap;

        use crate::feature::level::ProtoChunk;
        use plank_world::Chunk;
        plank_mojang::testing::install_templates().expect("official server jar");

        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let mut chunks = FxHashMap::default();
        for z in -3..=2 {
            for x in -3..=2 {
                let pos = ChunkPos::new(x, z);
                chunks.insert(
                    pos,
                    ProtoChunk::new(Chunk::empty(pos, dimension, crate::plains_biome_id())),
                );
            }
        }
        let k = palette();
        for direction in HORIZONTAL_FOR_TEST {
            let mut building = MonumentBuilding::new(&mut Random::legacy(7), -29, -29, direction);
            let fallback = |_: i32, _: i32, _: i32| crate::plains_biome_id();
            let mut entities = Vec::new();
            for z in -2..=1 {
                for x in -2..=1 {
                    let pos = ChunkPos::new(x, z);
                    let mut level = FeatureLevel::new(&mut chunks, pos, 0, 63, &fallback);
                    let mut random = Random::legacy(0);
                    let chunk_box = BoundingBox::writable_area(pos, -64, 384);
                    let mut context = PostProcessContext {
                        level: &mut level,
                        env,
                        random: &mut random,
                        chunk_box,
                        chunk: pos,
                        reference_pos: BlockPos::new(0, 0, 0),
                    };
                    if building.bbox().intersects(&chunk_box) {
                        building.post_process(&mut context);
                    }
                    entities.extend(building.take_entities());
                }
            }
            let bbox = building.bbox();
            let mut gold = 0;
            let mut water_above_sea = 0;
            for y in bbox.min_y..=bbox.max_y {
                for z in bbox.min_z..=bbox.max_z {
                    for x in bbox.min_x..=bbox.max_x {
                        let chunk = &chunks[&ChunkPos::new(x >> 4, z >> 4)].chunk;
                        let local = |v: i32| usize::try_from(v & 15).unwrap();
                        let state = chunk.block(local(x), y, local(z));
                        gold += usize::from(state == k.gold);
                        water_above_sea += usize::from(y >= 63 && state == k.water);
                    }
                }
            }
            assert_eq!(gold, 8, "{direction:?}");
            assert_eq!(water_above_sea, 0, "{direction:?}");
            assert_eq!(entities.len(), 3, "{direction:?}");
        }
    }

    /// The source search marks each room it enters before looking at its faces, never
    /// marks the entry room itself, ignores closed faces without entering, and stops
    /// as soon as a face reaches the entry room.
    #[test]
    fn source_search_marks_rooms_in_face_order() {
        let mut graph = RoomGraph::default();
        let start = graph.add(0);
        let closed = graph.add(1);
        let middle = graph.add(2);
        let beyond = graph.add(3);
        let upper = graph.add(4);
        let entry = graph.add(5);
        let late = graph.add(6);
        graph.connect(start, DOWN, closed);
        graph.connect(start, UP, middle);
        graph.connect(start, NORTH, late);
        graph.connect(middle, EAST, beyond);
        graph.connect(middle, UP, upper);
        graph.connect(upper, EAST, entry);
        for (room, face) in [
            (start, UP),
            (start, NORTH),
            (middle, EAST),
            (middle, UP),
            (upper, EAST),
        ] {
            graph.rooms[room].has_opening[face] = true;
        }
        graph.rooms[entry].is_source = true;

        assert!(graph.find_source(start, 77));
        for room in [start, middle, upper] {
            assert_eq!(graph.rooms[room].scan_index, 77, "room {room}");
        }
        for room in [closed, beyond, entry, late] {
            assert_eq!(graph.rooms[room].scan_index, 0, "room {room}");
        }
    }

    /// The core column is the graph plan's first draw from its random (before the
    /// fitting order is shuffled), the special rooms close the fitting order, and
    /// every room still reaches the entry room.
    #[test]
    fn core_pick_uses_the_first_draw() {
        for seed in 0..16 {
            let mut probe = Random::legacy(seed);
            let column = probe.next_int_bounded(4);
            let plan = generate_room_graph(&mut Random::legacy(seed));
            assert_eq!(
                plan.graph.rooms[plan.core].index,
                room_index(column, 0, 2),
                "seed {seed}"
            );
            let tail: Vec<i32> = plan.order[plan.order.len() - 3..]
                .iter()
                .map(|&room| plan.graph.rooms[room].index)
                .collect();
            assert_eq!(tail, [1003, 1001, 1002], "seed {seed}");
        }
    }

    /// Cells where one placement overwrites another with a different block: the
    /// treasure room's grey wall levels, lamp over black, and water over the
    /// penthouse floor; the penthouse lamps over its light rim, black over light
    /// and pillar light over black; each wing design's lamp interleavings; and the
    /// shell's wall dots over water, the pillar column skipped under the entrance
    /// (and painted at the far end instead), a skipped inner pillar footprint, and
    /// the moat rings. Checked in every orientation on the same seed as
    /// `placement_builds_the_treasure_and_three_elders`.
    #[test]
    fn overwrite_sensitive_cells_keep_their_painted_order() {
        use rustc_hash::FxHashMap;

        use crate::feature::level::ProtoChunk;
        use plank_world::Chunk;
        plank_mojang::testing::install_templates().expect("official server jar");

        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let pal = palette();
        for direction in HORIZONTAL_FOR_TEST {
            let mut chunks = FxHashMap::default();
            for z in -3..=2 {
                for x in -3..=2 {
                    let pos = ChunkPos::new(x, z);
                    chunks.insert(
                        pos,
                        ProtoChunk::new(Chunk::empty(pos, dimension, crate::plains_biome_id())),
                    );
                }
            }
            let mut building = MonumentBuilding::new(&mut Random::legacy(7), -29, -29, direction);
            let fallback = |_: i32, _: i32, _: i32| crate::plains_biome_id();
            for z in -2..=1 {
                for x in -2..=1 {
                    let pos = ChunkPos::new(x, z);
                    let mut level = FeatureLevel::new(&mut chunks, pos, 0, 63, &fallback);
                    let mut random = Random::legacy(0);
                    let chunk_box = BoundingBox::writable_area(pos, -64, 384);
                    let mut context = PostProcessContext {
                        level: &mut level,
                        env,
                        random: &mut random,
                        chunk_box,
                        chunk: pos,
                        reference_pos: BlockPos::new(0, 0, 0),
                    };
                    if building.bbox().intersects(&chunk_box) {
                        building.post_process(&mut context);
                    }
                    let _ = building.take_entities();
                }
            }
            let at = |pos: BlockPos| {
                let chunk = &chunks[&ChunkPos::new(pos.x >> 4, pos.z >> 4)].chunk;
                let local = |v: i32| usize::try_from(v & 15).unwrap();
                chunk.block(local(pos.x), pos.y, local(pos.z))
            };
            let part_at = |kind: &dyn Fn(PartKind) -> bool| {
                building
                    .parts()
                    .iter()
                    .find(|part| kind(part.kind()))
                    .unwrap()
                    .header
                    .clone()
            };
            let core = part_at(&|kind| kind == PartKind::Core);
            let penthouse = part_at(&|kind| kind == PartKind::Penthouse);
            let wing0 = part_at(&|kind| kind == PartKind::Wing { design: 0 });
            let wing1 = part_at(&|kind| kind == PartKind::Wing { design: 1 });
            let shell = building.header;
            let checks: Vec<(&str, BlockPos, u16)> = vec![
                ("core wall y1", core.world_pos(0, 1, 0), pal.light),
                ("core wall y2", core.world_pos(0, 2, 0), pal.gray),
                ("core wall y5", core.world_pos(0, 5, 0), pal.light),
                ("core wall y6", core.world_pos(0, 6, 0), pal.gray),
                ("core ceiling", core.world_pos(0, 7, 8), pal.light),
                ("core black slab", core.world_pos(7, 3, 7), pal.black),
                ("core gold", core.world_pos(7, 4, 7), pal.gold),
                ("core lamp corner", core.world_pos(6, 3, 6), pal.lamp),
                ("core light pillar", core.world_pos(5, 2, 6), pal.light),
                ("core centre stub", core.world_pos(2, 1, 3), pal.light),
                ("penthouse floor", penthouse.world_pos(5, -1, 5), pal.light),
                (
                    "penthouse black over floor",
                    penthouse.world_pos(6, -1, 7),
                    pal.black,
                ),
                (
                    "penthouse water over floor",
                    penthouse.world_pos(6, -1, 3),
                    pal.water,
                ),
                (
                    "penthouse side lamp",
                    penthouse.world_pos(0, 0, 2),
                    pal.lamp,
                ),
                (
                    "penthouse front lamp",
                    penthouse.world_pos(2, 0, 0),
                    pal.lamp,
                ),
                (
                    "penthouse black inset",
                    penthouse.world_pos(3, 0, 3),
                    pal.black,
                ),
                (
                    "penthouse pillar over black",
                    penthouse.world_pos(3, 0, 5),
                    pal.light,
                ),
                (
                    "penthouse black bar",
                    penthouse.world_pos(6, 0, 10),
                    pal.black,
                ),
                ("wing0 top step", wing0.world_pos(11, 3, 20), pal.light),
                (
                    "wing0 corner stack low",
                    wing0.world_pos(4, 0, 4),
                    pal.light,
                ),
                ("wing0 corner stack mid", wing0.world_pos(4, 1, 4), pal.lamp),
                (
                    "wing0 corner stack top",
                    wing0.world_pos(4, 2, 4),
                    pal.light,
                ),
                ("wing0 side lamp", wing0.world_pos(6, 3, 18), pal.lamp),
                ("wing0 far light bar", wing0.world_pos(6, 4, 21), pal.light),
                ("wing1 top slab", wing1.world_pos(11, 3, 19), pal.light),
                ("wing1 stack lamp", wing1.world_pos(9, 5, 20), pal.lamp),
                ("wing1 stack top", wing1.world_pos(9, 6, 20), pal.light),
                (
                    "wing1 pillar lamp low",
                    wing1.world_pos(10, 0, 10),
                    pal.lamp,
                ),
                ("wing1 pillar body", wing1.world_pos(10, 1, 10), pal.light),
                (
                    "wing1 pillar lamp high",
                    wing1.world_pos(10, 4, 12),
                    pal.lamp,
                ),
                ("wing1 black bar", wing1.world_pos(8, 3, 10), pal.black),
                ("lower wall dot", shell.world_pos(5, 5, 52), pal.light),
                ("lower wall diagonal", shell.world_pos(2, 3, 30), pal.light),
                ("lower wall grey pair", shell.world_pos(5, 2, 52), pal.gray),
                ("front wall diagonal", shell.world_pos(20, 4, 54), pal.light),
                ("front wall floor", shell.world_pos(20, 0, 52), pal.gray),
                (
                    "entrance pillar skipped",
                    shell.world_pos(27, 0, 0),
                    pal.water,
                ),
                (
                    "entrance pillar far end",
                    shell.world_pos(27, 0, 54),
                    pal.light,
                ),
                ("inner pillar skipped", shell.world_pos(9, 0, 9), pal.gray),
                (
                    "middle wall cluster dot",
                    shell.world_pos(12, 10, 45),
                    pal.light,
                ),
                ("upper wall dot", shell.world_pos(21, 13, 38), pal.light),
                ("moat first ring", shell.world_pos(-1, 0, 30), pal.water),
                ("moat second ring", shell.world_pos(-2, 2, 30), pal.water),
            ];
            for (label, pos, expected) in checks {
                assert_eq!(at(pos), expected, "{direction:?} {label} at {pos:?}");
            }
        }
    }

    #[test]
    fn elder_guardian_nbt_is_centred() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let nbt = elder_guardian_nbt(BlockPos::new(-10, 45, 3), 0.01, false);
        assert_eq!(
            nbt.get("Pos"),
            Some(&Tag::List(vec![
                Tag::Double(-9.5),
                Tag::Double(45.0),
                Tag::Double(3.5)
            ]))
        );
        assert_eq!(nbt.get("Health"), Some(&Tag::Float(80.0)));
    }

    /// The oracle's `ST` lines for monuments within 128 chunks of the origin
    /// (`dev-notes/oracle/data/structure-starts-*.txt`): start chunk, piece count, box and the
    /// canonical hash of the start tag.
    const ORACLE: &[(i64, &str)] = &[
        (
            0,
            "103 -109 1 1619 39 -1773 1676 61 -1716 5923934516431082259",
        ),
        (
            0,
            "-44 -87 1 -733 39 -1421 -676 61 -1364 1464387943827881959",
        ),
        (
            0,
            "74 -85 1 1155 39 -1389 1212 61 -1332 -2310618956720029494",
        ),
        (0, "15 -84 1 211 39 -1373 268 61 -1316 -8333876122102944854"),
        (
            0,
            "-21 -79 1 -365 39 -1293 -308 61 -1236 -8206823481451507344",
        ),
        (
            0,
            "99 -75 1 1555 39 -1229 1612 61 -1172 6554388330012842310",
        ),
        (0, "112 -18 1 1763 39 -317 1820 61 -260 6569489272334009166"),
        (
            0,
            "-71 -15 1 -1165 39 -269 -1108 61 -212 -7885073032126375928",
        ),
        (0, "86 -12 1 1347 39 -221 1404 61 -164 4727141188638044944"),
        (
            1_234_567,
            "-21 13 1 -365 39 179 -308 61 236 4534618121407651945",
        ),
        (
            1_234_567,
            "-9 48 1 -173 39 739 -116 61 796 -1229108083500474122",
        ),
        (
            1_234_567,
            "-26 71 1 -445 39 1107 -388 61 1164 8423736737943661369",
        ),
    ];

    /// The oracle's canonical text of a tag (`StructureGolden.canon`): sorted bare keys, typed
    /// numbers, floats and doubles as their raw bits in hex. `nbt::canonical_snbt` quotes keys
    /// and prints floats as decimals, so its hash differs from the oracle's.
    fn oracle_canon(tag: &Tag) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        match tag {
            Tag::Byte(v) => write!(out, "{v}b").unwrap(),
            Tag::Short(v) => write!(out, "{v}s").unwrap(),
            Tag::Int(v) => write!(out, "{v}").unwrap(),
            Tag::Long(v) => write!(out, "{v}L").unwrap(),
            Tag::Float(v) => write!(out, "{:08x}f", v.to_bits()).unwrap(),
            Tag::Double(v) => write!(out, "{:016x}d", v.to_bits()).unwrap(),
            Tag::String(text) => {
                out.push('"');
                for c in text.chars() {
                    if c == '"' || c == '\\' {
                        out.push('\\');
                    }
                    out.push(c);
                }
                out.push('"');
            }
            Tag::List(items) => {
                let items: Vec<String> = items.iter().map(oracle_canon).collect();
                write!(out, "[{}]", items.join(",")).unwrap();
            }
            Tag::Compound(compound) => {
                let mut entries: Vec<(&str, &Tag)> = compound.iter().collect();
                entries.sort_by(|a, b| a.0.cmp(b.0));
                let entries: Vec<String> = entries
                    .into_iter()
                    .map(|(key, value)| format!("{key}:{}", oracle_canon(value)))
                    .collect();
                write!(out, "{{{}}}", entries.join(",")).unwrap();
            }
            Tag::ByteArray(values) => write!(out, "[B;{}]", join(values)).unwrap(),
            Tag::IntArray(values) => write!(out, "[I;{}]", join(values)).unwrap(),
            Tag::LongArray(values) => write!(out, "[L;{}]", join(values)).unwrap(),
        }
        out
    }

    fn join<T: std::fmt::Display>(values: &[T]) -> String {
        values
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",")
    }

    /// Every monument start within `radius` chunks, as the oracle prints it, rows by z then x.
    fn monument_lines(seed: i64, radius: i32) -> Vec<String> {
        let generator = OverworldGenerator::new(seed).unwrap();
        let env = generator.structure_env();
        let cache = StartCache::new();
        let placement = cache.placement(env);
        let set = env.registry.set("minecraft:ocean_monuments").unwrap();
        let monument = env.registry.structure("minecraft:monument").unwrap().index;
        let mut lines = Vec::new();
        for z in -radius..=radius {
            for x in -radius..=radius {
                if !placement.is_structure_chunk(set, x, z) {
                    continue;
                }
                let starts = cache.starts(&env, ChunkPos::new(x, z));
                let Some(start) = starts.get(monument) else {
                    continue;
                };
                let start = start.lock().unwrap();
                let bbox = start.bbox().unwrap().to_array();
                let hash = fnv1a_64(oracle_canon(&Tag::Compound(start_tag(&start))).as_bytes());
                lines.push(format!(
                    "{x} {z} {} {} {} {} {} {} {} {}",
                    start.pieces.len(),
                    bbox[0],
                    bbox[1],
                    bbox[2],
                    bbox[3],
                    bbox[4],
                    bbox[5],
                    i64::from_ne_bytes(hash.to_ne_bytes())
                ));
            }
        }
        lines
    }

    #[test]
    fn starts_match_the_oracle() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for seed in [0, 1_234_567] {
            let expected: Vec<&str> = ORACLE
                .iter()
                .filter(|(s, _)| *s == seed)
                .map(|(_, line)| *line)
                .collect();
            assert_eq!(monument_lines(seed, 128), expected, "seed {seed}");
        }
    }
}
