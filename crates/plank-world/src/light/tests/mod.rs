//! Engine tests against synthetic light tables (design W1-D): hand-computed oracles, the M3
//! state experiments (E1–E5) and a property test comparing incremental updates with lighting
//! from scratch.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::unwrap_used,
    clippy::expect_used
)]

mod cases;
mod changes;
mod prop;
mod states;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock};

use plank_data::blocks;
use plank_data::dimension::{DimensionType, dimension_type};
use plank_types::{BlockPos, ChunkPos};

use super::{
    AreaChunk, ChunkLight, Direction, FaceMask, LightArea, LightChunks, LightEngine, LightKind,
    LightNibble, LightTable, SyntheticLightTable, faces_occlude,
};
use crate::Section;

/// A dimension of two sections (y 0..32), with sky light.
pub(super) static SMALL: DimensionType = DimensionType {
    name: "plank:small",
    min_y: 0,
    height: 32,
    logical_height: 32,
    has_skylight: true,
    has_ceiling: false,
    coordinate_scale: 1.0,
    fast_lava: false,
    water_evaporates: false,
};

/// A dimension of four sections (y 0..64), with sky light.
pub(super) static MEDIUM: DimensionType = DimensionType {
    name: "plank:medium",
    min_y: 0,
    height: 64,
    logical_height: 64,
    has_skylight: true,
    has_ceiling: false,
    coordinate_scale: 1.0,
    fast_lava: false,
    water_evaporates: false,
};

pub(super) fn overworld() -> &'static DimensionType {
    plank_mojang::testing::install_registries().expect("official server jar");
    dimension_type("minecraft:overworld").unwrap()
}

/// Real state ids (so section emptiness is right) with vanilla-like light facts.
pub(super) struct Blocks {
    pub stone: u16,
    pub glowstone: u16,
    pub torch: u16,
    pub water: u16,
    pub lava: u16,
    pub leaves: u16,
    pub glass: u16,
    pub slab_bottom: u16,
    pub slab_top: u16,
    pub slab_double: u16,
    /// A straight bottom stair whose full side faces +X.
    pub stair_east: u16,
    pub bedrock: u16,
    pub dirt: u16,
    pub grass: u16,
}

fn state(name: &str, properties: &[(&str, &str)]) -> u16 {
    let block = blocks::block(name).unwrap_or_else(|| panic!("no block {name}"));
    block
        .state_with(properties)
        .unwrap_or_else(|| panic!("no state {name}{properties:?}"))
}

pub(super) fn ids() -> &'static Blocks {
    static IDS: OnceLock<Blocks> = OnceLock::new();
    IDS.get_or_init(|| Blocks {
        stone: state("minecraft:stone", &[]),
        glowstone: state("minecraft:glowstone", &[]),
        torch: state("minecraft:torch", &[]),
        water: state("minecraft:water", &[("level", "0")]),
        lava: state("minecraft:lava", &[("level", "0")]),
        leaves: state("minecraft:oak_leaves", &[]),
        glass: state("minecraft:glass", &[]),
        slab_bottom: state("minecraft:stone_slab", &[("type", "bottom")]),
        slab_top: state("minecraft:stone_slab", &[("type", "top")]),
        slab_double: state("minecraft:stone_slab", &[("type", "double")]),
        stair_east: state(
            "minecraft:stone_stairs",
            &[
                ("facing", "east"),
                ("half", "bottom"),
                ("shape", "straight"),
            ],
        ),
        bedrock: state("minecraft:bedrock", &[]),
        dirt: state("minecraft:dirt", &[]),
        grass: state("minecraft:grass_block", &[]),
    })
}

