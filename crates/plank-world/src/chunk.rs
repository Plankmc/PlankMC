//! Chunk columns and their sections.

use std::sync::Arc;

use plank_data::GameVersion;
use plank_data::dimension::DimensionType;
use plank_types::ChunkPos;

use crate::block_flags::{FLUID, NOT_AIR, RANDOM_TICKS, flags_table};
use crate::heightmap::{self, HeightmapKind, Heightmaps};
use crate::scheduled_ticks::ScheduledTicks;
use crate::{
    BitStorage, BlockEntities, CarriedData, ChunkLight, ContainerKind, LightLayer, LightNibble,
    LightOrigin, Palette, PalettedContainer, PostProcessing, ProtoCarry,
};

/// What [`Chunk::set_block_state`] changed, for the caller's light and update bookkeeping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockWrite {
    /// The state that was there before.
    pub old: u16,
    /// The section's new "only air" value when the write flipped it (vanilla then calls
    /// `updateSectionStatus` on the light engine), else `None`.
    pub emptiness: Option<bool>,
    /// The old and new states differ in light properties (`hasDifferentLightProperties`), so
    /// the light engine must check the block (`checkBlock`).
    pub light_changed: bool,
}

impl BlockWrite {
    /// Whether the light engine has anything to do for this write: the light properties
    /// differ or the section's emptiness flipped. Without either, the chunk's light is still
    /// exactly what it was before the write.
    pub fn needs_light_work(&self) -> bool {
        self.light_changed || self.emptiness.is_some()
    }
}

/// `LightEngine.hasDifferentLightProperties`: different dampening or emission, or either
/// state uses its shape for light occlusion.
fn different_light_properties(old: u16, new: u16) -> bool {
    use plank_data::light;
    if old == new {
        return false;
    }
    let shape = |state| light::flags(state) & light::USE_SHAPE_FOR_LIGHT_OCCLUSION != 0;
    light::dampening(old) != light::dampening(new)
        || light::emission(old) != light::emission(new)
        || shape(old)
        || shape(new)
}

/// Flags of a container value (container values are block state ids) in a table resolved
/// once for the whole operation.
fn flags_of(table: &[u8; plank_data::blocks::STATE_SLOTS], value: u32) -> u8 {
    u16::try_from(value).map_or(0, |state| table[usize::from(state)])
}

/// A 16×16×16 section: block states, biomes, cached counts and the list of its randomly
/// ticking positions.
///
/// The random-tick list is Paper's per-section model (M9 design D10, TK §1.6.2): the container
/// indices (`(y << 8) | (z << 4) | x`, see [`ContainerKind::index`]) of every block whose state
/// randomly ticks ([`RANDOM_TICKS`]). A write that turns a non-ticking state into a ticking one
/// appends the position, the opposite write removes it (the last entry takes its place), a
/// write between two ticking states keeps it where it is; building a section from containers
/// lists the positions in index order. The list is derived state: its order depends on the
/// write history, so [`Section`] equality ignores it.
#[derive(Debug, Clone)]
pub struct Section {
    blocks: PalettedContainer,
    biomes: PalettedContainer,
    non_air: u16,
    fluids: u16,
    random_ticks: Vec<u16>,
}

impl PartialEq for Section {
    /// Same blocks, biomes and counts; the random-tick list's order is history, not content.
    fn eq(&self, other: &Self) -> bool {
        self.blocks == other.blocks
            && self.biomes == other.biomes
            && self.non_air == other.non_air
            && self.fluids == other.fluids
    }
}

impl Eq for Section {}

/// The container indices whose block state randomly ticks, in index order.
fn random_tick_positions(blocks: &PalettedContainer) -> Vec<u16> {
    let table = flags_table();
    let ticks = |value: u32| flags_of(table, value) & RANDOM_TICKS != 0;
    let indices = |matches: &dyn Fn(u32) -> bool| -> Vec<u16> {
        (0u16..)
            .zip(blocks.storage().iter())
            .filter(|&(_, raw)| matches(raw))
            .map(|(index, _)| index)
            .collect()
    };
    match blocks.palette() {
        Palette::Single(value) => {
            if ticks(*value) {
                (0u16..4096).collect()
            } else {
                Vec::new()
            }
        }
        Palette::Indirect(ids) => {
            let ticking: Vec<bool> = ids.iter().map(|&id| ticks(id)).collect();
            if !ticking.contains(&true) {
                return Vec::new();
            }
            indices(&|raw| {
                usize::try_from(raw)
                    .ok()
                    .and_then(|i| ticking.get(i))
                    .copied()
                    .unwrap_or(false)
            })
        }
        Palette::Global => indices(&ticks),
    }
}

impl Section {
    /// A section filled with one block state and one biome, on the noise-biome grid (64
    /// entries): what 26.3 stores and what 26.4 generation holds before its biomes step.
    pub fn filled(state: u16, biome: u32) -> Self {
        Self::from_containers(
            PalettedContainer::filled(ContainerKind::BlockStates, u32::from(state)),
            PalettedContainer::filled(ContainerKind::noise_biomes(), biome),
        )
    }

    /// A section filled with one block state and one biome, with the biome container a
    /// stored section of `version` has ([`ContainerKind::section_biomes`]): 64 entries for
    /// 26.3, 4096 for 26.4.
    pub fn filled_for(version: GameVersion, state: u16, biome: u32) -> Self {
        Self::from_containers(
            PalettedContainer::filled(ContainerKind::BlockStates, u32::from(state)),
            PalettedContainer::filled(ContainerKind::section_biomes(version), biome),
        )
    }

    /// A section from its containers (block states first). The counts are not stored on disk,
    /// so they are recomputed here, like vanilla's `recalcBlockCounts` (R15).
    ///
    /// The random-tick list is rebuilt too, in container index order (Moonrise rebuilds it with
    /// the counts).
    pub fn from_containers(blocks: PalettedContainer, biomes: PalettedContainer) -> Self {
        let table = flags_table();
        let non_air = blocks.count_matching(|s| flags_of(table, s) & NOT_AIR != 0);
        let fluids =
            blocks.count_matching(|s| flags_of(table, s) & (NOT_AIR | FLUID) == NOT_AIR | FLUID);
        let random_ticks = random_tick_positions(&blocks);
        Self {
            blocks,
            biomes,
            non_air: u16::try_from(non_air).unwrap_or(u16::MAX),
            fluids: u16::try_from(fluids).unwrap_or(u16::MAX),
            random_ticks,
        }
    }

    /// The block state container.
    pub fn blocks(&self) -> &PalettedContainer {
        &self.blocks
    }

    /// The biome container.
    pub fn biomes(&self) -> &PalettedContainer {
        &self.biomes
    }

    /// The kind of the biome container: [`ContainerKind::Biomes`] for the 4×4×4 grid (26.3
    /// sections, 26.4 noise biomes) or [`ContainerKind::BlockBiomes`] for one biome per block
    /// (26.4 sections). A section keeps this for its whole life, so readers follow it instead
    /// of asking the running version again.
    pub fn biome_kind(&self) -> ContainerKind {
        self.biomes.kind()
    }

    /// Whether the biome container holds one entry per block (26.4).
    pub fn has_block_biomes(&self) -> bool {
        self.biomes.kind() == ContainerKind::BlockBiomes
    }

    /// Sets every biome entry of the container to `biome`, whatever its grid.
    pub fn fill_biome(&mut self, biome: u32) {
        let size = self.biomes.kind().size();
        for index in 0..size {
            self.biomes.set(index, biome);
        }
    }

    /// The biome of the entry holding block-local `(x, y, z)` (each 0–15), read on the
    /// container's own grid: the block itself for a 26.4 section, the 4×4×4 cell containing it
    /// for a noise container. The cell is *not* the zoomed biome of 26.3; block reads of 26.3
    /// go through the zoom instead.
    pub fn biome_at(&self, x: usize, y: usize, z: usize) -> u32 {
        let kind = self.biomes.kind();
        let shift = 4 - kind.axis_bits();
        #[allow(clippy::cast_possible_truncation)]
        let (x, y, z) = ((x >> shift), (y >> shift), (z >> shift));
        self.biomes.get(kind.index(x, y, z))
    }

    /// Replaces a noise biome container with the 26.4 block one, every 4×4×4 cell written to
    /// the 64 blocks it covers ([`PalettedContainer::to_block_biomes`]). This is the upscale
    /// of a biome field that is uniform around the chunk (the flat, empty and debug
    /// generators' one biome, and a 26.3 chunk saved as 26.4). A block container is left
    /// unchanged.
    pub fn expand_biomes(&mut self) {
        self.biomes = self.biomes.to_block_biomes();
    }

    /// Replaces the biome container with a 26.4 block-grid one holding `biomes`, one id per
    /// block in the container's index order (`(y << 8) | (z << 4) | x`). The palette ends up
    /// in first-occurrence order, packed directly (see
    /// [`PalettedContainer::from_values`]); a section of one biome stays a single-valued
    /// container with no storage at all. An empty slice leaves the section unchanged.
    pub fn set_block_biomes(&mut self, biomes: &[u32]) {
        if biomes.is_empty() {
            return;
        }
        self.biomes = PalettedContainer::from_values(ContainerKind::BlockBiomes, biomes);
    }

    /// Replaces the biomes of a block-grid section with `biomes`, a
    /// [`ContainerKind::BlockBiomes`] container built by the caller.
    pub fn set_block_biome_container(&mut self, biomes: PalettedContainer) {
        debug_assert_eq!(
            biomes.kind(),
            ContainerKind::BlockBiomes,
            "a block biome container"
        );
        self.biomes = biomes;
    }

    /// Number of non-air blocks.
    pub fn non_air_count(&self) -> u16 {
        self.non_air
    }

    /// Number of non-air blocks whose fluid state is not empty (water, lava, waterlogged).
    pub fn fluid_count(&self) -> u16 {
        self.fluids
    }

    /// Whether the section contains only air (vanilla `hasOnlyAir`; `cave_air` counts as air).
    pub fn is_empty(&self) -> bool {
        self.non_air == 0
    }

    /// The randomly ticking positions as container indices (`(y << 8) | (z << 4) | x`), in
    /// list order: the random-tick loop draws `next_int() & 4095` and ticks the entry at that
    /// index when it is below the length (D10). See [`Section`] for how the list changes.
    pub fn random_ticks(&self) -> &[u16] {
        &self.random_ticks
    }

    /// Whether any block of the section randomly ticks (`isRandomlyTicking`): sections without
    /// one draw nothing.
    pub fn is_randomly_ticking(&self) -> bool {
        !self.random_ticks.is_empty()
    }

    /// The local `(x, y, z)` (each 0–15) of entry `index` of [`Section::random_ticks`], or
    /// `None` when `index` is not below the list length.
    pub fn random_tick(&self, index: usize) -> Option<(usize, usize, usize)> {
        let packed = usize::from(*self.random_ticks.get(index)?);
        Some((packed & 15, packed >> 8, (packed >> 4) & 15))
    }

    /// Block state at local coordinates (each 0–15).
    #[inline]
    pub fn block(&self, x: usize, y: usize, z: usize) -> u16 {
        let raw = self.blocks.get(ContainerKind::BlockStates.index(x, y, z));
        u16::try_from(raw).unwrap_or_default()
    }

    /// Fills `out` (bottom first) with the flags ([`block_flags`](crate::block_flags())) of the
    /// 16 blocks of column `(x, z)`: the surface and heightmap passes walk whole columns and
    /// only ask for flags, so they read a section once instead of resolving one block at a time.
    pub fn column_flags(&self, x: usize, z: usize, out: &mut [u8; 16]) {
        let kind = ContainerKind::BlockStates;
        let table = flags_table();
        match self.blocks.palette() {
            Palette::Single(value) => out.fill(flags_of(table, *value)),
            Palette::Indirect(ids) => {
                let mut index = kind.index(x, 0, z);
                for flags in out.iter_mut() {
                    let raw = self.blocks.storage().get(index);
                    *flags = ids.get(raw as usize).map_or(0, |&id| flags_of(table, id));
                    index += 256;
                }
            }
            Palette::Global => {
                let mut index = kind.index(x, 0, z);
                for flags in out.iter_mut() {
                    *flags = flags_of(table, self.blocks.storage().get(index));
                    index += 256;
                }
            }
        }
    }

    /// Sets the block state at local coordinates. Returns the previous state.
    ///
    /// The counts and the random-tick list follow the write.
    pub fn set_block(&mut self, x: usize, y: usize, z: usize, state: u16) -> u16 {
        self.set_block_with_table(flags_table(), x, y, z, state)
    }

    /// [`Section::set_block`] with the flags table already resolved for the caller's
    /// whole operation.
    fn set_block_with_table(
        &mut self,
        table: &[u8; plank_data::blocks::STATE_SLOTS],
        x: usize,
        y: usize,
        z: usize,
        state: u16,
    ) -> u16 {
        let index = ContainerKind::BlockStates.index(x, y, z);
        let old = u16::try_from(self.blocks.set(index, u32::from(state))).unwrap_or_default();
        if old != state {
            // One table resolution for both states, shared by the counts and the
            // random-tick check.
            let old_flags = table[usize::from(old)];
            let state_flags = table[usize::from(state)];
            self.adjust_counts(old_flags, -1);
            self.adjust_counts(state_flags, 1);
            let was_ticking = old_flags & RANDOM_TICKS != 0;
            let ticks = state_flags & RANDOM_TICKS != 0;
            if was_ticking != ticks {
                // Container indices are below 4096.
                let packed = u16::try_from(index).unwrap_or(u16::MAX);
                if ticks {
                    self.random_ticks.push(packed);
                } else if let Some(at) = self.random_ticks.iter().position(|&p| p == packed) {
                    self.random_ticks.swap_remove(at);
                }
            }
        }
        old
    }

    /// Sets the biome at container coordinates: a 4×4×4 cell (0–3) on the noise grid, a block
    /// (0–15) on the 26.4 block grid. Out-of-range coordinates are a debug assertion, not a
    /// silent wrong cell.
    pub fn set_biome(&mut self, x: usize, y: usize, z: usize, biome: u32) {
        let index = self.biomes.kind().index(x, y, z);
        self.biomes.set(index, biome);
    }

    /// Applies `(container index, block state)` writes in order, exactly like
    /// [`Section::set_block`] on each, faster: the block container is replayed on a flat
    /// buffer and packed once. Returns whether any block changed.
    pub fn set_blocks(&mut self, writes: impl Iterator<Item = (u16, u16)>) -> bool {
        let Section {
            blocks,
            non_air,
            fluids,
            random_ticks,
            ..
        } = self;
        let mut changed = false;
        // One table resolution for the whole batch of writes, not one per block.
        let table = flags_table();
        blocks.set_many(
            writes.map(|(index, state)| (usize::from(index), u32::from(state))),
            |index, old, new| {
                changed = true;
                let old = u16::try_from(old).unwrap_or_default();
                let new = u16::try_from(new).unwrap_or_default();
                let old_flags = table[usize::from(old)];
                let new_flags = table[usize::from(new)];
                apply_count_delta(non_air, fluids, old_flags, -1);
                apply_count_delta(non_air, fluids, new_flags, 1);
                let was_ticking = old_flags & RANDOM_TICKS != 0;
                let ticks = new_flags & RANDOM_TICKS != 0;
                if was_ticking != ticks {
                    // Container indices are below 4096.
                    let packed = u16::try_from(index).unwrap_or(u16::MAX);
                    if ticks {
                        random_ticks.push(packed);
                    } else if let Some(at) = random_ticks.iter().position(|&p| p == packed) {
                        random_ticks.swap_remove(at);
                    }
                }
            },
        );
        changed
    }

