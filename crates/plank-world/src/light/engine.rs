// Portions ported from Starlight, part of Moonrise by Spottedleaf, as shipped in Paper 26.3
// (paper-server/patches/features/0003-Moonrise-optimisation-patches.patch).
// Copyright (c) Spottedleaf and the Paper contributors.
// Licensed under the GNU General Public License v3.0. See LICENSE and THIRD_PARTY_NOTICES.md.

//! The engine's working set (Starlight's caches), the increase and decrease propagators and
//! the public entry points.
//!
//! Ported from Starlight (Moonrise) by Spottedleaf, as shipped in Paper 26.3
//! (`0003-Moonrise-optimisation-patches.patch`), GPLv3.
//!
//! Every operation centres on one chunk `C`. The caller moves the chunks of the 5×5 square
//! around `C` that the engine may use (lit chunks, plus `C` itself when it is being lit) into
//! a [`LightArea`]; the engine reads blocks and writes light at radius 1 and reads emptiness
//! maps at radius 2, then the caller moves the chunks back (design D32, LT §6.3 option 1).

// Queue entries and cache indices are bit-packed integers, exactly like Starlight's; the
// casts below never lose information for positions inside the working set.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use std::sync::Arc;

use plank_data::dimension::DimensionType;
use plank_types::{BlockPos, ChunkPos};

use super::queue::{
    self, COORDINATE_MASK, FLAG_RECHECK_LEVEL, FLAG_SIDED, FLAG_WRITE_LEVEL, all_but_opposite,
    payload,
};
use super::storage::{ChunkLight, LightKind, LightLayer, LightNibble};
use super::table::{FaceMask, LightTable, faces_occlude};
use crate::Section;

/// Light sections that changed during engine operations, by light section index (0 is the
/// section below the world). This is what Starlight reports through `onLightUpdate`, and what
/// the chunk holder turns into `light_update` filters (L11).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SectionBits(Vec<u64>);

impl SectionBits {
    /// Marks light section `index`.
    pub fn insert(&mut self, index: usize) {
        let word = index / 64;
        if self.0.len() <= word {
            self.0.resize(word + 1, 0);
        }
        self.0[word] |= 1 << (index % 64);
    }

    /// Whether light section `index` is marked.
    pub fn contains(&self, index: usize) -> bool {
        self.0
            .get(index / 64)
            .is_some_and(|word| word & (1 << (index % 64)) != 0)
    }

    /// Whether nothing is marked.
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|&word| word == 0)
    }

    /// The marked indices, ascending.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(w, &word)| {
            (0..64)
                .filter(move |bit| word & (1 << bit) != 0)
                .map(move |bit| w * 64 + bit)
        })
    }

    /// The bits as `long`s, like a Java `BitSet` (trailing zero words are kept).
    pub fn words(&self) -> &[u64] {
        &self.0
    }

    /// Unmarks everything.
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// One chunk of a [`LightArea`]: its sections (shared, read only) and its light (moved in, and
/// changed in place).
///
/// Two kinds of change are tracked since the value was created. `changed_sky` and
/// `changed_block` are Starlight's change notifications (`onLightUpdate`): a section counts
/// once a level was written into it or its state changed, even when it ends up as it was; they
/// decide the `light_update` packets. [`AreaChunk::light_modified`] compares the light with
/// what it held before, as it is saved; it decides whether the chunk must be saved again.
#[derive(Debug, Clone)]
pub struct AreaChunk {
    /// The chunk's sections, bottom first (`Chunk::sections`).
    pub sections: Vec<Arc<Section>>,
    /// The chunk's light, including its emptiness maps.
    pub light: ChunkLight,
    /// Sky light sections changed by engine operations since this value was created.
    pub changed_sky: SectionBits,
    /// Block light sections changed by engine operations since this value was created.
    pub changed_block: SectionBits,
    /// Per kind (sky, block) and light section: the nibble as it was before engine operations
    /// first changed it.
    originals: [Vec<Option<LightNibble>>; 2],
}

impl AreaChunk {
    /// A chunk for the working set.
    pub fn new(sections: Vec<Arc<Section>>, light: ChunkLight) -> Self {
        Self {
            sections,
            light,
            changed_sky: SectionBits::default(),
            changed_block: SectionBits::default(),
            originals: [Vec::new(), Vec::new()],
        }
    }

    /// Whether engine operations changed the light since this value was created, as it is
    /// saved ([`LightNibble::saves_like`]): a state or level differs from what the nibble held
    /// before its first change. A level written and restored, or rewritten with the same
    /// value, is no change, although its section is in `changed_sky` / `changed_block`.
    pub fn light_modified(&self) -> bool {
        [LightKind::Sky, LightKind::Block].into_iter().any(|kind| {
            let current = self.light.nibbles(kind);
            self.originals[Self::kind_index(kind)]
                .iter()
                .enumerate()
                .any(|(index, original)| {
                    original.as_ref().is_some_and(|original| {
                        current
                            .get(index)
                            .is_none_or(|nibble| !original.saves_like(nibble))
                    })
                })
        })
    }