/// The synthetic table: the values of LT §2.3 for the blocks above.
pub(super) fn table() -> &'static SyntheticLightTable {
    static TABLE: OnceLock<SyntheticLightTable> = OnceLock::new();
    TABLE.get_or_init(|| {
        let b = ids();
        let mut table = SyntheticLightTable::new();
        table
            .set(b.stone, 0, 15)
            .set(b.bedrock, 0, 15)
            .set(b.dirt, 0, 15)
            .set(b.grass, 0, 15)
            .set(b.glowstone, 15, 15)
            .set(b.torch, 14, 0)
            .set(b.water, 0, 1)
            .set(b.lava, 15, 1)
            .set(b.leaves, 0, 1)
            .set(b.glass, 0, 0)
            .set_shape(b.slab_bottom, 0, 0, &[[0, 0, 0, 16, 8, 16]])
            .set_shape(b.slab_top, 0, 0, &[[0, 8, 0, 16, 16, 16]])
            .set_shape(b.slab_double, 0, 15, &[[0, 0, 0, 16, 16, 16]])
            .set_shape(
                b.stair_east,
                0,
                0,
                &[[0, 0, 0, 16, 8, 16], [8, 8, 0, 16, 16, 16]],
            );
        table
    })
}

/// Changed positions and section emptiness changes of one chunk.
type ChunkWork = (Vec<BlockPos>, Option<Vec<Option<bool>>>);

/// One chunk of the test world.
struct TestChunk {
    chunk: Option<AreaChunk>,
    lit: bool,
}

/// Chunk storage for the engine.
struct Store {
    chunks: HashMap<ChunkPos, TestChunk>,
    forced: Option<ChunkPos>,
}

impl LightChunks for Store {
    fn take_chunk(&mut self, pos: ChunkPos) -> Option<AreaChunk> {
        let forced = self.forced == Some(pos);
        let entry = self.chunks.get_mut(&pos)?;
        if !entry.lit && !forced {
            return None;
        }
        entry.chunk.take()
    }

    fn put_chunk(&mut self, pos: ChunkPos, chunk: AreaChunk) {
        if let Some(entry) = self.chunks.get_mut(&pos) {
            entry.chunk = Some(chunk);
        }
    }
}

/// A small world of chunks, lit by the engine like the chunk manager will.
pub(super) struct TestWorld {
    pub dim: &'static DimensionType,
    store: Store,
    pub engine: LightEngine,
}

impl TestWorld {
    /// All-air chunks for `x, z` in `-radius..=radius`.
    pub fn new(dim: &'static DimensionType, radius: i32) -> Self {
        let mut chunks = HashMap::new();
        let count = dim.section_count();
        let air = Arc::new(Section::filled(0, 0));
        for z in -radius..=radius {
            for x in -radius..=radius {
                let chunk =
                    AreaChunk::new(vec![Arc::clone(&air); count], ChunkLight::null(count + 2));
                chunks.insert(
                    ChunkPos::new(x, z),
                    TestChunk {
                        chunk: Some(chunk),
                        lit: false,
                    },
                );
            }
        }
        Self {
            dim,
            store: Store {
                chunks,
                forced: None,
            },
            engine: LightEngine::new(),
        }
    }

    fn chunk(&self, pos: ChunkPos) -> &AreaChunk {
        self.store.chunks[&pos].chunk.as_ref().unwrap()
    }

    fn chunk_mut(&mut self, pos: ChunkPos) -> &mut AreaChunk {
        self.store
            .chunks
            .get_mut(&pos)
            .unwrap()
            .chunk
            .as_mut()
            .unwrap()
    }

    pub fn positions(&self) -> Vec<ChunkPos> {
        let mut positions: Vec<_> = self.store.chunks.keys().copied().collect();
        positions.sort_by_key(|pos| (pos.z, pos.x));
        positions
    }

    /// The block at world coordinates (air outside the world).
    pub fn block(&self, x: i32, y: i32, z: i32) -> u16 {
        let pos = ChunkPos::new(x >> 4, z >> 4);
        let Some(entry) = self.store.chunks.get(&pos) else {
            return 0;
        };
        let index = y - self.dim.min_y;
        if index < 0 || index >= self.dim.height {
            return 0;
        }
        let section = &entry.chunk.as_ref().unwrap().sections[(index / 16) as usize];
        section.block((x & 15) as usize, (index & 15) as usize, (z & 15) as usize)
    }