    fn adjust_counts(&mut self, flags: u8, delta: i16) {
        apply_count_delta(&mut self.non_air, &mut self.fluids, flags, delta);
    }
}

/// Applies `delta` to the section counts for a state with `flags`: non-air states count in
/// `non_air`, fluids also in `fluids`.
fn apply_count_delta(non_air: &mut u16, fluids: &mut u16, flags: u8, delta: i16) {
    if flags & NOT_AIR == 0 {
        return;
    }
    // Same answer as the old `u16::try_from(i32::from(count) + delta).unwrap_or_default()`
    // (a count out of range becomes 0) without the i32 round trip.
    let apply = |count: &mut u16| {
        *count = count.checked_add_signed(delta).unwrap_or_default();
    };
    apply(non_air);
    if flags & FLUID != 0 {
        apply(fluids);
    }
}

/// Everything a [`Chunk`] is made of, for building one from stored data
/// ([`Chunk::from_parts`]).
#[derive(Debug, Clone)]
pub struct ChunkParts {
    /// The chunk position.
    pub pos: ChunkPos,
    /// The dimension, which fixes the section count and the bottom of the world.
    pub dimension: &'static DimensionType,
    /// One section per 16 blocks of the dimension's height, bottom first.
    pub sections: Vec<Section>,
    /// Light for `sections + 2` light sections.
    pub light: ChunkLight,
    /// Heightmaps for the dimension's height.
    pub heightmaps: Heightmaps,
    /// Block entities.
    pub block_entities: BlockEntities,
    /// `InhabitedTime`, in ticks.
    pub inhabited_time: i64,
    /// NBT kept verbatim for the next save.
    pub carried: CarriedData,
    /// The positions generation marked that were not post-processed yet (empty for chunks
    /// that were).
    pub post_processing: PostProcessing,
}

/// [`Chunk::from_parts`] got parts that do not fit the dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ChunkError {
    /// The section count differs from the dimension's.
    #[error("expected {expected} sections, got {actual}")]
    SectionCount {
        /// Sections the dimension has.
        expected: usize,
        /// Sections supplied.
        actual: usize,
    },
    /// The light section count is not `sections + 2`.
    #[error("expected {expected} light sections, got {actual}")]
    LightCount {
        /// Light sections required.
        expected: usize,
        /// Light sections supplied.
        actual: usize,
    },
}

/// A chunk column: sections from the bottom of the world to the top, light, heightmaps, block
/// entities and the NBT Plank keeps without simulating it.
///
/// Sections, light, block entities and carried data are shared (`Arc`) and copied on first
/// write, so cloning a chunk for a save is cheap and the clone is an independent snapshot.
/// It tracks whether it changed since it was last handed to storage ([`Chunk::is_unsaved`]).
// The debug view is one of a few fixed functions, compared only by tests of whole chunks.
#[allow(unpredictable_function_pointer_comparisons)]
#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    pos: ChunkPos,
    min_section_y: i32,
    sections: Vec<Arc<Section>>,
    light: ChunkLight,
    heightmaps: Heightmaps,
    /// Section edits made the stored FINAL heightmaps unreliable (R26).
    heightmaps_stale: bool,
    block_entities: Arc<BlockEntities>,
    post_processing: Arc<PostProcessing>,
    /// Scheduled block and fluid ticks: the pending lists as loaded and the queued ticks (M9
    /// design D3).
    ticks: Arc<ScheduledTicks>,
    inhabited_time: i64,
    carried: CarriedData,
    /// Entities generated with the chunk (structure mobs, chest minecarts, armor stands) that
    /// the server has not moved into the chunk's entity slot yet. They are not part of the
    /// terrain record: a full chunk's entities live in its entity chunk.
    generated_entities: Arc<Vec<plank_nbt::Compound>>,
    /// The chunk was generated but its generation creature pass (vanilla's `SPAWN` status)
    /// has not run yet: it is stored at `light`, as vanilla does, until it has.
    creature_pass_pending: bool,
    /// The chunk has changes that are not saved yet.
    unsaved: bool,
    /// The debug world's fixed view of the blocks, when the level is one ([`Chunk::set_debug_blocks`]).
    debug_blocks: Option<DebugBlocks>,
}

/// The block state of a debug level at world coordinates `(x, y, z)`.
pub type DebugBlocks = fn(i32, i32, i32) -> u16;

impl Chunk {
    /// Makes this chunk read as a chunk of a debug level, with `blocks` as its block states,
    /// and refuse [`Chunk::set_block_state`] (vanilla's `Level.setBlock` refuses every write
    /// there). `None` turns it off. It is not stored: the sections are untouched.
    pub fn set_debug_blocks(&mut self, blocks: Option<DebugBlocks>) {
        self.debug_blocks = blocks;
    }

    /// An all-air chunk for a dimension, with every section in `biome`.
    ///
    /// It has zeroed FINAL heightmaps (exact for air), light sections without data and no
    /// block entities. The chunk is new content, so it starts unsaved.
    pub fn empty(pos: ChunkPos, dimension: &DimensionType, biome: u32) -> Self {
        let count = dimension.section_count();
        // All sections are equal: share one until a section is written.
        let section = Arc::new(Section::filled(0, biome));
        let mut heightmaps = Heightmaps::new(count * 16);
        let bits = Heightmaps::bits_for_height(count * 16);
        for kind in HeightmapKind::FINAL {
            heightmaps.set(kind, BitStorage::new(bits, 256));
        }
        Self {
            pos,
            min_section_y: dimension.min_section_y(),
            sections: vec![section; count],
            light: ChunkLight::null(count + 2),
            heightmaps,
            heightmaps_stale: false,
            block_entities: Arc::default(),
            post_processing: Arc::new(PostProcessing::new(count)),
            ticks: Arc::default(),
            inhabited_time: 0,
            carried: CarriedData::default(),
            generated_entities: Arc::default(),
            creature_pass_pending: false,
            unsaved: true,
            debug_blocks: None,
        }
    }

    /// [`Chunk::empty`] with the section biome containers of a stored chunk of `version`
    /// ([`ContainerKind::section_biomes`]): 64 entries for 26.3, 4096 for 26.4.
    pub fn empty_for(
        version: GameVersion,
        pos: ChunkPos,
        dimension: &DimensionType,
        biome: u32,
    ) -> Self {
        let count = dimension.section_count();
        let section = Arc::new(Section::filled_for(version, 0, biome));
        let mut chunk = Self::empty(pos, dimension, biome);
        chunk.sections = vec![section; count];
        chunk
    }

    /// The kind of the section biome containers ([`Section::biome_kind`]); `None` for a chunk
    /// without sections. 26.3 chunks and 26.4 chunks being generated hold
    /// [`ContainerKind::Biomes`], finished 26.4 chunks [`ContainerKind::BlockBiomes`].
    pub fn biome_kind(&self) -> Option<ContainerKind> {
        self.sections.first().map(|section| section.biome_kind())
    }

    /// Replaces the biome container of section `index` with 26.4 block biomes, one per block
    /// in the container's index order. Biomes touch neither the heightmaps nor the light; the
    /// chunk becomes unsaved. Returns whether the section exists.
    pub fn set_section_block_biomes(&mut self, index: usize, biomes: &[u32]) -> bool {
        let Some(section) = self.sections.get_mut(index) else {
            return false;
        };
        Arc::make_mut(section).set_block_biomes(biomes);
        self.unsaved = true;
        true
    }

    /// Gives every section 26.4's block biome container, each 4×4×4 cell expanded to the
    /// blocks it covers ([`Section::expand_biomes`]). Like [`Chunk::set_section_block_biomes`]
    /// it touches neither the heightmaps nor the light: biomes do not change blocks. A chunk
    /// that is already on the block grid is left as it is.
    pub fn expand_biomes(&mut self) {
        if self
            .sections
            .iter()
            .all(|section| section.has_block_biomes())
        {
            return;
        }
        for section in &mut self.sections {
            Arc::make_mut(section).expand_biomes();
        }
        self.unsaved = true;
    }

    /// Rewrites the biomes through `resolve` (`/fillbiome`'s `fillBiomesFromNoise` in
    /// 26.3, `fillBiomes` in 26.4): with `block_grid` the resolver sees every block, without
    /// it every 4×4×4 cell once, at the cell's corner block; it gets the entry's current
    /// biome id and returns the id to write. A noise section asked for the block grid is
    /// expanded first ([`Section::expand_biomes`]); a block section asked for the cell grid
    /// has each cell written whole. Like [`Chunk::expand_biomes`] this touches neither the
    /// heightmaps nor the light, and leaves a section whose entries all resolve to
    /// themselves untouched. Returns whether any entry changed; the chunk becomes unsaved
    /// then.
    pub fn fill_biomes(
        &mut self,
        block_grid: bool,
        resolve: &mut dyn FnMut(i32, i32, i32, u32) -> u32,
    ) -> bool {
        let pos = self.pos();
        let small = |value: usize| i32::try_from(value).unwrap_or(0);
        let mut changed_any = false;
        for index in 0..self.sections.len() {
            if block_grid && !self.sections[index].has_block_biomes() {
                let section = Arc::make_mut(&mut self.sections[index]);
                section.expand_biomes();
            }
            let kind = self.sections[index].biome_kind();
            let section_y = self.min_y() + small(index) * 16;
            let mut changed = false;
            let values: Vec<u32> = match (block_grid, kind) {
                (true, _) => (0..kind.size())
                    .map(|entry| {
                        let current = self.sections[index].biomes().get(entry);
                        let next = resolve(
                            pos.min_block_x() + small(entry & 15),
                            section_y + small((entry >> 8) & 15),
                            pos.min_block_z() + small((entry >> 4) & 15),
                            current,
                        );
                        changed |= next != current;
                        next
                    })
                    .collect(),
                (false, ContainerKind::Biomes) => (0..kind.size())
                    .map(|entry| {
                        let current = self.sections[index].biomes().get(entry);
                        let next = resolve(
                            (pos.x * 4 + small(entry & 3)) * 4,
                            ((self.min_section_y + small(index)) * 4 + small((entry >> 4) & 3)) * 4,
                            (pos.z * 4 + small((entry >> 2) & 3)) * 4,
                            current,
                        );
                        changed |= next != current;
                        next
                    })
                    .collect(),
                (false, _) => {
                    // A block container filled on the cell grid: resolve each cell once at
                    // its lowest block, then write the whole cell.
                    let mut values: Vec<u32> = (0..kind.size())
                        .map(|entry| self.sections[index].biomes().get(entry))
                        .collect();
                    for cell in 0..64_usize {
                        let (cx, cy, cz) = (cell & 3, (cell >> 4) & 3, (cell >> 2) & 3);
                        let lowest = ((cy * 4) << 8) | ((cz * 4) << 4) | (cx * 4);
                        let current = values[lowest];
                        let next = resolve(
                            pos.min_block_x() + small(cx * 4),
                            section_y + small(cy * 4),
                            pos.min_block_z() + small(cz * 4),
                            current,
                        );
                        if next != current {
                            changed = true;
                            for dy in 0..4_usize {
                                for dz in 0..4_usize {
                                    for dx in 0..4_usize {
                                        let at = ((cy * 4 + dy) << 8)
                                            | ((cz * 4 + dz) << 4)
                                            | (cx * 4 + dx);
                                        values[at] = next;
                                    }
                                }
                            }
                        }
                    }
                    values
                }
            };
            if changed {
                Arc::make_mut(&mut self.sections[index]).biomes =
                    PalettedContainer::from_values(kind, &values);
                changed_any = true;
            }
        }
        if changed_any {
            self.unsaved = true;
        }
        changed_any
    }

    /// Whether the sections hold one biome per block (26.4) rather than one per 4×4×4 cell.
    pub fn has_block_biomes(&self) -> bool {
        self.sections
            .first()
            .is_some_and(|section| section.has_block_biomes())
    }

    /// The biome at world-local `x`/`z` and absolute `y`, with `y` clamped into the world like
    /// `ChunkAccess.getBiome` (26.4): on a noise container it is the 4×4×4 cell holding the
    /// block, on 26.4's block container the block itself. 0 for a chunk without sections.
    pub fn biome_at(&self, x: i32, y: i32, z: i32) -> u32 {
        let Some(last) = self.sections.len().checked_sub(1) else {
            return 0;
        };
        let top = self
            .min_y()
            .saturating_add(i32::try_from(self.height()).unwrap_or(0))
            .saturating_sub(1);
        let y = y.clamp(self.min_y(), top);
        let offset = usize::try_from(i64::from(y) - i64::from(self.min_y())).unwrap_or(0);
        #[allow(clippy::cast_sign_loss, reason = "masked to 0..=15")]
        let (x, z) = ((x & 15) as usize, (z & 15) as usize);
        self.sections[(offset >> 4).min(last)].biome_at(x, offset & 15, z)
    }

    /// A chunk from stored parts (the chunk codec's output), unchanged. It matches its stored
    /// copy, so it starts saved.
    ///
    /// Heightmaps are taken as given; missing kinds stay missing (the codec primes the FINAL
    /// ones it needs). Heightmaps built for another height cannot be used and are replaced by
    /// freshly primed FINAL kinds.
    pub fn from_parts(parts: ChunkParts) -> Result<Self, ChunkError> {
        let expected = parts.dimension.section_count();
        if parts.sections.len() != expected {
            return Err(ChunkError::SectionCount {
                expected,
                actual: parts.sections.len(),
            });
        }
        if parts.light.len() != expected + 2 {
            return Err(ChunkError::LightCount {
                expected: expected + 2,
                actual: parts.light.len(),
            });
        }
        let height = expected * 16;
        let reprime = parts.heightmaps.height() != height;
        let mut chunk = Self {
            pos: parts.pos,
            min_section_y: parts.dimension.min_section_y(),
            sections: parts.sections.into_iter().map(Arc::new).collect(),
            light: parts.light,
            heightmaps: if reprime {
                Heightmaps::new(height)
            } else {
                parts.heightmaps
            },
            heightmaps_stale: false,
            block_entities: Arc::new(parts.block_entities),
            post_processing: Arc::new(if parts.post_processing.sections().len() == expected {
                parts.post_processing
            } else {
                PostProcessing::new(expected)
            }),
            ticks: Arc::default(),
            inhabited_time: parts.inhabited_time,
            carried: parts.carried,
            generated_entities: Arc::default(),
            creature_pass_pending: false,
            unsaved: false,
            debug_blocks: None,
        };
        if reprime {
            chunk.prime_heightmaps(&HeightmapKind::FINAL);
        }
        Ok(chunk)
    }