    /// Keeps `nibble` as the original of a light section, unless one is kept already.
    pub(super) fn record_original(&mut self, kind: LightKind, index: usize, nibble: LightNibble) {
        let originals = &mut self.originals[Self::kind_index(kind)];
        if originals.len() <= index {
            originals.resize(index + 1, None);
        }
        if originals[index].is_none() {
            originals[index] = Some(nibble);
        }
    }

    fn kind_index(kind: LightKind) -> usize {
        match kind {
            LightKind::Sky => 0,
            LightKind::Block => 1,
        }
    }

    fn changed_mut(&mut self, kind: LightKind) -> &mut SectionBits {
        match kind {
            LightKind::Sky => &mut self.changed_sky,
            LightKind::Block => &mut self.changed_block,
        }
    }
}

/// Where chunks for a [`LightArea`] come from: the caller's chunk storage.
///
/// `take_chunk` must return only chunks the engine may use (Starlight's `canUseChunk`: lit
/// chunks), except for the chunk being lit by [`LightEngine::light_chunk`], which is never lit
/// yet and must be returned too.
pub trait LightChunks {
    /// Moves a chunk out, or `None` if it is not available to the engine.
    fn take_chunk(&mut self, pos: ChunkPos) -> Option<AreaChunk>;
    /// Moves a chunk taken by `take_chunk` back.
    fn put_chunk(&mut self, pos: ChunkPos, chunk: AreaChunk);
}

/// The 5×5 chunks around an operation's centre that the engine may use.
#[derive(Debug)]
pub struct LightArea {
    center: ChunkPos,
    min_section: i32,
    section_count: usize,
    has_skylight: bool,
    slots: Vec<Option<AreaChunk>>,
}

impl LightArea {
    /// An empty area around `center` in a dimension.
    pub fn new(center: ChunkPos, dimension: &DimensionType) -> Self {
        Self {
            center,
            min_section: dimension.min_section_y(),
            section_count: dimension.section_count(),
            has_skylight: dimension.has_skylight,
            slots: (0..25).map(|_| None).collect(),
        }
    }

    /// An area filled from `chunks`: every position of the 5×5 square is offered to
    /// [`LightChunks::take_chunk`].
    pub fn gather<W: LightChunks + ?Sized>(
        chunks: &mut W,
        center: ChunkPos,
        dimension: &DimensionType,
    ) -> Self {
        let mut area = Self::new(center, dimension);
        for dz in -2..=2 {
            for dx in -2..=2 {
                let pos = ChunkPos::new(center.x + dx, center.z + dz);
                if let Some(chunk) = chunks.take_chunk(pos)
                    && let Err(chunk) = area.insert(pos, chunk)
                {
                    chunks.put_chunk(pos, chunk);
                }
            }
        }
        area
    }

    /// Moves every chunk back into `chunks`.
    pub fn scatter<W: LightChunks + ?Sized>(self, chunks: &mut W) {
        for (pos, chunk) in self.into_chunks() {
            chunks.put_chunk(pos, chunk);
        }
    }

    /// The centre chunk.
    pub fn center(&self) -> ChunkPos {
        self.center
    }

    fn slot(&self, pos: ChunkPos) -> Option<usize> {
        let dx = pos.x.checked_sub(self.center.x)?;
        let dz = pos.z.checked_sub(self.center.z)?;
        ((-2..=2).contains(&dx) && (-2..=2).contains(&dz)).then(|| (dx + 2 + 5 * (dz + 2)) as usize)
    }

    fn pos_of(&self, slot: usize) -> ChunkPos {
        let dx = (slot % 5) as i32 - 2;
        let dz = (slot / 5) as i32 - 2;
        ChunkPos::new(self.center.x + dx, self.center.z + dz)
    }

    /// Adds a chunk. It is handed back when it lies outside the 5×5 square or does not have
    /// the dimension's section count (and `sections + 2` light sections).
    #[allow(clippy::result_large_err)] // handing the chunk back is the point
    pub fn insert(&mut self, pos: ChunkPos, chunk: AreaChunk) -> Result<(), AreaChunk> {
        let fits = chunk.sections.len() == self.section_count
            && chunk.light.len() == self.section_count + 2;
        match self.slot(pos) {
            Some(slot) if fits => {
                self.slots[slot] = Some(chunk);
                Ok(())
            }
            _ => Err(chunk),
        }
    }

    /// The chunk at `pos`, if present.
    pub fn get(&self, pos: ChunkPos) -> Option<&AreaChunk> {
        self.slots[self.slot(pos)?].as_ref()
    }

