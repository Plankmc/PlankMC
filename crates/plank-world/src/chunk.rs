//! Chunk columns and their sections.

use plank_data::blocks;
use plank_data::dimension::DimensionType;
use plank_nbt::Compound;
use plank_types::ChunkPos;

use crate::{BitStorage, ContainerKind, LightLayer, PalettedContainer, ceil_log2};

/// A 16×16×16 section: block states, biomes and cached counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    blocks: PalettedContainer,
    biomes: PalettedContainer,
    non_air: u16,
    fluids: u16,
}

impl Section {
    /// A section filled with one block state and one biome.
    pub fn filled(state: u16, biome: u32) -> Self {
        let mut section = Self {
            blocks: PalettedContainer::filled(ContainerKind::BlockStates, u32::from(state)),
            biomes: PalettedContainer::filled(ContainerKind::Biomes, biome),
            non_air: 0,
            fluids: 0,
        };
        section.recount();
        section
    }

    /// The block state container.
    pub fn blocks(&self) -> &PalettedContainer {
        &self.blocks
    }

    /// The biome container.
    pub fn biomes(&self) -> &PalettedContainer {
        &self.biomes
    }

    /// Number of non-air blocks.
    pub fn non_air_count(&self) -> u16 {
        self.non_air
    }

    /// Number of non-air blocks whose fluid state is not empty (water, lava, waterlogged).
    pub fn fluid_count(&self) -> u16 {
        self.fluids
    }

    /// Whether the section contains only air.
    pub fn is_empty(&self) -> bool {
        self.non_air == 0
    }

    /// Block state at local coordinates (each 0–15).
    pub fn block(&self, x: usize, y: usize, z: usize) -> u16 {
        let raw = self.blocks.get(ContainerKind::BlockStates.index(x, y, z));
        u16::try_from(raw).unwrap_or_default()
    }

    /// Sets the block state at local coordinates. Returns the previous state.
    pub fn set_block(&mut self, x: usize, y: usize, z: usize, state: u16) -> u16 {
        let index = ContainerKind::BlockStates.index(x, y, z);
        let old = u16::try_from(self.blocks.set(index, u32::from(state))).unwrap_or_default();
        if old != state {
            self.adjust_counts(old, -1);
            self.adjust_counts(state, 1);
        }
        old
    }

    /// Sets the biome of a 4×4×4 cell (coordinates 0–3).
    pub fn set_biome(&mut self, x: usize, y: usize, z: usize, biome: u32) {
        self.biomes.set(ContainerKind::Biomes.index(x, y, z), biome);
    }

    fn adjust_counts(&mut self, state: u16, delta: i32) {
        let apply = |count: &mut u16| {
            *count = u16::try_from(i32::from(*count) + delta).unwrap_or_default();
        };
        if !blocks::is_air(state) {
            apply(&mut self.non_air);
            if blocks::has_fluid(state) {
                apply(&mut self.fluids);
            }
        }
    }

    fn recount(&mut self) {
        let non_air = self
            .blocks
            .count(|s| !blocks::is_air(u16::try_from(s).unwrap_or_default()));
        let fluids = self.blocks.count(|s| {
            let s = u16::try_from(s).unwrap_or_default();
            !blocks::is_air(s) && blocks::has_fluid(s)
        });
        self.non_air = u16::try_from(non_air).unwrap_or(u16::MAX);
        self.fluids = u16::try_from(fluids).unwrap_or(u16::MAX);
    }
}

/// Heightmap types sent to the client. Discriminants are the `Heightmap.Types` network ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HeightmapKind {
    /// Highest non-air block.
    WorldSurface = 1,
    /// Highest block that blocks motion or contains a fluid.
    MotionBlocking = 4,
    /// Like `MotionBlocking`, ignoring leaves.
    MotionBlockingNoLeaves = 5,
}

impl HeightmapKind {
    /// The heightmaps the client receives, in vanilla's order.
    pub const CLIENT: [Self; 3] = [
        Self::WorldSurface,
        Self::MotionBlocking,
        Self::MotionBlockingNoLeaves,
    ];
}