    /// Sets a block without light work. Returns the new emptiness of its section when it
    /// flipped.
    pub fn set(&mut self, x: i32, y: i32, z: i32, state: u16) -> Option<bool> {
        let pos = ChunkPos::new(x >> 4, z >> 4);
        let index = y - self.dim.min_y;
        assert!(
            (0..self.dim.height).contains(&index),
            "y {y} outside the world"
        );
        let chunk = self.chunk_mut(pos);
        let section = Arc::make_mut(&mut chunk.sections[(index / 16) as usize]);
        let before = section.is_empty();
        section.set_block(
            (x & 15) as usize,
            (index & 15) as usize,
            (z & 15) as usize,
            state,
        );
        let after = section.is_empty();
        (before != after).then_some(after)
    }

    /// Fills a box (inclusive) without light work.
    pub fn fill(&mut self, from: (i32, i32, i32), to: (i32, i32, i32), state: u16) {
        for y in from.1..=to.1 {
            for z in from.2..=to.2 {
                for x in from.0..=to.0 {
                    self.set(x, y, z, state);
                }
            }
        }
    }

    /// Lights one chunk (`light_chunk`) and marks it lit.
    pub fn light(&mut self, pos: ChunkPos, table: &impl LightTable) {
        self.store.forced = Some(pos);
        let mut area = LightArea::gather(&mut self.store, pos, self.dim);
        self.store.forced = None;
        self.engine.light_chunk(&mut area, table);
        area.scatter(&mut self.store);
        self.store.chunks.get_mut(&pos).unwrap().lit = true;
    }

    /// Lights every chunk, rows from the north-west.
    pub fn light_all(&mut self, table: &impl LightTable) {
        for pos in self.positions() {
            self.light(pos, table);
        }
    }

    /// Gives a chunk Starlight's load-time treatment for trusted light
    /// (`load_trusted_chunk`) and marks it lit.
    pub fn load_trusted(&mut self, pos: ChunkPos, table: &impl LightTable) {
        self.store.forced = Some(pos);
        let mut area = LightArea::gather(&mut self.store, pos, self.dim);
        self.store.forced = None;
        self.engine.load_trusted_chunk(&mut area, table);
        area.scatter(&mut self.store);
        self.store.chunks.get_mut(&pos).unwrap().lit = true;
    }

    /// Marks a chunk lit or not; chunks that are not lit stay out of the engine's areas (like
    /// chunks that are not loaded).
    pub fn set_lit(&mut self, pos: ChunkPos, lit: bool) {
        self.store.chunks.get_mut(&pos).unwrap().lit = lit;
    }

    /// `blocks_changed_in_chunk` for positions of one chunk whose blocks are already set (or
    /// unchanged), without section changes.
    pub fn check_blocks(&mut self, table: &impl LightTable, positions: &[BlockPos]) {
        let pos = ChunkPos::new(positions[0].x >> 4, positions[0].z >> 4);
        let mut area = LightArea::gather(&mut self.store, pos, self.dim);
        self.engine
            .blocks_changed_in_chunk(&mut area, table, positions, None);
        area.scatter(&mut self.store);
    }

    /// Forgets every change recorded so far (changed sections and originals), as if each
    /// chunk had just been moved out of its storage.
    pub fn forget_changes(&mut self) {
        for entry in self.store.chunks.values_mut() {
            if let Some(chunk) = entry.chunk.take() {
                entry.chunk = Some(AreaChunk::new(chunk.sections, chunk.light));
            }
        }
    }

    /// Whether engine operations changed a chunk's light as it is saved since the last
    /// [`TestWorld::forget_changes`].
    pub fn modified(&self, pos: ChunkPos) -> bool {
        self.chunk(pos).light_modified()
    }