    /// Removes the chunk at `pos`.
    pub fn remove(&mut self, pos: ChunkPos) -> Option<AreaChunk> {
        let slot = self.slot(pos)?;
        self.slots[slot].take()
    }

    /// Every chunk with its position.
    pub fn into_chunks(self) -> impl Iterator<Item = (ChunkPos, AreaChunk)> {
        let positions: Vec<ChunkPos> = (0..25).map(|slot| self.pos_of(slot)).collect();
        self.slots
            .into_iter()
            .zip(positions)
            .filter_map(|(chunk, pos)| chunk.map(|chunk| (pos, chunk)))
    }
}

/// One nibble of the working set.
#[derive(Debug)]
pub(super) struct Slot {
    pub(super) nibble: LightNibble,
    /// The state when the operation started (Starlight's visible state).
    start: u8,
    /// A level was written (Starlight's `updatingDirty`).
    written: bool,
    /// The nibble as the chunk held it when the operation started, kept on its first change
    /// (and for a centre lit from scratch, the nibble its fresh one replaced); `None` while
    /// unchanged. Not part of Starlight: it decides persistence (`AreaChunk::light_modified`).
    original: Option<LightNibble>,
    /// Area slot and light section index of the chunk the nibble belongs to; `None` for the
    /// temporary nibbles `checkNullSection` creates, which are never stored.
    home: Option<(usize, usize)>,
}

impl Slot {
    fn dirty(&self) -> bool {
        self.written || self.nibble.state_id() != self.start
    }

    /// Keeps the nibble as it is now, before its first change.
    #[inline]
    fn keep_original(&mut self) {
        if self.original.is_none() {
            self.original = Some(self.nibble.clone());
        }
    }
}

/// The light engine: Starlight's sky and block engines with their reusable scratch state
/// (queues and caches). One per driver or region; it holds no chunk between operations.
#[derive(Debug)]
pub struct LightEngine {
    pub(super) kind: LightKind,
    pub(super) center: ChunkPos,
    pub(super) min_section: i32,
    pub(super) max_section: i32,
    pub(super) min_light: i32,
    pub(super) max_light: i32,
    pub(super) section_count: usize,

    encode_offset: [i32; 3],
    coordinate_offset: i32,
    chunk_offset_y: i32,
    chunk_index_offset: i32,
    section_index_offset: i32,

    /// Chunk usable at a 5×5 index (`chunkCache` non-null).
    present: [bool; 25],
    /// Emptiness maps, 5×5.
    pub(super) emptiness: [Option<Box<[bool]>>; 25],
    emptiness_taken: [bool; 25],
    /// Sections by cache index (`x + 5z + 25y`), radius 1 only.
    sections: Vec<Option<Arc<Section>>>,
    /// Nibbles by cache index, as indices into `arena`.
    pub(super) nibble_cache: Vec<Option<usize>>,
    pub(super) arena: Vec<Slot>,

    pub(super) increase: Vec<u64>,
    pub(super) decrease: Vec<u64>,

    pub(super) delayed_center: Vec<u16>,
    pub(super) delayed_neighbour: Vec<u16>,
    pub(super) height_change: [i32; 256],
    pub(super) null_checked: Vec<bool>,
}

impl Default for LightEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl LightEngine {
    /// An engine with empty scratch state.
    pub fn new() -> Self {
        Self {
            kind: LightKind::Block,
            center: ChunkPos::default(),
            min_section: 0,
            max_section: -1,
            min_light: -1,
            max_light: 0,
            section_count: 0,
            encode_offset: [0; 3],
            coordinate_offset: 0,
            chunk_offset_y: 0,
            chunk_index_offset: 0,
            section_index_offset: 0,
            present: [false; 25],
            emptiness: std::array::from_fn(|_| None),
            emptiness_taken: [false; 25],
            sections: Vec::new(),
            nibble_cache: Vec::new(),
            arena: Vec::new(),
            increase: Vec::with_capacity(4096),
            decrease: Vec::with_capacity(4096),
            delayed_center: Vec::with_capacity(256),
            delayed_neighbour: Vec::with_capacity(256),
            height_change: [i32::MIN; 256],
            null_checked: Vec::new(),
        }
    }

    // ---------------------------------------------------------------------------------------
    // Public entry points (StarLightInterface): sky first, then block.
    // ---------------------------------------------------------------------------------------

    /// Lights the centre chunk of `area` from scratch (`StarLightInterface.lightChunk`, the
    /// LIGHT step of a chunk without trusted light): its nibbles start all `Null`, its
    /// emptiness maps are rebuilt, sources are propagated into its lit neighbours and its
    /// edges are checked against them. The area's other chunks must be lit ones.
    pub fn light_chunk<T: LightTable + ?Sized>(&mut self, area: &mut LightArea, table: &T) {
        let mut empty = Self::empty_sections(area);
        for kind in Self::kinds(area.has_skylight) {
            if !self.begin(area, kind, true, true) {
                continue;
            }
            self.handle_empty_section_changes(&mut empty, true);
            self.light_chunk_kind(table, true);
            self.end(area);
        }
    }