/// What a stored chunk that never finished generating (a proto chunk) passes on to the chunk
/// that replaces it.
///
/// Plank does not resume a proto chunk's generation: it replaces the chunk with its own
/// terrain. Of what vanilla's proto-to-full promotion copies, the replacement keeps the parts
/// that are not terrain: the inhabited time and the structure starts and references, which
/// neighbouring protos look up through their `References`. Everything else in the proto
/// (sections, light, block entities, entities, ticks, `_WG` heightmaps and so on) belongs to
/// the replaced terrain and is dropped.
#[derive(Debug, Clone, PartialEq)]
pub struct ProtoCarry {
    /// The stored generation status, as written on disk (for example
    /// `minecraft:structure_starts`).
    pub status: String,
    /// The proto chunk's `InhabitedTime`, in ticks.
    pub inhabited_time: i64,
    /// Root keys the replacement adopts verbatim, in disk order: `structures` and
    /// `ChunkBukkitValues`, each only when present.
    pub keep: Compound,
}

/// A chunk column: sections from the bottom of the world to the top, plus light.
///
/// It tracks whether it changed since it was last handed to storage ([`Chunk::is_unsaved`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    pos: ChunkPos,
    min_section_y: i32,
    sections: Vec<Section>,
    /// Sky light per light section (`sections + 2`: one below and one above the world).
    sky_light: Vec<Option<LightLayer>>,
    /// Block light per light section.
    block_light: Vec<Option<LightLayer>>,
    /// The chunk has changes that are not saved yet.
    unsaved: bool,
}

impl Chunk {
    /// An all-air chunk for a dimension, with every section in `biome`.
    ///
    /// The chunk is new content, so it starts unsaved.
    pub fn empty(pos: ChunkPos, dimension: &DimensionType, biome: u32) -> Self {
        let sections = (0..dimension.section_count())
            .map(|_| Section::filled(0, biome))
            .collect();
        let light_sections = dimension.section_count() + 2;
        Self {
            pos,
            min_section_y: dimension.min_section_y(),
            sections,
            sky_light: vec![None; light_sections],
            block_light: vec![None; light_sections],
            unsaved: true,
        }
    }

    /// Whether the chunk changed since it was last saved (a new chunk was never saved).
    pub fn is_unsaved(&self) -> bool {
        self.unsaved
    }

    /// Records that the chunk has changes that are not saved yet.
    pub fn mark_unsaved(&mut self) {
        self.unsaved = true;
    }

    /// Records that the chunk's current content was handed to storage.
    pub fn mark_saved(&mut self) {
        self.unsaved = false;
    }

    /// The chunk position.
    pub fn pos(&self) -> ChunkPos {
        self.pos
    }

    /// The sections, bottom first.
    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// Section Y of the lowest section.
    pub fn min_section_y(&self) -> i32 {
        self.min_section_y
    }

    /// Lowest block Y.
    pub fn min_y(&self) -> i32 {
        self.min_section_y * 16
    }

    /// Total height in blocks.
    pub fn height(&self) -> usize {
        self.sections.len() * 16
    }

    /// Block state at local x/z (0–15) and absolute y. Air outside the world.
    pub fn block(&self, x: usize, y: i32, z: usize) -> u16 {
        self.section_at(y).map_or(0, |(section, local_y)| {
            self.sections[section].block(x, local_y, z)
        })
    }

    /// Sets a block at local x/z (0–15) and absolute y. Ignored outside the world.
    ///
    /// Marks the chunk unsaved when the state changes, like vanilla.
    pub fn set_block(&mut self, x: usize, y: i32, z: usize, state: u16) {
        if let Some((section, local_y)) = self.section_at(y)
            && self.sections[section].set_block(x, local_y, z, state) != state
        {
            self.unsaved = true;
        }
    }

    fn section_at(&self, y: i32) -> Option<(usize, usize)> {
        let offset = usize::try_from(y - self.min_y()).ok()?;
        (offset < self.height()).then_some((offset / 16, offset % 16))
    }