    /// Whether the chunk's own content changed since it was last saved (a new chunk was never
    /// saved). The scheduled ticks are not part of it: the save paths ask
    /// [`Chunk::is_unsaved_at`].
    pub fn is_unsaved(&self) -> bool {
        self.unsaved
    }

    /// Whether the chunk must be saved at game time `game_time` (Paper's rule, from its chunk
    /// system): its own content changed ([`Chunk::is_unsaved`]) or either tick list is dirty
    /// at `game_time` ([`ScheduledTicks::is_dirty`]: a tick was scheduled or polled since the
    /// last save, or ticks are queued and the game time moved since the last save or the
    /// unpack). Pending ticks never count.
    pub fn is_unsaved_at(&self, game_time: i64) -> bool {
        self.unsaved || self.ticks.is_dirty(game_time)
    }

    /// Records that the chunk has changes that are not saved yet.
    pub fn mark_unsaved(&mut self) {
        self.unsaved = true;
    }

    /// Records that the chunk's current content was handed to storage; the tick lists' save
    /// state is left alone (the save paths use [`Chunk::mark_saved_at`]).
    pub fn mark_saved(&mut self) {
        self.unsaved = false;
    }

    /// Records that the chunk, its ticks packed at game time `game_time`, was handed to
    /// storage: the chunk and both tick lists are clean at `game_time`
    /// ([`ScheduledTicks::mark_saved`]). Clean tick lists are not touched (they stay shared
    /// with the save's snapshot): their queue is empty, so the time of their last save does
    /// not matter until a tick is scheduled (dirty) or unpacked (a new time), or it already
    /// is `game_time`.
    pub fn mark_saved_at(&mut self, game_time: i64) {
        self.unsaved = false;
        if self.ticks.is_dirty(game_time) {
            Arc::make_mut(&mut self.ticks).mark_saved(game_time);
        }
    }

    /// The chunk position.
    pub fn pos(&self) -> ChunkPos {
        self.pos
    }

    /// Whether the chunk answers blocks from a debug level's layout
    /// ([`Chunk::set_debug_blocks`]) instead of its sections.
    pub fn has_debug_blocks(&self) -> bool {
        self.debug_blocks.is_some()
    }

    /// The sections, bottom first.
    pub fn sections(&self) -> &[Arc<Section>] {
        &self.sections
    }

    /// Section Y of the lowest section.
    #[inline]
    pub fn min_section_y(&self) -> i32 {
        self.min_section_y
    }

    /// Lowest block Y.
    #[inline]
    pub fn min_y(&self) -> i32 {
        self.min_section_y * 16
    }

    /// Total height in blocks.
    #[inline]
    pub fn height(&self) -> usize {
        self.sections.len() * 16
    }

    /// Block state at local x/z (0–15) and absolute y. Air outside the chunk.
    ///
    /// In a debug level ([`Chunk::set_debug_blocks`]) the state is the debug world's own,
    /// whatever the sections hold, as vanilla's `LevelChunk.getBlockState` does there.
    #[inline]
    pub fn block(&self, x: usize, y: i32, z: usize) -> u16 {
        if x >= 16 || z >= 16 {
            return 0;
        }
        if let Some(debug_blocks) = self.debug_blocks {
            let local_x = i32::try_from(x).unwrap_or(0);
            let local_z = i32::try_from(z).unwrap_or(0);
            return debug_blocks(self.pos.x * 16 + local_x, y, self.pos.z * 16 + local_z);
        }
        let Some(offset) = self.block_offset(y) else {
            return 0;
        };
        self.sections[offset >> 4].block(x, offset & 15, z)
    }

    /// Sets a block at local x/z (0–15) and absolute y. Ignored outside the chunk.
    ///
    /// When the state changes, like vanilla's `LevelChunk.setBlockState`: the stored FINAL
    /// heightmaps are updated with vanilla's `Heightmap.update` (R26; `_WG` kinds are
    /// untouched), the chunk becomes unsaved and its light origin becomes
    /// [`LightOrigin::Computed`] (R35). Light levels themselves are not recomputed.
    pub fn set_block(&mut self, x: usize, y: i32, z: usize, state: u16) {
        if self.store_block(x, y, z, state, flags_table()) {
            self.touched();
        }
    }

    /// [`Chunk::set_block`] without the heightmap update, for a pass that writes many blocks
    /// and primes the heightmaps once at the end (the terrain fill, surface and carvers): the
    /// heightmaps become stale, like after [`Chunk::section_mut`], until
    /// [`Chunk::prime_heightmaps`] runs. The blocks, counts, random-tick list, unsaved flag
    /// and light origin change exactly as with [`Chunk::set_block`].
    pub fn set_block_unmapped(&mut self, x: usize, y: i32, z: usize, state: u16) {
        if x >= 16 || z >= 16 {
            return;
        }
        let Some((index, local_y)) = self.section_at(y) else {
            return;
        };
        let old = if let Some(section) = Arc::get_mut(&mut self.sections[index]) {
            // Unshared: the write itself reports the old state, no separate read.
            section.set_block(x, local_y, z, state)
        } else {
            // Shared: check before copying the section.
            if self.sections[index].block(x, local_y, z) == state {
                return;
            }
            Arc::make_mut(&mut self.sections[index]).set_block(x, local_y, z, state)
        };
        if old == state {
            return;
        }
        self.heightmaps_stale = true;
        self.touched();
    }

    /// The section write and the heightmap update of [`Chunk::set_block`], without the unsaved
    /// flag and the light origin; whether the state changed. `table` is the flags table
    /// resolved once for the caller's operation.
    fn store_block(
        &mut self,
        x: usize,
        y: i32,
        z: usize,
        state: u16,
        table: &[u8; plank_data::blocks::STATE_SLOTS],
    ) -> bool {
        if x >= 16 || z >= 16 {
            return false;
        }
        let Some((index, local_y)) = self.section_at(y) else {
            return false;
        };
        let changed = if let Some(section) = Arc::get_mut(&mut self.sections[index]) {
            section.set_block_with_table(table, x, local_y, z, state) != state
        } else {
            if self.sections[index].block(x, local_y, z) == state {
                return false;
            }
            Arc::make_mut(&mut self.sections[index])
                .set_block_with_table(table, x, local_y, z, state);
            true
        };
        if !changed {
            return false;
        }
        let sections = &self.sections;
        let column = (x, index * 16 + local_y, z);
        // One flag lookup for all four FINAL kinds (each used to repeat it).
        let flags = table[usize::from(state)];
        for kind in HeightmapKind::FINAL {
            if let Some(storage) = self.heightmaps.get_mut(kind) {
                heightmap::update(storage, kind, sections, column, flags);
            }
        }
        true
    }

    /// Writes a block like the storage part of vanilla's `LevelChunk.setBlockState`, at
    /// local x/z (0–15) and absolute y, and reports what changed. `None` (nothing written)
    /// outside the chunk, when the state is already there, or when an air state is written
    /// into a section with only air.
    ///
    /// Like [`Chunk::set_block`] it updates the FINAL heightmaps and makes the chunk unsaved.
    /// The light origin becomes [`LightOrigin::Computed`] (R35) only when the write needs light
    /// work ([`BlockWrite::needs_light_work`]); a write that needs none (an observer or a
    /// repeater changing state, stone into dirt) leaves the light exactly right for the new
    /// blocks, so it keeps its origin, as Paper keeps its light. Block entities, neighbour
    /// effects and light work are the caller's: the result says whether the section's
    /// emptiness flipped and whether the light properties differ.
    pub fn set_block_state(
        &mut self,
        x: usize,
        y: i32,
        z: usize,
        state: u16,
    ) -> Option<BlockWrite> {
        if x >= 16 || z >= 16 || self.debug_blocks.is_some() {
            return None;
        }
        let (index, local_y) = self.section_at(y)?;
        let was_empty = self.sections[index].is_empty();
        // One table resolution serves the emptiness check, the section write and the
        // heightmap update of this write.
        let table = flags_table();
        if was_empty && table[usize::from(state)] & NOT_AIR == 0 {
            return None;
        }
        let old = self.sections[index].block(x, local_y, z);
        if old == state {
            return None;
        }
        self.store_block(x, y, z, state, table);
        let is_empty = self.sections[index].is_empty();
        let write = BlockWrite {
            old,
            emptiness: (was_empty != is_empty).then_some(is_empty),
            light_changed: different_light_properties(old, state),
        };
        if write.needs_light_work() {
            self.touched();
        } else {
            self.unsaved = true;
        }
        Some(write)
    }

    /// The block offset of absolute `y` within the chunk (section 0 starts at `min_y`), if it
    /// is inside the build height.
    #[inline]
    fn block_offset(&self, y: i32) -> Option<usize> {
        // i64: `y` can come from disk (block-entity positions are read leniently, R17), and
        // the difference must not overflow for any i32 pair.
        let offset = i64::from(y) - i64::from(self.min_y());
        if offset < 0 || offset >= i64::try_from(self.height()).unwrap_or(i64::MAX) {
            return None;
        }
        usize::try_from(offset).ok()
    }

    #[inline]
    fn section_at(&self, y: i32) -> Option<(usize, usize)> {
        self.block_offset(y)
            .map(|offset| (offset >> 4, offset & 15))
    }

    /// Records a content change: unsaved, and the light no longer is what was loaded.
    fn touched(&mut self) {
        self.unsaved = true;
        if self.light.origin() != LightOrigin::Computed {
            self.light = self.light.with_origin(LightOrigin::Computed);
        }
    }

    /// Mutable access to a section by index (0 = bottom). When the section exists, the chunk
    /// becomes unsaved, its light origin [`LightOrigin::Computed`] and its heightmaps stale:
    /// edits through this reference cannot be tracked per column, so encoders use freshly
    /// primed heightmaps until [`Chunk::prime_heightmaps`] runs (R26).
    pub fn section_mut(&mut self, index: usize) -> Option<&mut Section> {
        if index >= self.sections.len() {
            return None;
        }
        self.touched();
        self.heightmaps_stale = true;
        self.sections.get_mut(index).map(Arc::make_mut)
    }

    /// Whether the stored FINAL heightmaps may be out of date (see [`Chunk::section_mut`]).
    pub fn heightmaps_stale(&self) -> bool {
        self.heightmaps_stale
    }

    /// A freshly primed heightmap of `kind` (vanilla `primeHeightmaps`), whatever is stored.
    /// Encoders use it while the stored heightmaps are stale.
    pub fn primed_heightmap(&self, kind: HeightmapKind) -> BitStorage {
        heightmap::prime(&self.sections, &[kind])
            .pop()
            .unwrap_or_else(|| BitStorage::new(Heightmaps::bits_for_height(self.height()), 256))
    }

    /// Recomputes and stores the heightmaps of `kinds` with vanilla's priming (only
    /// `minecraft:air` is skipped untested). It clears the stale flag once every stored FINAL
    /// kind has been primed. It does not make the chunk unsaved: the blocks did not change.
    pub fn prime_heightmaps(&mut self, kinds: &[HeightmapKind]) {
        for (kind, storage) in kinds.iter().zip(heightmap::prime(&self.sections, kinds)) {
            self.heightmaps.set(*kind, storage);
        }
        if self.heightmaps_stale {
            self.heightmaps_stale = HeightmapKind::FINAL
                .iter()
                .any(|kind| self.heightmaps.get(*kind).is_some() && !kinds.contains(kind));
        }
    }

    /// Takes over what a replaced proto chunk carries (R19): its inhabited time, and its kept
    /// root keys (`structures`, `ChunkBukkitValues`) into the carried root, replacing keys of
    /// the same name in place. Like vanilla's proto-to-full promotion. The chunk becomes
    /// unsaved.
    pub fn adopt_proto(&mut self, carry: &ProtoCarry) {
        self.inhabited_time = carry.inhabited_time;
        let root = self.carried.root_mut();
        for (key, value) in carry.keep.iter() {
            root.insert(key, value.clone());
        }
        self.unsaved = true;
    }

    /// The light.
    pub fn light(&self) -> &ChunkLight {
        &self.light
    }

    /// Mutable light, origin included: the light engine works on it in place. Nothing else
    /// changes (the chunk does not become unsaved and the origin stays as it is); the caller
    /// marks the chunk unsaved when the light data changed.
    pub fn light_mut(&mut self) -> &mut ChunkLight {
        &mut self.light
    }

    /// Moves the light out (origin and emptiness maps included) for the light engine's working
    /// set, leaving light without sections until [`Chunk::put_light`] puts it back. Unlike
    /// [`Chunk::set_light`], neither call changes the origin or the unsaved flag.
    pub fn take_light(&mut self) -> ChunkLight {
        std::mem::replace(&mut self.light, ChunkLight::null(0))
    }

    /// Puts back light taken by [`Chunk::take_light`], as it is (origin included). Light for
    /// another section count is padded with [`LightNibble::Null`] or truncated, keeping its
    /// origin.
    pub fn put_light(&mut self, light: ChunkLight) {
        self.light = light.resized(self.sections.len() + 2);
    }

    /// Replaces the light. The chunk becomes unsaved and the origin is
    /// [`LightOrigin::Computed`] whatever `light` says: only light loaded from disk
    /// ([`Chunk::from_parts`]) is trusted (R35). Light for another section count is padded
    /// with [`LightNibble::Null`] or truncated to `sections + 2`.
    pub fn set_light(&mut self, light: ChunkLight) {
        self.light = light
            .resized(self.sections.len() + 2)
            .with_origin(LightOrigin::Computed);
        self.unsaved = true;
    }