    /// The LIGHT step of a chunk whose light was trusted from disk
    /// (`forceLoadInChunk` followed by `checkChunkEdges`): rebuilds its emptiness maps and
    /// the 3×3×3 nibble set around it, then checks its edges against its lit neighbours.
    pub fn load_trusted_chunk<T: LightTable + ?Sized>(&mut self, area: &mut LightArea, table: &T) {
        let mut empty = Self::empty_sections(area);
        for kind in Self::kinds(area.has_skylight) {
            if !self.begin(area, kind, true, false) {
                continue;
            }
            self.handle_empty_section_changes(&mut empty, false);
            self.end(area);
        }
        self.check_chunk_edges(area, table);
    }

    /// Edge checks over every light section of the centre chunk (`checkChunkEdges(x, z)`).
    pub fn check_chunk_edges<T: LightTable + ?Sized>(&mut self, area: &mut LightArea, table: &T) {
        for kind in Self::kinds(area.has_skylight) {
            if !self.begin(area, kind, false, false) {
                continue;
            }
            let (from, to) = (self.min_light, self.max_light);
            self.check_chunk_edges_kind(table, &EdgeSections::Range(from, to));
            self.end(area);
        }
    }

    /// Queued edge checks of the centre chunk for the given light section y values, sky and
    /// block separately (`ChunkTasks.queuedEdgeChecks*`); `None` skips a kind. Sections are
    /// checked in the order given.
    pub fn check_edge_sections<T: LightTable + ?Sized>(
        &mut self,
        area: &mut LightArea,
        table: &T,
        sky: Option<&[i32]>,
        block: Option<&[i32]>,
    ) {
        for kind in Self::kinds(area.has_skylight) {
            let Some(sections) = (match kind {
                LightKind::Sky => sky,
                LightKind::Block => block,
            }) else {
                continue;
            };
            if !self.begin(area, kind, false, false) {
                continue;
            }
            self.check_chunk_edges_kind(table, &EdgeSections::List(sections));
            self.end(area);
        }
    }

    /// Light work for block changes in the centre chunk (`blocksChangedInChunk`, run by
    /// `ChunkTasks.runTasks`): first the section emptiness changes (`changed_sections[i]` is
    /// the new "only air" value of world section `i`, `None` = unchanged), then the changed
    /// positions, in the order given (the order of Paper's pending set, D33). Positions must
    /// lie in the centre chunk. Nothing happens when both are empty.
    pub fn blocks_changed_in_chunk<T: LightTable + ?Sized>(
        &mut self,
        area: &mut LightArea,
        table: &T,
        positions: &[BlockPos],
        mut changed_sections: Option<&mut [Option<bool>]>,
    ) {
        if positions.is_empty() && changed_sections.is_none() {
            return;
        }
        for kind in Self::kinds(area.has_skylight) {
            if !self.begin(area, kind, true, false) {
                continue;
            }
            if !self.present_at(self.center.x, self.center.z) {
                self.end(area);
                continue;
            }
            if let Some(changes) = changed_sections.as_deref_mut() {
                self.handle_empty_section_changes(changes, false);
            }
            if !positions.is_empty() {
                match kind {
                    LightKind::Sky => self.sky_propagate_block_changes(table, positions),
                    LightKind::Block => self.block_propagate_block_changes(table, positions),
                }
            }
            self.end(area);
        }
    }

    fn kinds(sky: bool) -> impl Iterator<Item = LightKind> {
        [LightKind::Sky, LightKind::Block]
            .into_iter()
            .filter(move |kind| sky || *kind == LightKind::Block)
    }

    /// `getEmptySectionsForChunk` of the centre chunk.
    fn empty_sections(area: &LightArea) -> Vec<Option<bool>> {
        area.get(area.center).map_or_else(Vec::new, |chunk| {
            chunk
                .sections
                .iter()
                .map(|section| Some(section.is_empty()))
                .collect()
        })
    }

    // ---------------------------------------------------------------------------------------
    // Working set (setupCaches / updateVisible / destroyCaches).
    // ---------------------------------------------------------------------------------------