    /// Mutable access to a section by index (0 = bottom). Marks the chunk unsaved when the
    /// section exists.
    pub fn section_mut(&mut self, index: usize) -> Option<&mut Section> {
        let section = self.sections.get_mut(index)?;
        self.unsaved = true;
        Some(section)
    }

    /// Sky light layers, one per light section (`sections + 2`).
    pub fn sky_light(&self) -> &[Option<LightLayer>] {
        &self.sky_light
    }

    /// Block light layers, one per light section (`sections + 2`).
    pub fn block_light(&self) -> &[Option<LightLayer>] {
        &self.block_light
    }

    /// Replaces the light layers and marks the chunk unsaved. Both vectors must have
    /// `sections + 2` entries.
    pub fn set_light(&mut self, sky: Vec<Option<LightLayer>>, block: Vec<Option<LightLayer>>) {
        assert_eq!(sky.len(), self.sections.len() + 2, "sky light layer count");
        assert_eq!(
            block.len(),
            self.sections.len() + 2,
            "block light layer count"
        );
        self.sky_light = sky;
        self.block_light = block;
        self.unsaved = true;
    }

    /// Initializes light without propagation: full sky light (15) above the highest non-air
    /// block of each column and 0 below it; no block light. This is exact for flat terrain
    /// made of opaque blocks, which is all world generation produces today, and matches
    /// Paper's output for such terrain (checked by the differential tests). A real lighting
    /// engine (roadmap M8) replaces it.
    pub fn fill_simple_light(&mut self, has_skylight: bool) {
        let light_sections = self.sections.len() + 2;
        let heightmap = self.heightmap(HeightmapKind::WorldSurface);
        let tops: Vec<i64> = (0..256).map(|i| i64::from(heightmap.get(i))).collect();
        let lowest_top = tops.iter().copied().min().unwrap_or_default();
        let highest_top = tops.iter().copied().max().unwrap_or_default();
        // Like Starlight/Moonrise (Paper), light data only exists from the section below the
        // world up to one section above the highest non-empty section; the client treats the
        // missing sections above as full sky light.
        let highest_non_empty = self.sections.iter().rposition(|s| !s.is_empty());
        let last_lit = highest_non_empty
            .map_or(1, |s| s + 2)
            .min(light_sections - 1);
        let mut sky = Vec::with_capacity(light_sections);
        let mut block = Vec::with_capacity(light_sections);
        for light_index in 0..light_sections {
            if light_index > last_lit {
                sky.push(None);
                block.push(None);
                continue;
            }
            block.push(Some(LightLayer::filled(0)));
            if !has_skylight {
                sky.push(None);
                continue;
            }
            // Light section `light_index` covers offsets [(i - 1) * 16, i * 16) from the bottom.
            let base = (i64::try_from(light_index).unwrap_or_default() - 1) * 16;
            if base >= highest_top {
                sky.push(Some(LightLayer::filled(15)));
                continue;
            }
            if base + 16 <= lowest_top {
                sky.push(Some(LightLayer::filled(0)));
                continue;
            }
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
            sky.push(Some(layer));
        }
        self.set_light(sky, block);
    }

    /// Computes a client heightmap: for each column (`x + z * 16`), the first free Y above the
    /// highest matching block, relative to the bottom of the world, packed like vanilla
    /// (`ceil_log2(height + 1)` bits per entry).
    ///
    /// Until block material data is extracted, every heightmap kind uses "non-air", which is
    /// exact for terrain made of full blocks and an approximation for plants and the like.
    pub fn heightmap(&self, _kind: HeightmapKind) -> BitStorage {
        let height = self.height();
        let bits = ceil_log2(u32::try_from(height + 1).unwrap_or(u32::MAX));
        let mut storage = BitStorage::new(bits, 256);
        for z in 0..16 {
            for x in 0..16 {
                let top = (0..height)
                    .rev()
                    .find(|&offset| {
                        let section = &self.sections[offset / 16];
                        !section.is_empty() && !blocks::is_air(section.block(x, offset % 16, z))
                    })
                    .map_or(0, |offset| offset + 1);
                storage.set(x + z * 16, u32::try_from(top).unwrap_or_default());
            }
        }
        storage
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::dimension::dimension_type;
    use plank_nbt::Tag;

    fn overworld() -> &'static DimensionType {
        dimension_type("minecraft:overworld").unwrap()
    }