    /// Applies block changes like a tick's light pass: blocks are set, then each changed chunk
    /// (in order of first change) gets one `blocks_changed_in_chunk` with its positions (in
    /// order of first change) and its section emptiness flips.
    pub fn edit(&mut self, table: &impl LightTable, edits: &[(i32, i32, i32, u16)]) {
        let count = self.dim.section_count();
        let mut order: Vec<ChunkPos> = Vec::new();
        let mut work: HashMap<ChunkPos, ChunkWork> = HashMap::new();
        for &(x, y, z, state) in edits {
            if self.block(x, y, z) == state {
                continue;
            }
            let flip = self.set(x, y, z, state);
            let pos = ChunkPos::new(x >> 4, z >> 4);
            let entry = work.entry(pos).or_insert_with(|| {
                order.push(pos);
                (Vec::new(), None)
            });
            let block = BlockPos::new(x, y, z);
            if !entry.0.contains(&block) {
                entry.0.push(block);
            }
            if let Some(empty) = flip {
                let section = ((y - self.dim.min_y) / 16) as usize;
                entry.1.get_or_insert_with(|| vec![None; count])[section] = Some(empty);
            }
        }
        for pos in order {
            let (positions, mut sections) = work.remove(&pos).unwrap();
            if !self.store.chunks[&pos].lit {
                continue;
            }
            let mut area = LightArea::gather(&mut self.store, pos, self.dim);
            self.engine.blocks_changed_in_chunk(
                &mut area,
                table,
                &positions,
                sections.as_deref_mut(),
            );
            area.scatter(&mut self.store);
        }
    }

    /// Batch relight of the given chunks (all must be lit).
    pub fn relight(&mut self, table: &impl LightTable, positions: &[ChunkPos]) -> usize {
        self.engine
            .relight_chunks(&mut self.store, self.dim, table, positions)
    }

    /// The light of a chunk.
    pub fn light_of(&self, pos: ChunkPos) -> &ChunkLight {
        &self.chunk(pos).light
    }

    /// Changed-section bits of a chunk, cleared.
    pub fn take_changed(&mut self, pos: ChunkPos, kind: LightKind) -> Vec<usize> {
        let chunk = self.chunk_mut(pos);
        let bits = match kind {
            LightKind::Sky => &mut chunk.changed_sky,
            LightKind::Block => &mut chunk.changed_block,
        };
        let out = bits.iter().collect();
        bits.clear();
        out
    }

    /// The nibble of light section `section_y` (absolute section y).
    pub fn nibble(&self, kind: LightKind, pos: ChunkPos, section_y: i32) -> &LightNibble {
        let index = (section_y - (self.dim.min_section_y() - 1)) as usize;
        &self.light_of(pos).nibbles(kind)[index]
    }

    /// Starlight state ids per light section, bottom first.
    pub fn states(&self, kind: LightKind, pos: ChunkPos) -> Vec<u8> {
        self.light_of(pos)
            .nibbles(kind)
            .iter()
            .map(LightNibble::state_id)
            .collect()
    }

    /// The stored level at a position (0 without data).
    pub fn level(&self, kind: LightKind, x: i32, y: i32, z: i32) -> u8 {
        let pos = ChunkPos::new(x >> 4, z >> 4);
        let section_y = y >> 4;
        let index = section_y - (self.dim.min_section_y() - 1);
        let nibbles = self.light_of(pos).nibbles(kind);
        let Some(nibble) = usize::try_from(index).ok().and_then(|i| nibbles.get(i)) else {
            return 0;
        };
        nibble.level(((x & 15) | ((z & 15) << 4) | ((y & 15) << 8)) as usize)
    }

    /// Lowest and highest y with light sections.
    pub fn light_y_range(&self) -> (i32, i32) {
        let min = (self.dim.min_section_y() - 1) * 16;
        (min, min + (self.dim.section_count() as i32 + 2) * 16 - 1)
    }
}