    /// Initializes light without propagation (R34), Plank's light until a real engine exists
    /// (roadmap M8).
    ///
    /// Column tops come from scanning the blocks for non-air (never from the stored
    /// heightmaps): sky light is 15 at and above the top, 0 below. Light sections above the
    /// highest non-empty section plus one have no data ([`LightNibble::Null`]); the client
    /// treats them as full sky light, like Paper. Below that, block light is
    /// [`LightNibble::Uninit`]; sky light is `Uninit` when all zero and
    /// [`LightNibble::Init`] otherwise, or `Null` everywhere without skylight. The origin is
    /// [`LightOrigin::Computed`] and the chunk becomes unsaved.
    ///
    /// For flat terrain made of opaque blocks this equals Paper's relight: classic flat gives
    /// sky light in sections 1 and 2, an empty sky bit in 0 and empty block bits in 0–2.
    pub fn fill_simple_light(&mut self, has_skylight: bool) {
        let light_sections = self.sections.len() + 2;
        let surface = self.primed_heightmap(HeightmapKind::WorldSurface);
        let tops: Vec<i64> = surface.iter().map(i64::from).collect();
        let lowest_top = tops.iter().copied().min().unwrap_or_default();
        let highest_top = tops.iter().copied().max().unwrap_or_default();
        let highest_non_empty = self.sections.iter().rposition(|s| !s.is_empty());
        let last_lit = highest_non_empty
            .map_or(1, |s| s + 2)
            .min(light_sections - 1);
        let mut sky = Vec::with_capacity(light_sections);
        let mut block = Vec::with_capacity(light_sections);
        for light_index in 0..light_sections {
            if light_index > last_lit {
                sky.push(LightNibble::Null);
                block.push(LightNibble::Null);
                continue;
            }
            block.push(LightNibble::Uninit);
            if !has_skylight {
                sky.push(LightNibble::Null);
                continue;
            }
            // Light section `i` covers offsets [(i - 1) * 16, i * 16) from the bottom.
            let base = (i64::try_from(light_index).unwrap_or_default() - 1) * 16;
            let layer = if base >= highest_top {
                LightLayer::filled(15)
            } else if base + 16 <= lowest_top {
                LightLayer::filled(0)
            } else {
                let mut layer = LightLayer::filled(0);
                for z in 0..16 {
                    for x in 0..16 {
                        let top = tops[x + z * 16];
                        for y in 0..16usize {
                            if base + i64::try_from(y).unwrap_or_default() >= top {
                                layer.set(x, y, z, 15);
                            }
                        }
                    }
                }
                layer.compact();
                layer
            };
            sky.push(if layer.is_zero() {
                LightNibble::Uninit
            } else {
                LightNibble::Init(layer)
            });
        }
        self.light = ChunkLight::new(LightOrigin::Computed, sky, block);
        self.unsaved = true;
    }

    /// The stored heightmaps (possibly stale, see [`Chunk::heightmaps_stale`]).
    pub fn heightmaps(&self) -> &Heightmaps {
        &self.heightmaps
    }

    /// Mutable heightmaps. The chunk becomes unsaved.
    pub fn heightmaps_mut(&mut self) -> &mut Heightmaps {
        self.unsaved = true;
        &mut self.heightmaps
    }

    /// The block entities.
    pub fn block_entities(&self) -> &BlockEntities {
        &self.block_entities
    }

    /// Mutable block entities (unshared on first write). The chunk becomes unsaved.
    pub fn block_entities_mut(&mut self) -> &mut BlockEntities {
        self.unsaved = true;
        Arc::make_mut(&mut self.block_entities)
    }

    /// Mutable block entities (unshared on first write) without making the chunk unsaved: for
    /// values vanilla changes without `setChanged` (a furnace's timers, a hopper's cooldown),
    /// which a save writes only when the chunk is saved for another reason.
    pub fn block_entities_quiet_mut(&mut self) -> &mut BlockEntities {
        Arc::make_mut(&mut self.block_entities)
    }

    /// Positions that world generation must revisit after feature placement.
    pub fn post_processing(&self) -> &PostProcessing {
        &self.post_processing
    }

    /// Takes the positions still to post-process, leaving the lists empty (vanilla clears each
    /// section list once it is processed). The unsaved flag is untouched, as in vanilla's
    /// `postProcessGeneration`, which clears the lists without marking the chunk unsaved:
    /// only the block writes the processing makes do. A loaded chunk whose processing changes
    /// nothing is therefore not rewritten, and its stored copy keeps the marks until it is
    /// saved for another reason (they are processed again on a later load, which is harmless).
    pub fn take_post_processing(&mut self) -> PostProcessing {
        if self.post_processing.is_empty() {
            return PostProcessing::new(self.sections.len());
        }
        std::mem::replace(
            Arc::make_mut(&mut self.post_processing),
            PostProcessing::new(self.sections.len()),
        )
    }

    /// Marks a local block position for post-processing. Positions outside this chunk's build
    /// height are ignored, as by vanilla's `ProtoChunk.markPosForPostProcessing`.
    pub fn mark_post_processing(&mut self, x: usize, y: i32, z: usize) {
        if x >= 16 || z >= 16 {
            return;
        }
        let Some((section, _)) = self.section_at(y) else {
            return;
        };
        Arc::make_mut(&mut self.post_processing).mark(section, x, y, z);
        self.unsaved = true;
    }

    /// The scheduled block and fluid ticks.
    pub fn scheduled_ticks(&self) -> &ScheduledTicks {
        &self.ticks
    }

    /// Mutable scheduled ticks (unshared on first write). The chunk's own unsaved flag is
    /// untouched: the tick lists keep their own save state (Paper's rule), which
    /// [`Chunk::is_unsaved_at`] adds. Scheduling or polling a tick makes the chunk need a save;
    /// unpacking does not by itself (it counts as a save at the unpack's game time), but once
    /// the game time moves on, queued ticks do; pending ticks never do.
    pub fn scheduled_ticks_mut(&mut self) -> &mut ScheduledTicks {
        Arc::make_mut(&mut self.ticks)
    }

    /// The same chunk with the given scheduled ticks, unsaved flag untouched: the chunk codec
    /// attaches the stored ticks after [`Chunk::from_parts`].
    #[must_use]
    pub fn with_scheduled_ticks(mut self, ticks: ScheduledTicks) -> Self {
        self.ticks = Arc::new(ticks);
        self
    }

    /// `InhabitedTime`, in ticks.
    pub fn inhabited_time(&self) -> i64 {
        self.inhabited_time
    }

    /// Advances `InhabitedTime` by one tick without wrapping.
    pub fn increment_inhabited_time(&mut self) {
        self.inhabited_time = self.inhabited_time.saturating_add(1);
        self.unsaved = true;
    }

    /// NBT kept verbatim for the next save.
    pub fn carried(&self) -> &CarriedData {
        &self.carried
    }

    /// The carried root and section keys, mutable: a pending upgrade that ran drops the keys
    /// it finished.
    pub fn carried_mut(&mut self) -> &mut CarriedData {
        &mut self.carried
    }

    /// The chunk's `structures` compound (starts and `References`), if it has one. It lives
    /// in the carried root, so a loaded chunk keeps what was stored.
    pub fn structures(&self) -> Option<&plank_nbt::Compound> {
        self.carried.root().compound("structures")
    }

    /// Replaces the chunk's `structures` compound (what structure generation produced). The
    /// chunk becomes unsaved.
    pub fn set_structures(&mut self, structures: plank_nbt::Compound) {
        self.carried.root_mut().insert("structures", structures);
        self.unsaved = true;
    }

    /// The entities generated with the chunk that are still waiting for the server's entity
    /// slot, as the entity NBT vanilla saves (`ProtoChunk.getEntities`), in spawn order.
    pub fn generated_entities(&self) -> &[plank_nbt::Compound] {
        &self.generated_entities
    }

    /// Replaces the entities generated with the chunk (what the generator spawned into it).
    pub fn set_generated_entities(&mut self, entities: Vec<plank_nbt::Compound>) {
        self.generated_entities = Arc::new(entities);
    }

    /// Whether the chunk still owes its generation creature pass (vanilla's `SPAWN` status):
    /// set when it is generated or loaded from a chunk stored before `SPAWN`, cleared when the
    /// server runs the pass. Storage writes such a chunk at the `light` status, as vanilla and
    /// Paper do, so whichever server loads it next runs the pass (R25's exception).
    pub fn creature_pass_pending(&self) -> bool {
        self.creature_pass_pending
    }

    /// Sets [`Chunk::creature_pass_pending`]; a change is a change of the stored status.
    pub fn set_creature_pass_pending(&mut self, pending: bool) {
        if self.creature_pass_pending != pending {
            self.creature_pass_pending = pending;
            self.unsaved = true;
        }
    }

    /// Takes the entities generated with the chunk, leaving none: the server moves them into
    /// the chunk's entity slot when the chunk becomes ready. The terrain's unsaved flag is
    /// untouched (the entities are saved with the entity chunk).
    pub fn take_generated_entities(&mut self) -> Vec<plank_nbt::Compound> {
        std::mem::take(Arc::make_mut(&mut self.generated_entities))
    }
}

/// Deferred block writes for one chunk, applied section by section.
///
/// [`Chunk::set_block_unmapped`] does the whole palette and bit-storage write per block.
/// A bulk pass into a fresh chunk (the terrain fill makes tens of thousands of writes) can
/// record them in order and then write each section in one pass instead: same blocks, same
/// counts, same random-tick lists, same chunk flags (see [`Section::set_blocks`]).
#[derive(Debug, Clone)]
pub struct BlockWriteBatch {
    min_y: i32,
    height: usize,
    /// Per section, the recorded runs in write order.
    sections: Vec<Vec<BlockRun>>,
}

/// One recorded run of writes: `len` blocks at container indices `index`, `index - 256`, ...
/// (one column, top down), all of `state`.
#[derive(Debug, Clone, Copy)]
struct BlockRun {
    index: u16,
    len: u8,
    state: u16,
}

impl BlockWriteBatch {
    /// An empty batch for `chunk`.
    pub fn new(chunk: &Chunk) -> Self {
        Self {
            min_y: chunk.min_y(),
            height: chunk.height(),
            sections: vec![Vec::new(); chunk.sections().len()],
        }
    }

    /// Records the write [`Chunk::set_block_unmapped`] would make at local `x`/`z` and
    /// absolute `y`; ignored outside the chunk like that write. Returns whether it was
    /// recorded.
    pub fn record(&mut self, x: usize, y: i32, z: usize, state: u16) -> bool {
        if x >= 16 || z >= 16 {
            return false;
        }
        let Some(offset) = y
            .checked_sub(self.min_y)
            .and_then(|o| usize::try_from(o).ok())
            .filter(|&o| o < self.height)
        else {
            return false;
        };
        self.record_at(x, offset, z, state)
    }

    /// [`BlockWriteBatch::record`] for a position already known to be inside the chunk:
    /// `offset` is the block offset above `min_y` (0..height). The terrain fill walks the
    /// chunk volume, so it knows every position is in range and skips the checks.
    pub fn record_at(&mut self, x: usize, offset: usize, z: usize, state: u16) -> bool {
        debug_assert!(x < 16 && z < 16 && offset < self.height);
        let index = ContainerKind::BlockStates.index(x, offset & 15, z);
        let index = u16::try_from(index).unwrap_or_default();
        let runs = &mut self.sections[offset >> 4];
        if let Some(last) = runs.last_mut() {
            // The previous write of this run is the block above in the same column: a run
            // continues while it stays inside the section (its index is at least a word).
            if last.state == state
                && last.len < 16
                && last.index >= 256
                && last.index - 256 == index
            {
                last.len += 1;
                return true;
            }
        }
        runs.push(BlockRun {
            index,
            len: 1,
            state,
        });
        true
    }

    /// Whether no write was recorded.
    pub fn is_empty(&self) -> bool {
        self.sections.iter().all(Vec::is_empty)
    }