    #[test]
    fn set_block_updates_counts() {
        let stone = blocks::default_state("minecraft:stone").unwrap();
        let mut section = Section::filled(0, 0);
        assert!(section.is_empty());
        section.set_block(1, 2, 3, stone);
        assert_eq!(section.non_air_count(), 1);
        assert_eq!(section.block(1, 2, 3), stone);
        section.set_block(1, 2, 3, 0);
        assert_eq!(section.non_air_count(), 0);
    }

    #[test]
    fn waterlogged_blocks_count_as_fluids() {
        let water = blocks::default_state("minecraft:water").unwrap();
        let mut section = Section::filled(0, 0);
        section.set_block(0, 0, 0, water);
        assert_eq!(section.fluid_count(), 1);
    }

    #[test]
    fn chunk_uses_absolute_y() {
        let dirt = blocks::default_state("minecraft:dirt").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 0);
        assert_eq!(chunk.sections().len(), 24);
        chunk.set_block(0, -64, 0, dirt);
        chunk.set_block(0, 319, 0, dirt);
        chunk.set_block(0, 320, 0, dirt); // outside: ignored
        assert_eq!(chunk.block(0, -64, 0), dirt);
        assert_eq!(chunk.sections()[0].non_air_count(), 1);
        assert_eq!(chunk.sections()[23].non_air_count(), 1);
    }

    #[test]
    fn heightmap_counts_from_world_bottom() {
        let dirt = blocks::default_state("minecraft:dirt").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld(), 0);
        for y in -64..=-61 {
            chunk.set_block(0, y, 0, dirt);
        }
        let hm = chunk.heightmap(HeightmapKind::WorldSurface);
        assert_eq!(hm.bits(), 9);
        assert_eq!(hm.words().len(), 37);
        assert_eq!(hm.get(0), 4); // first free block at y = -60 → -60 - (-64)
        assert_eq!(hm.get(1), 0);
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
        let dirt = blocks::default_state("minecraft:dirt").unwrap();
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
    fn section_mut_marks_unsaved_when_the_section_exists() {
        let mut chunk = saved_chunk();
        assert!(chunk.section_mut(24).is_none());
        assert!(!chunk.is_unsaved());
        assert!(chunk.section_mut(0).is_some());
        assert!(chunk.is_unsaved());
    }

    #[test]
    fn light_changes_mark_unsaved() {
        let mut chunk = saved_chunk();
        chunk.set_light(vec![None; 26], vec![None; 26]);
        assert!(chunk.is_unsaved());
        chunk.mark_saved();
        chunk.fill_simple_light(true);
        assert!(chunk.is_unsaved());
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
    fn proto_carry_holds_kept_keys_in_order() {
        let structures = Compound::new()
            .with("starts", Compound::new())
            .with("References", Compound::new());
        let bukkit = Compound::new().with("plugin:key", "value");
        let carry = ProtoCarry {
            status: "minecraft:structure_starts".to_owned(),
            inhabited_time: 1200,
            keep: Compound::new()
                .with("structures", structures.clone())
                .with("ChunkBukkitValues", bukkit),
        };
        let keys: Vec<&str> = carry.keep.iter().map(|(key, _)| key).collect();
        assert_eq!(keys, ["structures", "ChunkBukkitValues"]);
        assert_eq!(
            carry.keep.get("structures"),
            Some(&Tag::Compound(structures))
        );

        let copy = carry.clone();
        assert_eq!(copy, carry);
        let older = ProtoCarry {
            inhabited_time: 0,
            ..carry.clone()
        };
        assert_ne!(older, carry);
        let without_keys = ProtoCarry {
            keep: Compound::new(),
            ..carry.clone()
        };
        assert_ne!(without_keys, carry);
    }
}