/// An independent reference: the brightest level any source reaches along any path, with the
/// engine's step rules (cost `max(1, dampening)`, face tests on both sides), over every
/// position of every chunk with light sections. Sky sources are the columns walked down from
/// the top of the light sections while faces allow and the dampening is 0. It ignores
/// nibble states, so it only applies where every reached section has data.
pub(super) fn reference(
    world: &TestWorld,
    table: &impl LightTable,
    kind: LightKind,
) -> HashMap<(i32, i32, i32), u8> {
    let (min_y, max_y) = world.light_y_range();
    let chunks = world.positions();
    let mut levels: HashMap<(i32, i32, i32), u8> = HashMap::new();
    let mut buckets: Vec<VecDeque<(i32, i32, i32)>> = (0..16).map(|_| VecDeque::new()).collect();
    let raise = |levels: &mut HashMap<(i32, i32, i32), u8>,
                 buckets: &mut Vec<VecDeque<_>>,
                 p,
                 level: u8| {
        let current = levels.entry(p).or_insert(0);
        if level > *current {
            *current = level;
            buckets[usize::from(level)].push_back(p);
        }
    };
    for pos in &chunks {
        for lz in 0..16 {
            for lx in 0..16 {
                let (x, z) = (pos.x * 16 + lx, pos.z * 16 + lz);
                match kind {
                    LightKind::Block => {
                        for y in min_y..=max_y {
                            let emission = table.props(world.block(x, y, z)).emission;
                            if emission > 0 {
                                raise(&mut levels, &mut buckets, (x, y, z), emission);
                            }
                        }
                    }
                    LightKind::Sky => {
                        let mut above = 0u16;
                        for y in (min_y..=max_y).rev() {
                            let current = world.block(x, y, z);
                            let above_face = if table.props(above).conditionally_opaque {
                                table.face(above, Direction::NegY)
                            } else {
                                FaceMask::EMPTY
                            };
                            let props = table.props(current);
                            let current_face = if props.conditionally_opaque {
                                table.face(current, Direction::PosY)
                            } else {
                                FaceMask::EMPTY
                            };
                            if faces_occlude(above_face, current_face) || props.dampening > 0 {
                                break;
                            }
                            raise(&mut levels, &mut buckets, (x, y, z), 15);
                            above = current;
                        }
                    }
                }
            }
        }
    }
    let loaded = |x: i32, y: i32, z: i32| {
        (min_y..=max_y).contains(&y) && chunks.contains(&ChunkPos::new(x >> 4, z >> 4))
    };
    for level in (2..16u8).rev() {
        while let Some((x, y, z)) = buckets[usize::from(level)].pop_front() {
            if levels.get(&(x, y, z)).copied() != Some(level) {
                continue;
            }
            let from = world.block(x, y, z);
            for direction in Direction::ALL {
                let [dx, dy, dz] = direction.offset();
                let (ox, oy, oz) = (x + dx, y + dy, z + dz);
                if !loaded(ox, oy, oz) {
                    continue;
                }
                let to = world.block(ox, oy, oz);
                let from_face = if table.props(from).conditionally_opaque {
                    table.face(from, direction)
                } else {
                    FaceMask::EMPTY
                };
                let to_props = table.props(to);
                let to_face = if to_props.conditionally_opaque {
                    table.face(to, direction.opposite())
                } else {
                    FaceMask::EMPTY
                };
                if faces_occlude(from_face, to_face) {
                    continue;
                }
                let target = i32::from(level) - i32::from(to_props.dampening.max(1));
                if target > 0 {
                    raise(&mut levels, &mut buckets, (ox, oy, oz), target as u8);
                }
            }
        }
    }
    levels
}

/// Asserts that every position of the world has the reference level. Positions in `Null`
/// sections are skipped for sky light (readers treat them as open sky or as dark, depending
/// on the terrain) and must be dark for block light.
pub(super) fn assert_matches_reference(
    world: &TestWorld,
    table: &impl LightTable,
    kind: LightKind,
) {
    let expected = reference(world, table, kind);
    let (min_y, max_y) = world.light_y_range();
    for pos in world.positions() {
        for y in min_y..=max_y {
            let null = world.nibble(kind, pos, y >> 4).is_null();
            if null && kind == LightKind::Sky {
                continue;
            }
            for lz in 0..16 {
                for lx in 0..16 {
                    let (x, z) = (pos.x * 16 + lx, pos.z * 16 + lz);
                    let want = expected.get(&(x, y, z)).copied().unwrap_or(0);
                    let got = world.level(kind, x, y, z);
                    assert_eq!(got, want, "{kind:?} light at ({x}, {y}, {z})");
                }
            }
        }
    }
}

/// Init with all-zero data and Uninit are the same light (they differ only until a reload).
pub(super) fn normalised(nibbles: &[LightNibble]) -> Vec<LightNibble> {
    nibbles
        .iter()
        .map(|nibble| match nibble {
            LightNibble::Init(layer) if layer.is_zero() => LightNibble::Uninit,
            other => other.clone(),
        })
        .collect()
}