    /// Moves the area's data for one light kind into the caches. `radius2` also loads the
    /// emptiness maps of the outer ring; `fresh_center` replaces the centre's nibbles with
    /// all-`Null` ones (`light`). Returns false when the centre is missing and nothing was
    /// set up.
    pub(super) fn begin(
        &mut self,
        area: &mut LightArea,
        kind: LightKind,
        radius2: bool,
        fresh_center: bool,
    ) -> bool {
        if area.slots[12].is_none() {
            return false;
        }
        self.kind = kind;
        self.center = area.center;
        self.section_count = area.section_count;
        self.min_section = area.min_section;
        self.max_section = area.min_section + area.section_count as i32 - 1;
        self.min_light = self.min_section - 1;
        self.max_light = self.max_section + 1;

        // setupEncodeOffset: the centre block of the centre chunk encodes as x = z = 31.
        let center_x = self.center.x * 16 + 7;
        let center_z = self.center.z * 16 + 7;
        self.encode_offset = [31 - center_x, -(self.min_light - 1) << 4, 31 - center_z];
        self.coordinate_offset =
            self.encode_offset[0] + (self.encode_offset[2] << 6) + (self.encode_offset[1] << 12);
        let chunk_offset_x = 2 - self.center.x;
        let chunk_offset_z = 2 - self.center.z;
        self.chunk_offset_y = -(self.min_light - 1);
        self.chunk_index_offset = chunk_offset_x + 5 * chunk_offset_z;
        self.section_index_offset = self.chunk_index_offset + 25 * self.chunk_offset_y;

        let rows = area.section_count + 4;
        self.sections.clear();
        self.sections.resize(25 * rows, None);
        self.nibble_cache.clear();
        self.nibble_cache.resize(25 * rows, None);
        self.arena.clear();
        self.present = [false; 25];
        self.emptiness_taken = [false; 25];
        self.null_checked.clear();
        self.null_checked.resize(area.section_count + 2, false);

        let light_sections = area.section_count + 2;
        for slot in 0..25 {
            let (dx, dz) = ((slot % 5) as i32 - 2, (slot / 5) as i32 - 2);
            let two = dx.abs().max(dz.abs()) == 2;
            if two && !radius2 {
                continue;
            }
            let Some(chunk) = area.slots[slot].as_mut() else {
                continue;
            };
            self.present[slot] = true;
            let map = chunk.light.take_emptiness(kind);
            self.emptiness[slot] = map.filter(|map| map.len() == area.section_count);
            self.emptiness_taken[slot] = true;
            if two {
                continue;
            }
            let taken = chunk.light.take_nibbles(kind);
            let fresh = fresh_center && slot == 12;
            // Fresh nibbles start `Null`; the ones they replace are the originals.
            let (nibbles, mut replaced) = if fresh || taken.len() != light_sections {
                (vec![LightNibble::Null; light_sections], Some(taken))
            } else {
                (taken, None)
            };
            let (cx, cz) = (self.center.x + dx, self.center.z + dz);
            for (index, nibble) in nibbles.into_iter().enumerate() {
                let cy = self.min_light + index as i32;
                let Some(cache) = self.section_index(cx, cy, cz) else {
                    continue;
                };
                let start = if fresh { 0 } else { nibble.state_id() };
                let original = replaced
                    .as_mut()
                    .map(|old| old.get_mut(index).map_or(LightNibble::Null, std::mem::take));
                self.nibble_cache[cache] = Some(self.arena.len());
                self.arena.push(Slot {
                    nibble,
                    start,
                    written: false,
                    original,
                    home: Some((slot, index)),
                });
                if (self.min_section..=self.max_section).contains(&cy) {
                    self.sections[cache] = chunk
                        .sections
                        .get((cy - self.min_section) as usize)
                        .cloned();
                }
            }
        }
        true
    }

    /// Reports changed sections (`updateVisible`), moves the light back into the area with the
    /// originals of the nibbles that changed, and clears the caches (`destroyCaches`).
    pub(super) fn end(&mut self, area: &mut LightArea) {
        let kind = self.kind;
        for (index, entry) in self.nibble_cache.iter().enumerate() {
            let Some(arena) = *entry else {
                continue;
            };
            if !self.arena[arena].dirty() {
                continue;
            }
            let slot = index % 25;
            let row = (index / 25) as i32;
            let light_index = row - self.chunk_offset_y - self.min_light;
            if let (Some(chunk), Ok(light_index)) =
                (area.slots[slot].as_mut(), usize::try_from(light_index))
            {
                chunk.changed_mut(kind).insert(light_index);
            }
        }

        let light_sections = self.section_count + 2;
        let mut returned: Vec<Option<Vec<LightNibble>>> = (0..25).map(|_| None).collect();
        for entry in self.arena.drain(..) {
            let Some((slot, index)) = entry.home else {
                continue;
            };
            if let (Some(original), Some(chunk)) = (entry.original, area.slots[slot].as_mut()) {
                chunk.record_original(kind, index, original);
            }
            let nibbles =
                returned[slot].get_or_insert_with(|| vec![LightNibble::Null; light_sections]);
            nibbles[index] = entry.nibble;
        }
        for (slot, nibbles) in returned.into_iter().enumerate() {
            if let (Some(nibbles), Some(chunk)) = (nibbles, area.slots[slot].as_mut()) {
                chunk.light.put_nibbles(kind, nibbles);
            }
        }
        for slot in 0..25 {
            if self.emptiness_taken[slot]
                && let Some(chunk) = area.slots[slot].as_mut()
            {
                chunk.light.put_emptiness(kind, self.emptiness[slot].take());
            }
            self.emptiness[slot] = None;
        }
        self.sections.clear();
        self.nibble_cache.clear();
        self.increase.clear();
        self.decrease.clear();
    }