    /// Applies the recorded writes to `chunk`: blocks, counts, random-tick lists and the
    /// chunk's stale, unsaved and light-origin flags end up exactly as with
    /// [`Chunk::set_block_unmapped`] for every recorded write, in the same order.
    pub fn apply(self, chunk: &mut Chunk) {
        for (index, runs) in self.sections.into_iter().enumerate() {
            if runs.is_empty() {
                continue;
            }
            let writes = runs.into_iter().flat_map(|run| {
                (0..u16::from(run.len)).map(move |step| (run.index - 256 * step, run.state))
            });
            let changed = Arc::make_mut(&mut chunk.sections[index]).set_blocks(writes);
            if changed {
                chunk.heightmaps_stale = true;
                chunk.touched();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_entity::{BlockEntity, LocalPos};
    use crate::block_flags::block_flags;
    use plank_data::blocks;
    use plank_data::dimension::dimension_type;
    use plank_nbt::{Compound, Tag};
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    fn overworld() -> &'static DimensionType {
        plank_mojang::testing::install_registries().expect("official server jar");
        dimension_type("minecraft:overworld").unwrap()
    }

    fn state(name: &str) -> u16 {
        blocks::default_state(name).unwrap()
    }

    fn state_with(name: &str, properties: &[(&str, &str)]) -> u16 {
        blocks::block(name).unwrap().state_with(properties).unwrap()
    }

    #[test]
    fn generated_entities_are_taken_once_and_leave_the_saved_flag_alone() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let dimension = dimension_type("minecraft:overworld").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), dimension, 0);
        chunk.mark_saved();
        let villager = Compound::new().with("id", "minecraft:villager");
        chunk.set_generated_entities(vec![villager.clone()]);
        let copy = chunk.clone();
        assert_eq!(chunk.take_generated_entities(), vec![villager.clone()]);
        assert!(chunk.generated_entities().is_empty());
        assert!(!chunk.is_unsaved());
        // A clone taken before keeps its own list.
        assert_eq!(copy.generated_entities(), [villager]);
    }

    #[test]
    fn m11b_seam_inhabited_time_increment_saturates() {
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 0);
        assert_eq!(chunk.inhabited_time(), 0);
        chunk.increment_inhabited_time();
        assert_eq!(chunk.inhabited_time(), 1);
        chunk.inhabited_time = i64::MAX;
        chunk.increment_inhabited_time();
        assert_eq!(chunk.inhabited_time(), i64::MAX);
    }

    /// Classic flat terrain (bedrock, 2 dirt, grass block) built block by block, then primed
    /// and lit like the flat generator does.
    fn classic_flat() -> Chunk {
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 41);
        let layers = [
            state("minecraft:bedrock"),
            state("minecraft:dirt"),
            state("minecraft:dirt"),
            state("minecraft:grass_block"),
        ];
        for (y, layer) in (-64..).zip(layers) {
            for z in 0..16 {
                for x in 0..16 {
                    chunk.set_block(x, y, z, layer);
                }
            }
        }
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        chunk.fill_simple_light(true);
        chunk
    }

    fn column(chunk: &Chunk, kind: HeightmapKind, x: usize, z: usize) -> u32 {
        chunk.heightmaps().get(kind).unwrap().get(x + z * 16)
    }

    fn final_columns(chunk: &Chunk, x: usize, z: usize) -> [u32; 4] {
        HeightmapKind::FINAL.map(|kind| column(chunk, kind, x, z))
    }

    #[test]
    fn set_block_updates_counts() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stone = state("minecraft:stone");
        let mut section = Section::filled(0, 0);
        assert!(section.is_empty());
        section.set_block(1, 2, 3, stone);
        assert_eq!(section.non_air_count(), 1);
        assert_eq!(section.block(1, 2, 3), stone);
        section.set_block(1, 2, 3, 0);
        assert_eq!(section.non_air_count(), 0);
    }

    /// The `(x, y, z)` of a block container index.
    fn coords(index: u16) -> (usize, usize, usize) {
        let index = usize::from(index);
        (index & 15, index >> 8, (index >> 4) & 15)
    }

    /// Applies `writes` per block and batched, and asserts every observable result matches:
    /// the block container (palette order, bits and packed words), the counts and the
    /// random-tick list order.
    fn check_batched_writes(start: &Section, writes: &[(u16, u16)]) {
        let mut per_block = start.clone();
        let mut any_changed = false;
        for &(index, state) in writes {
            let (x, y, z) = coords(index);
            any_changed |= per_block.set_block(x, y, z, state) != state;
        }
        let mut batched = start.clone();
        let changed = batched.set_blocks(writes.iter().copied());
        assert_eq!(batched.blocks(), per_block.blocks(), "block container");
        assert_eq!(batched.biomes(), per_block.biomes());
        assert_eq!(batched.non_air_count(), per_block.non_air_count());
        assert_eq!(batched.fluid_count(), per_block.fluid_count());
        assert_eq!(
            batched.random_ticks(),
            per_block.random_ticks(),
            "random-tick order"
        );
        assert_eq!(changed, any_changed);
    }

    proptest! {
        /// The column read the surface and heightmap passes use answers exactly the flags of
        /// the block-by-block read, over containers that grew through every palette type.
        #[test]
        fn column_flags_equal_block_flags(
            start in 0usize..TICK_STATES.len(),
            writes in proptest::collection::vec((0u16..4096, 0u16..80), 0..600),
            x in 0usize..16,
            z in 0usize..16,
        ) {
            plank_mojang::testing::install_registries().expect("official server jar");
            let mut states: Vec<u16> =
                TICK_STATES.iter().map(|(n, p, _)| state_with(n, p)).collect();
            states.extend(blocks::BLOCKS.iter().step_by(23).take(60).map(|b| b.first_state));
            let mut section = Section::filled(states[start], 0);
            for (index, s) in writes {
                let (bx, by, bz) = coords(index);
                section.set_block(bx, by, bz, states[usize::from(s) % states.len()]);
            }
            let mut flags = [0u8; 16];
            section.column_flags(x, z, &mut flags);
            for (y, &flag) in flags.iter().enumerate() {
                prop_assert_eq!(
                    flag,
                    block_flags(section.block(x, y, z)),
                    "{} {} {}", x, y, z
                );
            }
        }

        /// Random write sequences against the per-block path, over containers that grow
        /// through linear, hash-map and global palettes.
        #[test]
        fn batched_set_blocks_equals_per_block(
            start in 0usize..TICK_STATES.len(),
            writes in proptest::collection::vec((0u16..4096, 0u16..80), 1..800),
        ) {
            plank_mojang::testing::install_registries().expect("official server jar");
            let mut states: Vec<u16> =
                TICK_STATES.iter().map(|(n, p, _)| state_with(n, p)).collect();
            states.extend(blocks::BLOCKS.iter().step_by(23).take(60).map(|b| b.first_state));
            let start = Section::filled(states[start], 0);
            let writes: Vec<(u16, u16)> = writes
                .into_iter()
                .map(|(index, s)| (index, states[usize::from(s) % states.len()]))
                .collect();
            check_batched_writes(&start, &writes);
        }
    }

    #[test]
    fn batched_writes_match_structured_fills() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stone = state("minecraft:stone");
        let water = state("minecraft:water");
        let lava = state("minecraft:lava");
        let dirt = state("minecraft:dirt");
        // A whole section of one state written from an empty (all-air) section, then a mixed
        // column pattern over it: the first write of each section grows the palette.
        let full_stone: Vec<(u16, u16)> = (0u16..4096).map(|i| (i, stone)).collect();
        check_batched_writes(&Section::filled(0, 0), &full_stone);
        check_batched_writes(&Section::filled(dirt, 7), &full_stone);
        let mut mixed = full_stone.clone();
        mixed.extend((0u16..4096).step_by(3).map(|i| (i, water)));
        mixed.extend((0u16..200).map(|i| (i, lava)));
        mixed.extend((0u16..4096).rev().take(500).map(|i| (i, dirt)));
        check_batched_writes(&Section::filled(0, 0), &mixed);
        // Terrain-like columns: top-down runs of stone, a water band and air gaps.
        let mut columns = Vec::new();
        for z in 0..16u16 {
            for x in 0..16u16 {
                for y in (0..16u16).rev() {
                    let index = (y << 8) | (z << 4) | x;
                    let state = if y > 9 {
                        0
                    } else if y > 6 {
                        water
                    } else {
                        stone
                    };
                    columns.push((index, state));
                }
            }
        }
        check_batched_writes(&Section::filled(0, 0), &columns);
    }

    #[test]
    fn batched_writes_keep_loaded_palette_order_duplicates_and_padding() {
        plank_mojang::testing::install_registries().expect("official server jar");
        // A loaded 5-bit palette (17 entries, 12 per word, 4 padding bits per word) with a
        // duplicate entry and an unused one.
        let mut palette: Vec<u32> = (0..17).map(|i| 100 + i).collect();
        palette[3] = palette[2];
        let mut storage = BitStorage::new(5, 4096);
        for i in 0..4096 {
            let index = match i % 17 {
                3 => 2,
                5 => 4, // entry 5 is never used
                other => u32::try_from(other).unwrap(),
            };
            storage.set(i, index);
        }
        let padding = !((1u64 << 60) - 1);
        let words: Vec<u64> = storage
            .into_words()
            .into_iter()
            .map(|w| w | padding)
            .collect();
        let blocks =
            PalettedContainer::from_disk(ContainerKind::BlockStates, palette, Some(words.clone()))
                .unwrap();
        let start =
            Section::from_containers(blocks, PalettedContainer::filled(ContainerKind::Biomes, 1));
        // Writing the duplicate entry's value keeps its raw id; a new value is appended (the
        // palette has room) and overwritten slots take the first entry of their value.
        let writes: Vec<(u16, u16)> = vec![(3, 102), (5, 100), (6, 500), (7, 102), (8, 500)];
        check_batched_writes(&start, &writes);
        let mut batched = start.clone();
        batched.set_blocks(writes.iter().copied());
        for (word, &old) in batched.blocks().storage().words().iter().zip(&words) {
            assert_eq!(*word & padding, old & padding, "padding kept");
        }
        // A full palette grows: the fresh storage has no padding, like the per-block path.
        let grow: Vec<(u16, u16)> = (0u16..40).map(|i| (i, 1000 + i)).collect();
        check_batched_writes(&start, &grow);
    }

    #[test]
    fn write_batch_matches_set_block_unmapped() {
        let dimension = overworld();
        let stone = state("minecraft:stone");
        let water = state("minecraft:water");
        let lava = state("minecraft:lava");
        let mut direct = Chunk::empty(ChunkPos::new(3, -2), dimension, 0);
        let mut batched = direct.clone();
        let mut batch = BlockWriteBatch::new(&batched);
        // Every section, plus positions outside the chunk that both paths ignore.
        let mut expected = 0usize;
        for y in (dimension.min_y - 20..dimension.min_y + dimension.height + 20).step_by(3) {
            for x in 0..18 {
                for z in 0..18 {
                    let state = match (x + z + usize::try_from(y.rem_euclid(5)).unwrap()) % 5 {
                        0 => 0,
                        1 | 4 => stone,
                        2 => water,
                        _ => lava,
                    };
                    direct.set_block_unmapped(x, y, z, state);
                    if batch.record(x, y, z, state) {
                        expected += 1;
                    }
                }
            }
        }
        assert!(expected > 0);
        assert!(!batch.is_empty());
        batch.apply(&mut batched);
        assert_eq!(batched.sections(), direct.sections());
        assert_eq!(batched.heightmaps_stale(), direct.heightmaps_stale());
        assert_eq!(batched.light().origin(), direct.light().origin());
        assert_eq!(batched.is_unsaved(), direct.is_unsaved());
        for (a, b) in batched.sections().iter().zip(direct.sections()) {
            assert_eq!(a.random_ticks(), b.random_ticks());
            assert_eq!(a.non_air_count(), b.non_air_count());
            assert_eq!(a.fluid_count(), b.fluid_count());
        }
    }

    #[test]
    fn record_at_matches_record_inside_the_chunk() {
        let dimension = overworld();
        let mut by_record_chunk = Chunk::empty(ChunkPos::new(-1, 2), dimension, 0);
        let mut by_offset_chunk = by_record_chunk.clone();
        let mut by_record = BlockWriteBatch::new(&by_record_chunk);
        let mut by_offset = BlockWriteBatch::new(&by_offset_chunk);
        for offset in 0..by_record_chunk.height() {
            let y = by_record_chunk.min_y() + i32::try_from(offset).unwrap();
            for x in [0usize, 3, 15] {
                for z in [0usize, 7, 15] {
                    let state = u16::try_from((offset * 7 + x + z) % 30).unwrap();
                    assert_eq!(
                        by_record.record(x, y, z, state),
                        by_offset.record_at(x, offset, z, state),
                        "offset {offset} x {x} z {z}"
                    );
                }
            }
        }
        by_record.apply(&mut by_record_chunk);
        by_offset.apply(&mut by_offset_chunk);
        assert_eq!(by_record_chunk.sections(), by_offset_chunk.sections());
    }

    #[test]
    fn waterlogged_blocks_count_as_fluids() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let water = state("minecraft:water");
        let mut section = Section::filled(0, 0);
        section.set_block(0, 0, 0, water);
        assert_eq!(section.fluid_count(), 1);
        let slab = state_with("minecraft:oak_slab", &[("waterlogged", "true")]);
        section.set_block(1, 0, 0, slab);
        assert_eq!((section.non_air_count(), section.fluid_count()), (2, 2));
        section.set_block(1, 0, 0, state("minecraft:cave_air"));
        assert_eq!((section.non_air_count(), section.fluid_count()), (1, 1));
    }

    #[test]
    fn from_containers_recounts() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stone = state("minecraft:stone");
        let water = state("minecraft:water");
        let cave_air = state("minecraft:cave_air");
        let mut blocks = PalettedContainer::filled(ContainerKind::BlockStates, 0);
        for i in 0..100 {
            blocks.set(i, u32::from(stone));
        }
        for i in 100..130 {
            blocks.set(i, u32::from(water));
        }
        for i in 130..4096 {
            blocks.set(i, u32::from(cave_air));
        }
        let section = Section::from_containers(
            blocks.clone(),
            PalettedContainer::filled(ContainerKind::Biomes, 41),
        );
        assert_eq!(section.non_air_count(), 130);
        assert_eq!(section.fluid_count(), 30);
        assert_eq!(section.blocks(), &blocks);
        assert_eq!(
            Section::filled(cave_air, 0).non_air_count(),
            0,
            "cave_air is air"
        );
    }

    /// `(name, properties, randomly ticks)`.
    type TickState = (&'static str, &'static [(&'static str, &'static str)], bool);

    /// States for the random-tick list tests.
    const TICK_STATES: [TickState; 10] = [
        ("minecraft:air", &[], false),
        ("minecraft:stone", &[], false),
        ("minecraft:water", &[], false),
        ("minecraft:lava", &[], true),
        ("minecraft:lava", &[("level", "4")], true),
        ("minecraft:wheat", &[("age", "0")], true),
        ("minecraft:wheat", &[("age", "7")], false),
        ("minecraft:grass_block", &[], true),
        ("minecraft:oak_leaves", &[("persistent", "true")], false),
        ("minecraft:redstone_ore", &[("lit", "true")], true),
    ];

    /// The container indices whose state randomly ticks, by scanning every block.
    fn scan_random_ticks(section: &Section) -> Vec<u16> {
        let table = flags_table();
        (0u16..4096)
            .filter(|&i| flags_of(table, section.blocks().get(usize::from(i))) & RANDOM_TICKS != 0)
            .collect()
    }

    fn sorted(list: &[u16]) -> Vec<u16> {
        let mut list = list.to_vec();
        list.sort_unstable();
        list
    }

    #[test]
    fn tick_states_flags_match_the_table() {
        plank_mojang::testing::install_registries().expect("official server jar");
        for (name, properties, ticks) in TICK_STATES {
            let flags = block_flags(state_with(name, properties));
            assert_eq!(flags & RANDOM_TICKS != 0, ticks, "{name} {properties:?}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn random_tick_list_equals_scan_after_writes(
            start in 0usize..TICK_STATES.len(),
            edits in proptest::collection::vec(
                (0usize..4, 0usize..16, 0usize..4, 0usize..TICK_STATES.len()),
                1..300,
            ),
        ) {
            plank_mojang::testing::install_registries().expect("official server jar");
            let states: Vec<u16> = TICK_STATES.iter().map(|(n, p, _)| state_with(n, p)).collect();
            let mut section = Section::filled(states[start], 0);
            for (x, y, z, s) in edits {
                section.set_block(x, y, z, states[s]);
                // Every write keeps the list a permutation of the scan.
                prop_assert_eq!(sorted(section.random_ticks()), scan_random_ticks(&section));
            }
            let list = section.random_ticks();
            for i in 0..list.len() {
                let (x, y, z) = section.random_tick(i).unwrap();
                let flags = block_flags(section.block(x, y, z));
                prop_assert!(flags & RANDOM_TICKS != 0);
            }
            prop_assert!(section.random_tick(list.len()).is_none());
            prop_assert_eq!(section.is_randomly_ticking(), !list.is_empty());
            // A section rebuilt from its containers lists the same positions in index order.
            let rebuilt = Section::from_containers(section.blocks().clone(), section.biomes().clone());
            let scanned = scan_random_ticks(&section);
            prop_assert_eq!(rebuilt.random_ticks(), scanned.as_slice());
            prop_assert_eq!(&rebuilt, &section);
        }
    }

    #[test]
    fn random_tick_list_rebuilt_from_containers() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let lava = state("minecraft:lava");
        let stone = state("minecraft:stone");
        let wheat = state_with("minecraft:wheat", &[("age", "0")]);
        let ripe = state_with("minecraft:wheat", &[("age", "7")]);

        // Single palette: everything or nothing.
        let molten = Section::filled(lava, 0);
        assert_eq!(molten.random_ticks().len(), 4096);
        assert_eq!(molten.random_ticks(), scan_random_ticks(&molten).as_slice());
        assert_eq!(molten.random_tick(4095), Some((15, 15, 15)));
        assert!(!Section::filled(stone, 0).is_randomly_ticking());

        // Indirect palette from disk (stone, wheat, ripe wheat, lava): only used entries count.
        let mut data = vec![0u64; 256];
        // Four bits per entry, 16 per long: index 1 is wheat, 18 ripe wheat, 4095 lava.
        data[0] = 1 << 4;
        data[1] = 2 << 8;
        data[255] = 3 << 60;
        let blocks = PalettedContainer::from_disk(
            ContainerKind::BlockStates,
            vec![
                u32::from(stone),
                u32::from(wheat),
                u32::from(ripe),
                u32::from(lava),
            ],
            Some(data),
        )
        .unwrap();
        let section =
            Section::from_containers(blocks, PalettedContainer::filled(ContainerKind::Biomes, 0));
        assert_eq!(section.random_ticks(), [1, 4095]);
        assert_eq!(section.random_tick(0), Some((1, 0, 0)));
        assert_eq!(section.random_tick(1), Some((15, 15, 15)));

        // A ticking palette entry nothing uses any more lists nothing.
        let mut blocks = PalettedContainer::filled(ContainerKind::BlockStates, u32::from(stone));
        blocks.set(7, u32::from(wheat));
        blocks.set(7, u32::from(stone));
        assert!(matches!(blocks.palette(), Palette::Indirect(ids) if ids.len() == 2));
        let section =
            Section::from_containers(blocks, PalettedContainer::filled(ContainerKind::Biomes, 0));
        assert!(!section.is_randomly_ticking());

        // Global palette: more distinct states than a hash-map palette holds.
        let mut blocks = PalettedContainer::filled(ContainerKind::BlockStates, 0);
        for index in 0..600u16 {
            blocks.set(usize::from(index) * 6, u32::from(index) * 7 + 1);
        }
        blocks.set(4000, u32::from(lava));
        blocks.set(9, u32::from(wheat));
        assert!(matches!(blocks.palette(), Palette::Global));
        let section =
            Section::from_containers(blocks, PalettedContainer::filled(ContainerKind::Biomes, 0));
        let scanned = scan_random_ticks(&section);
        assert!(scanned.contains(&9) && scanned.contains(&4000));
        assert_eq!(section.random_ticks(), scanned.as_slice());

        // Chunk writes keep the lists of the written sections.
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 0);
        chunk.set_block(1, -63, 2, wheat);
        chunk.set_block_state(3, 100, 4, lava);
        assert_eq!(
            chunk.sections()[0].random_ticks(),
            [(1 << 8) | (2 << 4) | 1]
        );
        assert_eq!(
            chunk.sections()[10].random_ticks(),
            [(4 << 8) | (4 << 4) | 3]
        );
        chunk.section_mut(0).unwrap().set_block(1, 1, 2, stone);
        assert!(!chunk.sections()[0].is_randomly_ticking());
    }

    #[test]
    fn section_equality_ignores_list() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let wheat = state_with("minecraft:wheat", &[("age", "0")]);
        let grass = state("minecraft:grass_block");
        let stone = state("minecraft:stone");
        let index = |x: u16, y: u16, z: u16| (y << 8) | (z << 4) | x;

        // Every state used below is already in the palette, so the containers of `a` and `b`
        // stay identical whatever the write order; only the list order differs.
        let mut a = Section::filled(0, 0);
        a.set_block(1, 0, 0, wheat);
        a.set_block(2, 0, 0, wheat);
        a.set_block(3, 0, 0, grass);
        a.set_block(4, 0, 0, stone);
        let mut b = a.clone();
        b.set_block(1, 0, 0, stone);
        b.set_block(1, 0, 0, wheat);
        assert_eq!(a.blocks(), b.blocks());
        assert_eq!(
            a.random_ticks(),
            [index(1, 0, 0), index(2, 0, 0), index(3, 0, 0)]
        );
        assert_eq!(
            b.random_ticks(),
            [index(3, 0, 0), index(2, 0, 0), index(1, 0, 0)]
        );
        assert_eq!(a, b);

        // A removal moves the last entry into the gap; a write between two ticking states
        // keeps the position where it is.
        a.set_block(1, 0, 0, stone);
        assert_eq!(a.random_ticks(), [index(3, 0, 0), index(2, 0, 0)]);
        a.set_block(3, 0, 0, wheat);
        assert_eq!(a.random_ticks(), [index(3, 0, 0), index(2, 0, 0)]);
        let rebuilt = Section::from_containers(a.blocks().clone(), a.biomes().clone());
        assert_eq!(rebuilt.random_ticks(), [index(2, 0, 0), index(3, 0, 0)]);
        assert_eq!(a, rebuilt);

        // Content still matters.
        let mut c = rebuilt.clone();
        c.set_block(5, 5, 5, stone);
        assert_ne!(c, rebuilt);
    }

    #[test]
    fn chunk_uses_absolute_y() {
        let dirt = state("minecraft:dirt");
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 0);
        assert_eq!(chunk.sections().len(), 24);
        chunk.set_block(0, -64, 0, dirt);
        chunk.set_block(0, 319, 0, dirt);
        chunk.set_block(0, 320, 0, dirt); // outside: ignored
        chunk.set_block(16, 0, 0, dirt); // outside: ignored
        chunk.set_block(0, 0, 16, dirt); // outside: ignored
        assert_eq!(chunk.block(0, -64, 0), dirt);
        assert_eq!(chunk.block(16, -64, 0), 0);
        assert_eq!(chunk.sections()[0].non_air_count(), 1);
        assert_eq!(chunk.sections()[23].non_air_count(), 1);
        assert_eq!(
            chunk
                .sections()
                .iter()
                .map(|s| s.non_air_count())
                .sum::<u16>(),
            2
        );
    }

    #[test]
    fn empty_chunks_share_sections_and_have_zero_heightmaps() {
        let chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 41);
        assert!(
            chunk
                .sections()
                .windows(2)
                .all(|w| Arc::ptr_eq(&w[0], &w[1]))
        );
        let kinds: Vec<HeightmapKind> = chunk.heightmaps().iter().map(|(k, _)| k).collect();
        assert_eq!(kinds, HeightmapKind::FINAL);
        for kind in HeightmapKind::FINAL {
            assert_eq!(
                chunk.heightmaps().get(kind),
                Some(&chunk.primed_heightmap(kind))
            );
        }
        assert_eq!(chunk.light().len(), 26);
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);
        assert!(chunk.block_entities().is_empty());
        assert!(chunk.carried().is_empty());
        assert_eq!(chunk.inhabited_time(), 0);
        assert!(!chunk.heightmaps_stale());
    }

    #[test]
    fn heightmap_counts_from_world_bottom() {
        let dirt = state("minecraft:dirt");
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 0);
        for y in -64..=-61 {
            chunk.set_block(0, y, 0, dirt);
        }
        let hm = chunk.heightmaps().get(HeightmapKind::WorldSurface).unwrap();
        assert_eq!(hm.bits(), 9);
        assert_eq!(hm.words().len(), 37);
        assert_eq!(hm.get(0), 4); // first free block at y = -60 → -60 - (-64)
        assert_eq!(hm.get(1), 0);
    }

    #[test]
    fn priming_flat_terrain_gives_four_everywhere() {
        let chunk = classic_flat();
        for kind in HeightmapKind::FINAL {
            let map = chunk.heightmaps().get(kind).unwrap();
            assert!((0..256).all(|i| map.get(i) == 4), "{kind:?}");
            // Paper's flat chunk (0,0) (r5 §2): 7 entries of 4 per long, 4 in the last one.
            assert_eq!(map.words()[0], 0x0100_8040_2010_0804);
            assert_eq!(map.words()[36], 0x0000_0000_2010_0804);
        }
        // The incremental updates during generation already matched the priming.
        let mut unprimed = Chunk::empty(ChunkPos::new(0, 0), overworld(), 41);
        for y in -64..-60 {
            for z in 0..16 {
                for x in 0..16 {
                    unprimed.set_block(x, y, z, chunk.block(x, y, z));
                }
            }
        }
        assert_eq!(unprimed.heightmaps(), chunk.heightmaps());
    }

    #[test]
    fn priming_leaves_water_and_plants() {
        let stone = state("minecraft:stone");
        let leaves = state_with("minecraft:oak_leaves", &[("waterlogged", "false")]);
        let water = state("minecraft:water");
        let grass = state("minecraft:short_grass");
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 41);
        chunk.mark_saved();
        // Column (1, 1): stone at offset 0, leaves at offset 5.
        // Column (2, 2): stone at 0, water at 1..=3.
        // Column (3, 3): stone at 0, short grass at 1.
        // Column (4, 4): leaves at 20 (second section) over stone at 10.
        let edits = [
            ((1, 1), 0, stone),
            ((1, 1), 5, leaves),
            ((2, 2), 0, stone),
            ((2, 2), 1, water),
            ((2, 2), 2, water),
            ((2, 2), 3, water),
            ((3, 3), 0, stone),
            ((3, 3), 1, grass),
            ((4, 4), 10, stone),
            ((4, 4), 20, leaves),
        ];
        for ((x, z), offset, s) in edits {
            chunk
                .section_mut(offset / 16)
                .unwrap()
                .set_block(x, offset % 16, z, s);
        }
        assert!(chunk.heightmaps_stale());
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        assert!(!chunk.heightmaps_stale());
        // [WORLD_SURFACE, OCEAN_FLOOR, MOTION_BLOCKING, MOTION_BLOCKING_NO_LEAVES]
        assert_eq!(final_columns(&chunk, 1, 1), [6, 6, 6, 1]);
        assert_eq!(final_columns(&chunk, 2, 2), [4, 1, 4, 4]);
        assert_eq!(final_columns(&chunk, 3, 3), [2, 1, 1, 1]);
        assert_eq!(final_columns(&chunk, 4, 4), [21, 21, 21, 11]);
        assert_eq!(final_columns(&chunk, 0, 0), [0, 0, 0, 0]);
    }

    #[test]
    fn priming_tests_cave_air_but_never_counts_it() {
        let stone = state("minecraft:stone");
        let cave_air = state("minecraft:cave_air");
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 41);
        // A gap of cave air between two stone blocks in column (0, 0), and a whole section of
        // cave air above (only air for `hasOnlyAir`, so priming starts below it).
        let section = chunk.section_mut(0).unwrap();
        section.set_block(0, 0, 0, stone);
        for y in 1..9 {
            section.set_block(0, y, 0, cave_air);
        }
        section.set_block(0, 9, 0, stone);
        for y in 10..16 {
            section.set_block(0, y, 0, cave_air);
        }
        *chunk.section_mut(1).unwrap() = Section::filled(cave_air, 41);
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        assert_eq!(final_columns(&chunk, 0, 0), [10; 4]);
        assert_eq!(final_columns(&chunk, 1, 0), [0; 4]);
        // Removing the upper stone falls back through the cave air to the lower one.
        chunk.set_block(0, -64 + 9, 0, cave_air);
        assert_eq!(final_columns(&chunk, 0, 0), [1; 4]);
        for kind in HeightmapKind::FINAL {
            assert_eq!(
                chunk.heightmaps().get(kind),
                Some(&chunk.primed_heightmap(kind))
            );
        }
    }

    #[test]
    fn priming_starts_at_the_highest_non_empty_section() {
        let stone = state("minecraft:stone");
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 41);
        chunk.set_block(7, 300, 9, stone); // offset 364, section 22
        chunk.prime_heightmaps(&[HeightmapKind::WorldSurface]);
        assert_eq!(column(&chunk, HeightmapKind::WorldSurface, 7, 9), 365);
        assert_eq!(column(&chunk, HeightmapKind::WorldSurface, 8, 9), 0);
        // The top block of the world: offset 383, value 384 still fits in 9 bits.
        chunk.set_block(0, 319, 0, stone);
        assert_eq!(column(&chunk, HeightmapKind::MotionBlocking, 0, 0), 384);
        assert_eq!(
            chunk.primed_heightmap(HeightmapKind::MotionBlocking).get(0),
            384
        );
    }

    #[test]
    fn section_mut_marks_heightmaps_stale() {
        let mut chunk = classic_flat();
        chunk.mark_saved();
        assert!(!chunk.heightmaps_stale());
        chunk
            .section_mut(2)
            .unwrap()
            .set_block(0, 0, 0, state("minecraft:stone"));
        assert!(chunk.heightmaps_stale());
        assert!(chunk.is_unsaved());
        // The stored values are now wrong; priming on demand sees the new block.
        assert_eq!(column(&chunk, HeightmapKind::WorldSurface, 0, 0), 4);
        assert_eq!(
            chunk.primed_heightmap(HeightmapKind::WorldSurface).get(0),
            33
        );
        // Priming only some stored kinds keeps the flag.
        chunk.prime_heightmaps(&[HeightmapKind::WorldSurface]);
        assert!(chunk.heightmaps_stale());
        assert_eq!(column(&chunk, HeightmapKind::WorldSurface, 0, 0), 33);
        chunk.mark_saved();
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        assert!(!chunk.heightmaps_stale());
        assert!(
            !chunk.is_unsaved(),
            "priming does not make the chunk unsaved"
        );
        assert_eq!(final_columns(&chunk, 0, 0), [33; 4]);
        // A missing index changes nothing.
        assert!(chunk.section_mut(24).is_none());
        assert!(!chunk.heightmaps_stale());
    }

    #[test]
    fn set_block_leaves_worldgen_heightmaps_untouched() {
        let mut chunk = classic_flat();
        let raw = vec![0x0123_4567_89AB_CDEF; 37];
        chunk
            .heightmaps_mut()
            .set_raw(HeightmapKind::WorldSurfaceWg, raw.clone())
            .unwrap();
        chunk.set_block(3, 0, 3, state("minecraft:stone"));
        assert_eq!(
            chunk
                .heightmaps()
                .get(HeightmapKind::WorldSurfaceWg)
                .unwrap()
                .words(),
            raw.as_slice()
        );
        assert!(
            chunk
                .heightmaps()
                .get(HeightmapKind::OceanFloorWg)
                .is_none()
        );
        assert_eq!(column(&chunk, HeightmapKind::WorldSurface, 3, 3), 65);
    }

    const EDIT_STATES: [(&str, &[(&str, &str)]); 8] = [
        ("minecraft:air", &[]),
        ("minecraft:cave_air", &[]),
        ("minecraft:stone", &[]),
        ("minecraft:water", &[]),
        ("minecraft:oak_leaves", &[("waterlogged", "false")]),
        ("minecraft:oak_leaves", &[("waterlogged", "true")]),
        ("minecraft:short_grass", &[]),
        ("minecraft:glass", &[]),
    ];

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn set_block_keeps_final_heightmaps_equal_to_priming(
            edits in proptest::collection::vec(
                (0usize..3, prop_oneof![-66i32..-28, 300i32..322], 0usize..3, 0usize..EDIT_STATES.len()),
                1..150,
            )
        ) {
            let states: Vec<u16> = EDIT_STATES.iter().map(|(n, p)| state_with(n, p)).collect();
            let mut chunk = classic_flat();
            let worldgen = vec![u64::MAX; 37];
            chunk.heightmaps_mut().set_raw(HeightmapKind::OceanFloorWg, worldgen.clone()).unwrap();
            for (x, y, z, s) in edits {
                chunk.set_block(x, y, z, states[s]);
            }
            for kind in HeightmapKind::FINAL {
                prop_assert_eq!(chunk.heightmaps().get(kind), Some(&chunk.primed_heightmap(kind)));
            }
            prop_assert_eq!(
                chunk.heightmaps().get(HeightmapKind::OceanFloorWg).map(BitStorage::words),
                Some(worldgen.as_slice())
            );
            prop_assert!(!chunk.heightmaps_stale());
        }
    }

    #[test]
    fn taking_post_processing_empties_the_lists_and_leaves_the_saved_flag_alone() {
        let mut chunk = classic_flat();
        chunk.mark_post_processing(3, 70, 4);
        chunk.mark_post_processing(3, 71, 4);
        let mut parts = parts_of(&chunk);
        assert!(!parts.post_processing.is_empty());
        // Parts that do not fit the dimension are replaced by empty lists.
        parts.post_processing = PostProcessing::from_sections(vec![vec![1]]);
        assert!(
            Chunk::from_parts(parts)
                .unwrap()
                .post_processing()
                .is_empty()
        );

        let mut chunk = Chunk::from_parts(parts_of(&chunk)).unwrap();
        assert!(!chunk.is_unsaved());
        let taken = chunk.take_post_processing();
        assert_eq!(taken.section(8).unwrap().len(), 2);
        assert!(chunk.post_processing().is_empty());
        // Vanilla's postProcessGeneration does not mark the chunk unsaved; only its writes do.
        assert!(!chunk.is_unsaved());
        // Nothing left: taking again changes nothing.
        let mut saved = Chunk::from_parts(parts_of(&chunk)).unwrap();
        assert!(saved.take_post_processing().is_empty());
        assert!(!saved.is_unsaved());
    }

    #[test]
    fn adopt_proto_takes_inhabited_time_and_kept_keys() {
        let mut chunk = classic_flat();
        let mut root = Compound::new()
            .with("block_ticks", Tag::List(Vec::new()))
            .with("structures", Compound::new());
        root.insert("PostProcessing", Tag::List(Vec::new()));
        let mut parts = parts_of(&chunk);
        parts.carried = CarriedData::new(root, BTreeMap::new());
        chunk = Chunk::from_parts(parts).unwrap();
        assert!(!chunk.is_unsaved());

        let starts = Compound::new().with("minecraft:village_plains", Compound::new());
        let structures = Compound::new()
            .with("starts", starts)
            .with("References", Compound::new());
        let carry = ProtoCarry {
            status: "minecraft:structure_starts".to_owned(),
            inhabited_time: 1200,
            keep: Compound::new()
                .with("structures", structures.clone())
                .with("ChunkBukkitValues", Compound::new().with("plugin:key", "v")),
        };
        let before = chunk.clone();
        chunk.adopt_proto(&carry);
        assert!(chunk.is_unsaved());
        assert_eq!(chunk.inhabited_time(), 1200);
        let keys: Vec<&str> = chunk.carried().root().iter().map(|(k, _)| k).collect();
        // `structures` is replaced in place; new keys go last.
        assert_eq!(
            keys,
            [
                "block_ticks",
                "structures",
                "PostProcessing",
                "ChunkBukkitValues"
            ]
        );
        assert_eq!(
            chunk.carried().root().get("structures"),
            Some(&Tag::Compound(structures))
        );
        // Terrain, light and the snapshot taken before are untouched.
        assert_eq!(chunk.sections(), before.sections());
        assert_eq!(chunk.light(), before.light());
        assert_eq!(before.inhabited_time(), 0);
        assert!(before.carried().root().get("ChunkBukkitValues").is_none());
    }

    #[test]
    fn simple_light_on_classic_flat_matches_paper() {
        let chunk = classic_flat();
        let light = chunk.light();
        assert_eq!(light.origin(), LightOrigin::Computed);
        assert_eq!(light.len(), 26);
        // sky{1,2} emptySky{0} emptyBlock{0,1,2} (a0 E4).
        assert_eq!(light.sky()[0], LightNibble::Uninit);
        let LightNibble::Init(surface) = &light.sky()[1] else {
            panic!("expected sky light in section 1, got {:?}", light.sky()[1]);
        };
        assert_eq!(surface.get(0, 3, 0), 0);
        assert_eq!(surface.get(0, 4, 0), 15);
        assert_eq!(light.sky()[2], LightNibble::Init(LightLayer::filled(15)));
        assert!(light.sky()[3..].iter().all(|n| *n == LightNibble::Null));
        assert!(light.block()[..3].iter().all(|n| *n == LightNibble::Uninit));
        assert!(light.block()[3..].iter().all(|n| *n == LightNibble::Null));

        // Without skylight: no sky data at all.
        let mut dark = chunk.clone();
        dark.fill_simple_light(false);
        assert!(dark.light().sky().iter().all(|n| *n == LightNibble::Null));
        assert_eq!(dark.light().block(), chunk.light().block());
    }

    #[test]
    fn simple_light_scans_blocks_not_stored_heightmaps() {
        let mut chunk = classic_flat();
        let expected = chunk.light().clone();
        chunk
            .heightmaps_mut()
            .set_raw(HeightmapKind::WorldSurface, vec![0; 37])
            .unwrap();
        chunk.fill_simple_light(true);
        assert_eq!(chunk.light(), &expected);
    }

    #[test]
    fn simple_light_for_empty_and_tall_chunks() {
        let mut empty = Chunk::empty(ChunkPos::new(0, 0), overworld(), 41);
        empty.fill_simple_light(true);
        let sky = empty.light().sky();
        assert_eq!(sky[0], LightNibble::Uninit);
        assert_eq!(sky[1], LightNibble::Init(LightLayer::filled(15)));
        assert!(sky[2..].iter().all(|n| *n == LightNibble::Null));
        assert_eq!(
            &empty.light().block()[..2],
            &[LightNibble::Uninit, LightNibble::Uninit]
        );

        // A block in the top section lights every section, up to the one above the world.
        let mut tall = Chunk::empty(ChunkPos::new(0, 0), overworld(), 41);
        tall.set_block(0, 319, 0, state("minecraft:stone"));
        tall.fill_simple_light(true);
        assert!(
            tall.light()
                .block()
                .iter()
                .all(|n| *n == LightNibble::Uninit)
        );
        assert!(tall.light().sky().iter().all(|n| *n != LightNibble::Null));
        // Light section 1 (bottom of the world) is lit everywhere except under the pillar.
        let LightNibble::Init(bottom) = &tall.light().sky()[1] else {
            panic!("expected sky light");
        };
        assert_eq!(bottom.get(0, 0, 0), 0);
        assert_eq!(bottom.get(1, 0, 0), 15);
    }

    fn parts_of(chunk: &Chunk) -> ChunkParts {
        ChunkParts {
            pos: chunk.pos(),
            dimension: overworld(),
            sections: chunk.sections().iter().map(|s| (**s).clone()).collect(),
            light: chunk.light().clone(),
            heightmaps: chunk.heightmaps().clone(),
            block_entities: chunk.block_entities().clone(),
            inhabited_time: chunk.inhabited_time(),
            carried: chunk.carried().clone(),
            post_processing: chunk.post_processing().clone(),
        }
    }

    /// M11b D8: one spawning tick adds one tick of `InhabitedTime`, marks the chunk unsaved
    /// and saturates instead of wrapping.
    #[test]
    fn m11b_inhabited_time_increments_once_and_saturates() {
        let mut parts = parts_of(&classic_flat());
        parts.inhabited_time = i64::MAX - 1;
        let mut chunk = Chunk::from_parts(parts).unwrap();
        assert!(!chunk.is_unsaved());
        chunk.increment_inhabited_time();
        assert!(chunk.is_unsaved());
        assert_eq!(chunk.inhabited_time(), i64::MAX);
        chunk.increment_inhabited_time();
        assert_eq!(chunk.inhabited_time(), i64::MAX);
        let mut fresh = Chunk::from_parts(parts_of(&classic_flat())).unwrap();
        fresh.increment_inhabited_time();
        assert_eq!(fresh.inhabited_time(), 1);
    }

    #[test]
    fn from_parts_keeps_everything_and_starts_saved() {
        let flat = classic_flat();
        let mut parts = parts_of(&flat);
        parts.light = flat.light().with_origin(LightOrigin::Trusted);
        parts.inhabited_time = 77;
        let mut words = vec![u64::MAX; 37];
        words[0] = 5;
        parts
            .heightmaps
            .set_raw(HeightmapKind::MotionBlocking, words.clone())
            .unwrap();
        parts.heightmaps.remove(HeightmapKind::OceanFloor);
        let chunk = Chunk::from_parts(parts).unwrap();
        assert!(!chunk.is_unsaved());
        assert!(!chunk.heightmaps_stale());
        assert_eq!(chunk.light().origin(), LightOrigin::Trusted);
        assert_eq!(chunk.inhabited_time(), 77);
        assert_eq!(chunk.sections(), flat.sections());
        // Heightmaps are kept verbatim; missing kinds stay missing.
        assert_eq!(
            chunk
                .heightmaps()
                .get(HeightmapKind::MotionBlocking)
                .unwrap()
                .words(),
            words.as_slice()
        );
        assert!(chunk.heightmaps().get(HeightmapKind::OceanFloor).is_none());
        assert_eq!(chunk.min_y(), -64);
        assert_eq!(chunk.height(), 384);
    }

    #[test]
    fn from_parts_checks_counts() {
        let flat = classic_flat();
        let mut parts = parts_of(&flat);
        parts.sections.pop();
        assert_eq!(
            Chunk::from_parts(parts).unwrap_err(),
            ChunkError::SectionCount {
                expected: 24,
                actual: 23
            }
        );
        let mut parts = parts_of(&flat);
        parts.light = ChunkLight::null(24);
        assert_eq!(
            Chunk::from_parts(parts).unwrap_err(),
            ChunkError::LightCount {
                expected: 26,
                actual: 24
            }
        );
        assert_eq!(
            ChunkError::LightCount {
                expected: 26,
                actual: 24
            }
            .to_string(),
            "expected 26 light sections, got 24"
        );
        // Heightmaps for another height are replaced by primed FINAL kinds.
        let mut parts = parts_of(&flat);
        parts.heightmaps = Heightmaps::new(256);
        let chunk = Chunk::from_parts(parts).unwrap();
        assert_eq!(chunk.heightmaps(), flat.heightmaps());
        assert_eq!(chunk.heightmaps().height(), 384);
    }

    #[test]
    fn clones_are_independent_snapshots() {
        let mut original = classic_flat();
        original.block_entities_mut().insert(
            LocalPos { y: -60, z: 0, x: 0 },
            BlockEntity {
                kind: 1,
                nbt: Compound::new().with("id", "minecraft:chest"),
            },
        );
        original.mark_saved();
        let mut copy = original.clone();
        // Cloning copies no section, light, block entity or carried data.
        for (a, b) in original.sections().iter().zip(copy.sections()) {
            assert!(Arc::ptr_eq(a, b));
        }
        assert!(Arc::ptr_eq(&original.block_entities, &copy.block_entities));

        copy.set_block(5, 0, 5, state("minecraft:stone")); // section 4
        copy.block_entities_mut()
            .push_pending(Compound::new().with("keepPacked", true));
        copy.adopt_proto(&ProtoCarry {
            status: "minecraft:empty".to_owned(),
            inhabited_time: 9,
            keep: Compound::new().with("structures", Compound::new()),
        });
        copy.set_light(ChunkLight::null(26));

        assert_eq!(original.block(5, 0, 5), 0);
        assert_eq!(column(&copy, HeightmapKind::WorldSurface, 5, 5), 65);
        assert_eq!(column(&original, HeightmapKind::WorldSurface, 5, 5), 4);
        assert!(original.block_entities().pending().is_empty());
        assert!(original.carried().is_empty());
        assert_eq!(original.inhabited_time(), 0);
        assert!(matches!(original.light().sky()[1], LightNibble::Init(_)));
        assert!(!original.is_unsaved());
        // Only the written section was copied.
        assert!(!Arc::ptr_eq(&original.sections()[4], &copy.sections()[4]));
        assert!(Arc::ptr_eq(&original.sections()[0], &copy.sections()[0]));
    }

    #[test]
    fn set_block_sets_unsaved_and_computed_light() {
        let flat = classic_flat();
        let mut parts = parts_of(&flat);
        parts.light = flat.light().with_origin(LightOrigin::Trusted);
        let mut chunk = Chunk::from_parts(parts).unwrap();
        // No change: still saved and trusted.
        chunk.set_block(0, -64, 0, state("minecraft:bedrock"));
        assert!(!chunk.is_unsaved());
        assert_eq!(chunk.light().origin(), LightOrigin::Trusted);

        chunk.set_block(0, -50, 0, state("minecraft:stone"));
        assert!(chunk.is_unsaved());
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);
        // Light values are not recomputed.
        assert_eq!(chunk.light().sky(), flat.light().sky());
        assert_eq!(chunk.light().block(), flat.light().block());

        // `section_mut` makes the light computed too.
        let mut parts = parts_of(&flat);
        parts.light = flat.light().with_origin(LightOrigin::Trusted);
        let mut chunk = Chunk::from_parts(parts).unwrap();
        assert!(chunk.section_mut(0).is_some());
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);
    }

    fn saved_chunk() -> Chunk {
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 0);
        chunk.mark_saved();
        chunk
    }

    #[test]
    fn new_chunks_start_unsaved() {
        let chunk = Chunk::empty(ChunkPos::new(3, -2), overworld(), 0);
        assert!(chunk.is_unsaved());
    }

    #[test]
    fn mark_saved_and_mark_unsaved_toggle_the_flag() {
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 0);
        chunk.mark_saved();
        assert!(!chunk.is_unsaved());
        chunk.mark_saved();
        assert!(!chunk.is_unsaved());
        chunk.mark_unsaved();
        assert!(chunk.is_unsaved());
        chunk.mark_unsaved();
        assert!(chunk.is_unsaved());
    }

    #[test]
    fn set_block_marks_unsaved_only_on_change() {
        let dirt = state("minecraft:dirt");
        let mut chunk = saved_chunk();
        chunk.set_block(0, 0, 0, 0); // air over air: no change
        chunk.set_block(0, 320, 0, dirt); // outside the world: ignored
        assert!(!chunk.is_unsaved());
        chunk.set_block(0, 0, 0, dirt);
        assert!(chunk.is_unsaved());
        chunk.mark_saved();
        chunk.set_block(0, 0, 0, dirt); // same state again
        assert!(!chunk.is_unsaved());
    }

    #[test]
    fn extreme_y_values_are_outside_the_chunk() {
        let dirt = state("minecraft:dirt");
        let mut chunk = saved_chunk();
        for y in [i32::MAX, i32::MAX - 63, i32::MIN, i32::MIN + 1] {
            assert_eq!(chunk.block(0, y, 0), 0, "y={y}");
            chunk.set_block(0, y, 0, dirt);
        }
        assert!(!chunk.is_unsaved());
    }

    #[test]
    fn section_mut_marks_unsaved_when_the_section_exists() {
        let mut chunk = saved_chunk();
        assert!(chunk.section_mut(24).is_none());
        assert!(!chunk.is_unsaved());
        assert!(chunk.section_mut(0).is_some());
        assert!(chunk.is_unsaved());
    }

    #[test]
    fn mutable_accessors_mark_unsaved() {
        let mut chunk = saved_chunk();
        chunk.set_light(ChunkLight::null(26));
        assert!(chunk.is_unsaved());
        chunk.mark_saved();
        chunk.fill_simple_light(true);
        assert!(chunk.is_unsaved());
        chunk.mark_saved();
        let _ = chunk.heightmaps_mut();
        assert!(chunk.is_unsaved());
        chunk.mark_saved();
        let _ = chunk.block_entities_mut();
        assert!(chunk.is_unsaved());
        // The quiet accessor leaves the saved state alone.
        chunk.mark_saved();
        let _ = chunk.block_entities_quiet_mut();
        assert!(!chunk.is_unsaved());
    }

    #[test]
    fn set_light_is_computed_and_fits_the_section_count() {
        let mut chunk = saved_chunk();
        let trusted = ChunkLight::new(
            LightOrigin::Trusted,
            vec![LightNibble::Uninit; 30],
            vec![LightNibble::Uninit; 30],
        );
        chunk.set_light(trusted);
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);
        assert_eq!(chunk.light().len(), 26);
        chunk.set_light(ChunkLight::null(3));
        assert_eq!(chunk.light().len(), 26);
    }

    #[test]
    fn unsaved_is_part_of_equality_and_clones() {
        let unsaved = Chunk::empty(ChunkPos::new(0, 0), overworld(), 0);
        let saved = saved_chunk();
        assert_ne!(unsaved, saved);
        let mut snapshot = unsaved.clone();
        assert!(snapshot.is_unsaved());
        snapshot.mark_saved();
        assert_eq!(snapshot, saved);
        assert!(unsaved.is_unsaved());
    }

    #[test]
    fn set_block_state_reports_old_state_emptiness_and_light() {
        let stone = state("minecraft:stone");
        let dirt = state("minecraft:dirt");
        let torch = state("minecraft:torch");
        let mut chunk = saved_chunk();
        // Air into an all-air section writes nothing.
        assert_eq!(chunk.set_block_state(1, 70, 1, 0), None);
        assert_eq!(
            chunk.set_block_state(1, 70, 1, state("minecraft:cave_air")),
            None
        );
        assert!(!chunk.is_unsaved());
        let first = chunk.set_block_state(1, 70, 1, stone).unwrap();
        assert_eq!(
            first,
            BlockWrite {
                old: 0,
                emptiness: Some(false),
                light_changed: true,
            }
        );
        assert!(chunk.is_unsaved());
        // Same state: nothing.
        assert_eq!(chunk.set_block_state(1, 70, 1, stone), None);
        // Stone to dirt: same light properties, section stays non-empty.
        assert_eq!(
            chunk.set_block_state(1, 70, 1, dirt),
            Some(BlockWrite {
                old: stone,
                emptiness: None,
                light_changed: false,
            })
        );
        // Dirt to a torch: emission differs.
        assert!(
            chunk
                .set_block_state(1, 70, 1, torch)
                .unwrap()
                .light_changed
        );
        // Removing the only block empties the section again.
        assert_eq!(
            chunk.set_block_state(1, 70, 1, 0).unwrap().emptiness,
            Some(true)
        );
        assert_eq!(chunk.set_block_state(16, 70, 1, stone), None);
        assert_eq!(chunk.set_block_state(1, 400, 1, stone), None);
        // Heightmaps follow, as with `set_block`.
        chunk.set_block_state(2, -64, 2, stone);
        assert_eq!(column(&chunk, HeightmapKind::WorldSurface, 2, 2), 1);
    }

    /// R35 for the game's writes: only a write that needs light work makes trusted light
    /// computed; every write makes the chunk unsaved.
    #[test]
    fn set_block_state_keeps_the_light_origin_without_light_work() {
        let flat = classic_flat();
        let trusted = |chunk: &Chunk| {
            let mut parts = parts_of(chunk);
            parts.light = chunk.light().with_origin(LightOrigin::Trusted);
            Chunk::from_parts(parts).unwrap()
        };
        let observer = |powered| {
            plank_data::blocks::block("minecraft:observer")
                .unwrap()
                .state_with(&[("facing", "east"), ("powered", powered)])
                .unwrap()
        };

        // Air above the grass into an opaque block: light work.
        let mut chunk = trusted(&flat);
        let write = chunk.set_block_state(0, -60, 0, observer("false")).unwrap();
        assert!(write.needs_light_work());
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);

        // The grass into an observer, then the observer powering up: the same light
        // properties, so the trusted light stays trusted (and the chunk is saved again).
        let mut chunk = trusted(&flat);
        assert!(
            !chunk
                .set_block_state(0, -61, 0, observer("false"))
                .unwrap()
                .needs_light_work()
        );
        assert_eq!(chunk.light().origin(), LightOrigin::Trusted);
        chunk.mark_saved();
        let write = chunk.set_block_state(0, -61, 0, observer("true")).unwrap();
        assert!(!write.needs_light_work());
        assert!(chunk.is_unsaved());
        assert_eq!(chunk.light().origin(), LightOrigin::Trusted);
        assert_eq!(chunk.light().sky(), flat.light().sky());
        // Dirt into stone keeps it too; a torch (emission) does not.
        chunk.set_block_state(1, -62, 1, state("minecraft:stone"));
        assert_eq!(chunk.light().origin(), LightOrigin::Trusted);
        chunk.set_block_state(1, -62, 1, state("minecraft:torch"));
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);

        // A section whose emptiness flips needs light work without different light
        // properties.
        let mut chunk = trusted(&flat);
        let write = chunk
            .set_block_state(0, 100, 0, state("minecraft:glass"))
            .unwrap();
        assert_eq!((write.light_changed, write.emptiness), (false, Some(false)));
        assert!(write.needs_light_work());
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);
    }

    #[test]
    fn slabs_always_change_light() {
        let mut chunk = saved_chunk();
        let slab = state("minecraft:stone_slab");
        chunk.set_block_state(0, 0, 0, state("minecraft:stone"));
        assert!(chunk.set_block_state(0, 0, 0, slab).unwrap().light_changed);
    }

    #[test]
    fn take_and_put_light_keep_the_origin() {
        let mut chunk = saved_chunk();
        let trusted = ChunkLight::new(
            LightOrigin::Trusted,
            vec![LightNibble::Uninit; 26],
            vec![LightNibble::Uninit; 26],
        );
        // Only a codec-built chunk has trusted light; emulate it through the parts.
        let mut parts = parts_of(&chunk);
        parts.light = trusted.clone();
        chunk = Chunk::from_parts(parts).unwrap();
        let light = chunk.take_light();
        assert_eq!(light, trusted);
        assert!(chunk.light().is_empty());
        chunk.put_light(light);
        assert_eq!(chunk.light().origin(), LightOrigin::Trusted);
        assert_eq!(chunk.light().len(), 26);
        assert!(!chunk.is_unsaved());
        let _ = chunk.light_mut();
        assert_eq!(chunk.light().origin(), LightOrigin::Trusted);
        assert!(!chunk.is_unsaved());
    }

    #[test]
    fn scheduled_ticks_are_shared_and_leave_the_unsaved_flag() {
        use crate::scheduled_ticks::{SavedTick, TickList};
        use plank_types::BlockPos;
        let ticks = ScheduledTicks {
            blocks: TickList::from_saved(vec![SavedTick {
                kind: 37,
                pos: BlockPos::new(1, 70, 1),
                delay: 2,
                priority: 0,
                flowing: false,
            }]),
            fluids: TickList::new(),
        };
        let chunk = saved_chunk().with_scheduled_ticks(ticks.clone());
        assert!(!chunk.is_unsaved());
        assert_eq!(chunk.scheduled_ticks(), &ticks);
        let mut copy = chunk.clone();
        copy.scheduled_ticks_mut().fluids = TickList::new();
        assert!(!copy.is_unsaved());
        // Pending ticks never need a save.
        assert!(!copy.is_unsaved_at(0));
        assert!(!copy.is_unsaved_at(1_000));
        assert_eq!(chunk.scheduled_ticks(), &ticks);
    }

    /// Paper's save rule: the chunk needs a save when its own content changed or a tick list
    /// is dirty at the game time of the save; a save clears both.
    #[test]
    fn unsaved_at_game_time_follows_the_tick_lists() {
        use crate::scheduled_ticks::{SavedTick, ScheduledTick, TickList};
        use plank_types::BlockPos;
        let tick = |x: i32, trigger: i64, order: i64| ScheduledTick {
            kind: 37,
            pos: BlockPos::new(x, 70, 1),
            trigger_tick: trigger,
            priority: 0,
            sub_tick_order: order,
            flowing: false,
        };
        let loaded = ScheduledTicks {
            blocks: TickList::from_saved(vec![SavedTick {
                kind: 37,
                pos: BlockPos::new(1, 70, 1),
                delay: 2,
                priority: 0,
                flowing: false,
            }]),
            fluids: TickList::new(),
        };
        let mut chunk = saved_chunk().with_scheduled_ticks(loaded);
        assert!(!chunk.is_unsaved_at(100));

        // Unpacked at 100 (a frozen server): saving at 100 would rewrite nothing.
        chunk.scheduled_ticks_mut().unpack(100);
        assert!(!chunk.is_unsaved_at(100));
        assert!(!chunk.is_unsaved());
        // One game tick later the queued delays are stale.
        assert!(chunk.is_unsaved_at(101));
        assert!(!chunk.is_unsaved(), "the chunk's own flag is untouched");

        // Saved at 101: clean at 101, the snapshot keeps its own state.
        let snapshot = chunk.clone();
        chunk.mark_saved_at(101);
        assert!(!chunk.is_unsaved_at(101));
        assert!(chunk.is_unsaved_at(102));
        assert!(snapshot.is_unsaved_at(101));

        // Polling makes it dirty at the same game time.
        assert!(chunk.scheduled_ticks_mut().blocks.poll().is_some());
        assert!(chunk.scheduled_ticks().is_empty());
        assert!(chunk.is_unsaved_at(101));
        chunk.mark_saved_at(101);
        // Nothing queued: clean at any game time.
        assert!(!chunk.is_unsaved_at(101));
        assert!(!chunk.is_unsaved_at(5_000));

        // Scheduling makes it dirty; so does the chunk's own flag, cleared with the lists.
        assert!(chunk.scheduled_ticks_mut().fluids.schedule(tick(2, 110, 0)));
        assert!(chunk.is_unsaved_at(101));
        chunk.mark_unsaved();
        chunk.mark_saved_at(103);
        assert!(!chunk.is_unsaved());
        assert!(!chunk.is_unsaved_at(103));
        assert!(chunk.is_unsaved_at(104));

        // `mark_saved` alone leaves the lists' state.
        assert!(chunk.scheduled_ticks_mut().fluids.schedule(tick(3, 110, 1)));
        chunk.mark_saved();
        assert!(chunk.is_unsaved_at(103));
    }

    #[test]
    fn mark_saved_at_leaves_clean_tick_lists_shared() {
        use crate::scheduled_ticks::{SavedTick, TickList};
        use plank_types::BlockPos;
        let mut chunk = saved_chunk().with_scheduled_ticks(ScheduledTicks {
            blocks: TickList::from_saved(vec![SavedTick {
                kind: 37,
                pos: BlockPos::new(1, 70, 1),
                delay: 2,
                priority: 0,
                flowing: false,
            }]),
            fluids: TickList::new(),
        });
        chunk.mark_unsaved();
        let snapshot = chunk.clone();
        chunk.mark_saved_at(7);
        assert!(!chunk.is_unsaved_at(7));
        assert!(
            std::ptr::eq(chunk.scheduled_ticks(), snapshot.scheduled_ticks()),
            "clean lists are not copied"
        );
        // A dirty list is copied and marked; the snapshot keeps its own.
        chunk.scheduled_ticks_mut().unpack(7);
        let snapshot = chunk.clone();
        chunk.mark_saved_at(9);
        assert!(!chunk.is_unsaved_at(9));
        assert!(snapshot.is_unsaved_at(9));
        assert!(!std::ptr::eq(
            chunk.scheduled_ticks(),
            snapshot.scheduled_ticks()
        ));
    }

    #[test]
    fn a_26_4_section_holds_one_biome_per_block() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut section = Section::filled_for(GameVersion::V26_4, 0, 41);
        assert_eq!(section.biome_kind(), ContainerKind::BlockBiomes);
        assert!(section.has_block_biomes());
        assert_eq!(section.biomes().storage().size(), 4096);
        // Two biomes in one section, each block its own.
        section.set_biome(0, 0, 0, 1);
        section.set_biome(15, 15, 15, 2);
        assert_eq!(section.biome_at(0, 0, 0), 1);
        assert_eq!(section.biome_at(1, 0, 0), 41);
        assert_eq!(section.biome_at(15, 15, 15), 2);
        // A cell coordinate is a block coordinate here.
        assert_eq!(section.biome_at(4, 4, 4), 41);
        section.fill_biome(7);
        for y in [0, 7, 15] {
            for x in [0, 7, 15] {
                for z in [0, 7, 15] {
                    assert_eq!(section.biome_at(x, y, z), 7);
                }
            }
        }
    }

    #[test]
    fn a_26_3_section_keeps_the_noise_grid() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let section = Section::filled_for(GameVersion::V26_3, 0, 41);
        assert_eq!(section.biome_kind(), ContainerKind::Biomes);
        assert!(!section.has_block_biomes());
        assert_eq!(section.biomes().storage().size(), 64);
        // The block maps to the cell that contains it.
        assert_eq!(section.biome_at(15, 15, 15), 41);
    }

    #[test]
    fn block_biomes_are_stored_in_index_order() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut section = Section::filled_for(GameVersion::V26_4, 0, 0);
        let values: Vec<u32> = (0..4096).map(|i| u32::try_from(i % 5).unwrap()).collect();
        section.set_block_biomes(&values);
        for (index, &value) in values.iter().enumerate() {
            assert_eq!(section.biomes().get(index), value, "index {index}");
        }
        // The palette is in first-occurrence order: 0, 1, 2, 3, 4.
        assert_eq!(
            section.biomes().palette(),
            &Palette::Indirect(vec![0, 1, 2, 3, 4])
        );
    }

    #[test]
    fn expanding_noise_biomes_repeats_each_cell() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut section = Section::filled_for(GameVersion::V26_3, 0, 5);
        section.set_biome(1, 0, 0, 9);
        section.expand_biomes();
        assert_eq!(section.biome_kind(), ContainerKind::BlockBiomes);
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    let expected = if (4..8).contains(&x) && y < 4 && z < 4 {
                        9
                    } else {
                        5
                    };
                    assert_eq!(section.biome_at(x, y, z), expected, "{x} {y} {z}");
                }
            }
        }
        // A block container is left unchanged.
        let before = section.clone();
        section.expand_biomes();
        assert_eq!(section, before);
    }

    #[test]
    fn a_26_4_empty_chunk_has_block_biomes() {
        let chunk = Chunk::empty_for(GameVersion::V26_4, ChunkPos::new(0, 0), overworld(), 41);
        assert_eq!(chunk.biome_kind(), Some(ContainerKind::BlockBiomes));
        let plain = Chunk::empty(ChunkPos::new(0, 0), overworld(), 41);
        assert_eq!(plain.biome_kind(), Some(ContainerKind::Biomes));
    }
}