    // ---------------------------------------------------------------------------------------
    // Cache access.
    // ---------------------------------------------------------------------------------------

    /// Cache index of chunk section `(cx, cy, cz)` (absolute chunk coordinates).
    #[inline]
    pub(super) fn section_index(&self, cx: i32, cy: i32, cz: i32) -> Option<usize> {
        let index = cx + 5 * cz + 25 * cy + self.section_index_offset;
        usize::try_from(index)
            .ok()
            .filter(|&index| index < self.nibble_cache.len())
    }

    /// Cache index of the section holding block `(x, y, z)`.
    #[inline]
    pub(super) fn section_index_of(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        self.section_index(x >> 4, y >> 4, z >> 4)
    }

    /// Index of `(x, y, z)` inside its section: `x | z << 4 | y << 8`.
    #[inline]
    pub(super) fn local(x: i32, y: i32, z: i32) -> usize {
        ((x & 15) | ((z & 15) << 4) | ((y & 15) << 8)) as usize
    }

    /// 5×5 index of chunk `(cx, cz)`.
    #[inline]
    pub(super) fn chunk_index(&self, cx: i32, cz: i32) -> Option<usize> {
        usize::try_from(cx + 5 * cz + self.chunk_index_offset)
            .ok()
            .filter(|&index| index < 25)
    }

    /// Whether chunk `(cx, cz)` is in the working set (`getChunkInCache != null`).
    pub(super) fn present_at(&self, cx: i32, cz: i32) -> bool {
        self.chunk_index(cx, cz)
            .is_some_and(|index| self.present[index])
    }

    /// The emptiness map of chunk `(cx, cz)`.
    pub(super) fn emptiness_of(&self, cx: i32, cz: i32) -> Option<&[bool]> {
        self.emptiness[self.chunk_index(cx, cz)?].as_deref()
    }

    /// The nibble of chunk section `(cx, cy, cz)` (`getNibbleFromCache`), as an arena index.
    #[inline]
    pub(super) fn nibble(&self, cx: i32, cy: i32, cz: i32) -> Option<usize> {
        self.nibble_cache[self.section_index(cx, cy, cz)?]
    }

    /// The section of chunk section `(cx, cy, cz)` (`getChunkSection`).
    pub(super) fn section(&self, cx: i32, cy: i32, cz: i32) -> Option<&Section> {
        self.sections[self.section_index(cx, cy, cz)?].as_deref()
    }

    /// Whether a section is missing or has only air.
    pub(super) fn section_empty(&self, cx: i32, cy: i32, cz: i32) -> bool {
        self.section(cx, cy, cz).is_none_or(Section::is_empty)
    }

    /// Adds a nibble that only lives in the cache (sky `checkNullSection`).
    pub(super) fn add_temporary(&mut self, cache: usize, nibble: LightNibble) -> usize {
        let index = self.arena.len();
        self.arena.push(Slot {
            start: nibble.state_id(),
            nibble,
            written: false,
            original: None,
            home: None,
        });
        self.nibble_cache[cache] = Some(index);
        index
    }

    /// Level stored in an arena nibble.
    #[inline]
    pub(super) fn level_in(&self, arena: usize, local: usize) -> u8 {
        self.arena[arena].nibble.level(local)
    }

    /// Writes a level into an arena nibble (`SWMRNibbleArray.set`).
    #[inline]
    pub(super) fn write(&mut self, arena: usize, local: usize, level: u8) {
        let slot = &mut self.arena[arena];
        slot.keep_original();
        slot.nibble.set_level(local, level);
        slot.written = true;
    }

    /// Changes the state of an arena nibble (`setNonNull`, `setNull`, `setHidden`), never its
    /// levels.
    pub(super) fn modify(&mut self, arena: usize, change: fn(&mut LightNibble)) {
        let slot = &mut self.arena[arena];
        if slot.original.is_none() {
            // Most calls change nothing: try the change on the state alone before copying the
            // levels.
            let mut probe = match &slot.nibble {
                LightNibble::Init(_) => LightNibble::Init(LightLayer::filled(0)),
                LightNibble::Hidden(_) => LightNibble::Hidden(LightLayer::filled(0)),
                other => other.clone(),
            };
            change(&mut probe);
            if probe.state_id() != slot.nibble.state_id() {
                slot.keep_original();
            }
        }
        change(&mut slot.nibble);
    }

    /// Changes an arena nibble's data (`setFull`, `extrudeLower`), which marks it dirty.
    pub(super) fn rewrite(&mut self, arena: usize, change: impl FnOnce(&mut LightNibble)) {
        let slot = &mut self.arena[arena];
        slot.keep_original();
        change(&mut slot.nibble);
        slot.written = true;
    }

    /// Forgets that an arena nibble changed (it was published without a notification). Its
    /// original is kept: the change still counts for persistence.
    pub(super) fn publish_silently(&mut self, arena: usize) {
        let slot = &mut self.arena[arena];
        slot.start = slot.nibble.state_id();
        slot.written = false;
    }

    /// `getLightLevel(x, y, z)`: 0 without a nibble.
    #[inline]
    pub(super) fn level_at(&self, x: i32, y: i32, z: i32) -> u8 {
        self.section_index_of(x, y, z)
            .and_then(|cache| self.nibble_cache[cache])
            .map_or(0, |arena| self.level_in(arena, Self::local(x, y, z)))
    }

    /// `setLightLevel(x, y, z)`: dropped without a nibble.
    #[inline]
    pub(super) fn set_level_at(&mut self, x: i32, y: i32, z: i32, level: u8) {
        if let Some(arena) = self
            .section_index_of(x, y, z)
            .and_then(|cache| self.nibble_cache[cache])
        {
            self.write(arena, Self::local(x, y, z), level);
        }
    }

    /// Block state at a cache index and local index; air for missing or empty sections.
    #[inline]
    pub(super) fn state_in(&self, cache: usize, local: usize) -> u16 {
        match self.sections[cache].as_deref() {
            Some(section) if !section.is_empty() => {
                u16::try_from(section.blocks().get(local)).unwrap_or_default()
            }
            _ => 0,
        }
    }

    /// Block state at world coordinates (`getBlockState`); air outside the working set.
    #[inline]
    pub(super) fn state_at(&self, x: i32, y: i32, z: i32) -> u16 {
        self.section_index_of(x, y, z)
            .map_or(0, |cache| self.state_in(cache, Self::local(x, y, z)))
    }

    // ---------------------------------------------------------------------------------------
    // Queue encoding.
    // ---------------------------------------------------------------------------------------

    /// The coordinate bits of a queue entry.
    #[inline]
    pub(super) fn encode(&self, x: i32, y: i32, z: i32) -> u64 {
        (i64::from(x + (z << 6) + (y << 12) + self.coordinate_offset) as u64) & COORDINATE_MASK
    }

    /// The world coordinates of a queue entry.
    #[inline]
    pub(super) fn decode(&self, entry: u64) -> (i32, i32, i32) {
        let value = entry as i32;
        (
            (value & 63) - self.encode_offset[0],
            ((value >> 12) & 0xFFFF) - self.encode_offset[1],
            ((value >> 6) & 63) - self.encode_offset[2],
        )
    }

    // ---------------------------------------------------------------------------------------
    // Propagation (performLightIncrease / performLightDecrease).
    // ---------------------------------------------------------------------------------------

    /// The state at a position when it is conditionally opaque.
    fn sided_state<T: LightTable + ?Sized>(
        &self,
        table: &T,
        sided: bool,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<u16> {
        if !sided {
            return None;
        }
        let state = self.state_at(x, y, z);
        table.props(state).conditionally_opaque.then_some(state)
    }

    /// Runs the increase queue to completion.
    pub(super) fn perform_light_increase<T: LightTable + ?Sized>(&mut self, table: &T) {
        let mut read = 0;
        while read < self.increase.len() {
            let entry = self.increase[read];
            read += 1;
            let (x, y, z) = self.decode(entry);
            let level = queue::level(entry);

            if entry & FLAG_RECHECK_LEVEL != 0 {
                if self.level_at(x, y, z) != level {
                    continue;
                }
            } else if entry & FLAG_WRITE_LEVEL != 0 {
                self.set_level_at(x, y, z, level);
            }

            let from = self.sided_state(table, entry & FLAG_SIDED != 0, x, y, z);
            for direction in queue::iter(queue::directions(entry)) {
                let from_face = match from {
                    Some(state) => {
                        let face = table.face(state, direction);
                        if face.is_full() {
                            continue;
                        }
                        face
                    }
                    None => FaceMask::EMPTY,
                };
                let [dx, dy, dz] = direction.offset();
                let (ox, oy, oz) = (x + dx, y + dy, z + dz);
                let Some(cache) = self.section_index_of(ox, oy, oz) else {
                    continue;
                };
                let Some(arena) = self.nibble_cache[cache] else {
                    continue;
                };
                let local = Self::local(ox, oy, oz);
                let current = self.level_in(arena, local);
                if i32::from(current) >= i32::from(level) - 1 {
                    continue;
                }
                let state = self.state_in(cache, local);
                let props = table.props(state);
                let mut flags = 0;
                if props.conditionally_opaque {
                    if faces_occlude(from_face, table.face(state, direction.opposite())) {
                        continue;
                    }
                    flags = FLAG_SIDED;
                }
                let target = i32::from(level) - i32::from(props.dampening.max(1));
                if target <= i32::from(current) {
                    continue;
                }
                self.write(arena, local, target as u8);
                if target > 1 {
                    let next = self.encode(ox, oy, oz)
                        | payload(target as u8, all_but_opposite(direction))
                        | flags;
                    self.increase.push(next);
                }
            }
        }
        self.increase.clear();
    }

    /// Runs the decrease queue to completion, then the increase queue (which repaints the
    /// cleared area from everything bordering it).
    pub(super) fn perform_light_decrease<T: LightTable + ?Sized>(&mut self, table: &T) {
        let emitted_mask = match self.kind {
            LightKind::Sky => 0,
            LightKind::Block => 0xF,
        };
        let mut read = 0;
        while read < self.decrease.len() {
            let entry = self.decrease[read];
            read += 1;
            let (x, y, z) = self.decode(entry);
            let level = queue::level(entry);

            let from = self.sided_state(table, entry & FLAG_SIDED != 0, x, y, z);
            for direction in queue::iter(queue::directions(entry)) {
                let from_face = match from {
                    Some(state) => {
                        let face = table.face(state, direction);
                        if face.is_full() {
                            continue;
                        }
                        face
                    }
                    None => FaceMask::EMPTY,
                };
                let [dx, dy, dz] = direction.offset();
                let (ox, oy, oz) = (x + dx, y + dy, z + dz);
                let Some(cache) = self.section_index_of(ox, oy, oz) else {
                    continue;
                };
                let Some(arena) = self.nibble_cache[cache] else {
                    continue;
                };
                let local = Self::local(ox, oy, oz);
                let current = self.level_in(arena, local);
                if current == 0 {
                    continue;
                }
                let state = self.state_in(cache, local);
                let props = table.props(state);
                let mut flags = 0;
                if props.conditionally_opaque {
                    if faces_occlude(from_face, table.face(state, direction.opposite())) {
                        continue;
                    }
                    flags = FLAG_SIDED;
                }
                let target = (i32::from(level) - i32::from(props.dampening.max(1))).max(0);
                let position = self.encode(ox, oy, oz);
                if i32::from(current) > target {
                    // Lit by something else: repaint from here.
                    self.increase.push(
                        position
                            | payload(current, queue::ALL_DIRECTIONS)
                            | FLAG_RECHECK_LEVEL
                            | flags,
                    );
                    continue;
                }
                let emitted = props.emission & emitted_mask;
                if emitted != 0 {
                    // Re-propagate a source the decrease clobbers.
                    self.increase.push(
                        position
                            | payload(emitted, queue::ALL_DIRECTIONS)
                            | flags
                            | FLAG_WRITE_LEVEL,
                    );
                }
                self.write(arena, local, 0);
                if target > 0 {
                    self.decrease.push(
                        position | payload(target as u8, all_but_opposite(direction)) | flags,
                    );
                }
            }
        }
        self.decrease.clear();
        self.perform_light_increase(table);
    }

    // ---------------------------------------------------------------------------------------
    // Kind dispatch (the abstract methods of StarLightEngine).
    // ---------------------------------------------------------------------------------------

    /// `checkBlock`.
    pub(super) fn check_block<T: LightTable + ?Sized>(
        &mut self,
        table: &T,
        x: i32,
        y: i32,
        z: i32,
    ) {
        match self.kind {
            LightKind::Sky => self.sky_check_block(x, y, z),
            LightKind::Block => self.block_check_block(table, x, y, z),
        }
    }

    /// `calculateLightValue`.
    pub(super) fn calculate_light_value<T: LightTable + ?Sized>(
        &self,
        table: &T,
        x: i32,
        y: i32,
        z: i32,
        expect: u8,
    ) -> u8 {
        match self.kind {
            LightKind::Sky => self.sky_calculate_light_value(table, x, y, z, expect),
            LightKind::Block => self.block_calculate_light_value(table, x, y, z, expect),
        }
    }

    /// `lightChunk`.
    pub(super) fn light_chunk_kind<T: LightTable + ?Sized>(
        &mut self,
        table: &T,
        edge_checks: bool,
    ) {
        match self.kind {
            LightKind::Sky => self.sky_light_chunk(table, edge_checks),
            LightKind::Block => self.block_light_chunk(table, edge_checks),
        }
    }
}

/// Which light sections an edge check covers.
pub(super) enum EdgeSections<'a> {
    /// `from..=to`, checked from the top down.
    Range(i32, i32),
    /// The given sections, in order.
    List(&'a [i32]),
}
