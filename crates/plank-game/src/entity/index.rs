//! The spatial index (M10 design D6): per chunk, per section, an insertion-ordered list with
//! order-preserving removal, and Moonrise's query order.
//!
//! Queries iterate the candidate chunks from `(floor(minX) − 2) >> 4` to
//! `(floor(maxX) + 2) >> 4` (same for Z) by 32 × 32-chunk region (Z, then X), then chunk Z,
//! then chunk X, only chunks at FULL or later ([`Visibility::Tracked`] or
//! [`Visibility::Ticking`]); sections from `floor(minY − 4) >> 4` to `floor(maxY) >> 4`
//! ascending, clamped to the level's sections; insertion order inside a section. The exact box
//! test and the predicate are the store's ([`super::store::EntityStore::query`]). Players are
//! in the index as proxy entries ([`IndexEntry::Player`]).
//!
//! Every chunk also keeps a chunk-wide insertion-ordered list (Moonrise's `allEntities`): a
//! change of the chunk's level walks it, so the entities of a chunk that becomes entity
//! ticking join the tick list in that order (D7). An entry that changes section (inside its
//! chunk or into another) leaves both lists of the old place and is appended to both lists of
//! the new one, as Moonrise's move does.
//!
//! Entities outside the level's height are filed in its lowest or highest section, like
//! Moonrise's clamped section index.
//!
//! # Chunk levels
//!
//! The level of a chunk ([`Visibility`]) comes from the application, which pushes every change
//! ([`EntityIndex::set_chunk_level`]). Until the first push, the index is in *pull* mode: a
//! chunk it has not been told about counts as [`Visibility::Ticking`], and the entity phase
//! refreshes the levels of the chunks holding entries from the [`crate::world::BlockWorld`]
//! (the in-process [`crate::world::memory::MemoryWorld`] never pushes). Once a level has been
//! pushed, unknown chunks are [`Visibility::Hidden`] (no loaded slices).

use std::collections::BTreeMap;

use rustc_hash::FxHashMap;

use plank_data::shapes::Aabb;
use plank_types::{ChunkPos, Vec3};

/// One entry of the index (D6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum IndexEntry {
    /// A record of the store, by entity id.
    Entity(i32),
    /// A player proxy, by entity id.
    Player(i32),
}

impl IndexEntry {
    /// The entity id.
    pub const fn id(self) -> i32 {
        match self {
            Self::Entity(id) | Self::Player(id) => id,
        }
    }
}

/// The level of a chunk and the visibility of the entities in it (vanilla's `Visibility`,
/// Moonrise's chunk status), ordered from least to most visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Visibility {
    /// Not loaded: neither tracked nor ticked, not found by queries.
    Hidden,
    /// In a FULL chunk: sent to players and found by queries, not ticked.
    Tracked,
    /// In an entity-ticking chunk: tracked and ticked.
    Ticking,
}

impl Visibility {
    /// Whether queries see entities at this level (FULL or later).
    pub const fn is_loaded(self) -> bool {
        matches!(self, Self::Tracked | Self::Ticking)
    }
}

/// `log2` of Moonrise's region side, in chunks (32 × 32-chunk regions).
const REGION_SHIFT: i32 = 5;
/// The default lowest section (the overworld's −64).
const DEFAULT_MIN_SECTION: i32 = -4;
/// The default highest section (the overworld's 319).
const DEFAULT_MAX_SECTION: i32 = 19;

/// The entries of one chunk.
#[derive(Debug, Clone, Default)]
struct ChunkSlices {
    /// The level pushed or pulled for the chunk; `None` while it is unknown.
    level: Option<Visibility>,
    /// Every entry of the chunk in insertion order (`allEntities`).
    all: Vec<IndexEntry>,
    /// Per section Y, in insertion order.
    sections: BTreeMap<i32, Vec<IndexEntry>>,
    /// How many entries of each kind the chunk holds (a handful of kinds): a query that
    /// accepts none of them skips the chunk (Moonrise's per-class lists).
    kinds: Vec<(Kind, u32)>,
}

impl ChunkSlices {
    fn is_empty(&self) -> bool {
        self.all.is_empty()
    }
}

/// The kind of an entry for chunk skipping: its entity type id and whether it is a player
/// proxy ([`UNKNOWN_KIND`] when it was filed without one).
pub type Kind = (i32, bool);

/// The kind of an entry filed with [`EntityIndex::insert`]: every typed query visits it.
pub const UNKNOWN_KIND: Kind = (i32::MIN, false);

/// Where an entry is filed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
    chunk: ChunkPos,
    section: i32,
    kind: Kind,
}

/// What a move did to an entry ([`EntityIndex::moved`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    /// The chunk before the move.
    pub from_chunk: ChunkPos,
    /// The chunk after the move.
    pub to_chunk: ChunkPos,
    /// The visibility before the move.
    pub from: Visibility,
    /// The visibility after the move.
    pub to: Visibility,
}

/// The spatial index; see the module documentation.
#[derive(Debug, Clone)]
pub struct EntityIndex {
    chunks: FxHashMap<ChunkPos, ChunkSlices>,
    places: FxHashMap<IndexEntry, Place>,
    /// Whether the application pushes chunk levels (see the module documentation).
    pushed: bool,
    min_section: i32,
    max_section: i32,
}

impl Default for EntityIndex {
    fn default() -> Self {
        Self {
            chunks: FxHashMap::default(),
            places: FxHashMap::default(),
            pushed: false,
            min_section: DEFAULT_MIN_SECTION,
            max_section: DEFAULT_MAX_SECTION,
        }
    }
}

impl EntityIndex {
    /// An empty index.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends `entry` at `pos` (its section's list end). An entry already filed is removed
    /// first.
    pub fn insert(&mut self, entry: IndexEntry, pos: Vec3) {
        self.insert_kind(entry, pos, UNKNOWN_KIND);
    }

    /// [`EntityIndex::insert`] with the entry's kind, which typed queries
    /// ([`EntityIndex::for_each_candidate_in`]) use to skip chunks.
    pub fn insert_kind(&mut self, entry: IndexEntry, pos: Vec3, kind: Kind) {
        self.remove(entry);
        let place = self.place_of(pos, kind);
        self.file(entry, place);
    }

    /// Removes `entry`, keeping the order of the others.
    pub fn remove(&mut self, entry: IndexEntry) {
        if let Some(place) = self.places.remove(&entry) {
            self.unfile(entry, place);
        }
    }

    /// `entry` moved to `pos`: re-filed at the end of its new section's list (and of its new
    /// chunk's list) when the section changed. `None` when the entry is not filed.
    pub fn moved(&mut self, entry: IndexEntry, pos: Vec3) -> Option<Moved> {
        let old = *self.places.get(&entry)?;
        let new = self.place_of(pos, old.kind);
        let from = self.chunk_level(old.chunk);
        if old != new {
            self.places.remove(&entry);
            self.unfile(entry, old);
            self.file(entry, new);
        }
        Some(Moved {
            from_chunk: old.chunk,
            to_chunk: new.chunk,
            from,
            to: self.chunk_level(new.chunk),
        })
    }

    /// Whether `entry` is indexed.
    pub fn contains(&self, entry: IndexEntry) -> bool {
        self.places.contains_key(&entry)
    }

    /// The chunk `entry` is filed in.
    pub fn chunk_of(&self, entry: IndexEntry) -> Option<ChunkPos> {
        self.places.get(&entry).map(|place| place.chunk)
    }

    /// The visibility of `entry`: its chunk's level.
    pub fn visibility(&self, entry: IndexEntry) -> Option<Visibility> {
        self.chunk_of(entry).map(|chunk| self.chunk_level(chunk))
    }

    /// The level of the chunk at `chunk` (see the module documentation for unknown chunks).
    pub fn chunk_level(&self, chunk: ChunkPos) -> Visibility {
        self.chunks
            .get(&chunk)
            .and_then(|slices| slices.level)
            .unwrap_or(if self.pushed {
                Visibility::Hidden
            } else {
                Visibility::Ticking
            })
    }

    /// Sets the level of the chunk at `chunk` (pushed by the application; the first push ends
    /// pull mode) and returns the level the chunk had and its entries in its chunk-wide
    /// insertion order.
    pub fn set_chunk_level(
        &mut self,
        chunk: ChunkPos,
        level: Visibility,
    ) -> (Visibility, Vec<IndexEntry>) {
        let old = self.chunk_level(chunk);
        self.pushed = true;
        self.store_level(chunk, level);
        (old, self.entries_in_chunk(chunk))
    }

    /// Sets the level of the chunk at `chunk` without ending pull mode (the entity phase's
    /// refresh from the world) and returns what [`EntityIndex::set_chunk_level`] does.
    pub fn pull_chunk_level(
        &mut self,
        chunk: ChunkPos,
        level: Visibility,
    ) -> (Visibility, Vec<IndexEntry>) {
        let old = self.chunk_level(chunk);
        self.store_level(chunk, level);
        (old, self.entries_in_chunk(chunk))
    }

    /// Whether the application pushes chunk levels (pull mode is over).
    pub const fn levels_pushed(&self) -> bool {
        self.pushed
    }

    /// Whether a level was pushed or pulled for the chunk at `chunk` (it is not counted with
    /// the default of unknown chunks).
    pub fn level_known(&self, chunk: ChunkPos) -> bool {
        self.chunks
            .get(&chunk)
            .is_some_and(|slices| slices.level.is_some())
    }

    /// The chunks holding at least one entry, in chunk order.
    pub fn occupied_chunks(&self) -> Vec<ChunkPos> {
        let mut chunks: Vec<ChunkPos> = self
            .chunks
            .iter()
            .filter(|(_, slices)| !slices.is_empty())
            .map(|(pos, _)| *pos)
            .collect();
        chunks.sort_unstable();
        chunks
    }

    /// The entries of the chunk at `chunk`, in its chunk-wide insertion order.
    pub fn entries_in_chunk(&self, chunk: ChunkPos) -> Vec<IndexEntry> {
        self.chunks
            .get(&chunk)
            .map_or_else(Vec::new, |slices| slices.all.clone())
    }

    /// The entries of one section of a chunk, in insertion order.
    pub fn entries_in_section(&self, chunk: ChunkPos, section: i32) -> &[IndexEntry] {
        self.chunks
            .get(&chunk)
            .and_then(|slices| slices.sections.get(&section))
            .map_or(&[], Vec::as_slice)
    }

    /// Sets the level's height (`min_y`, `height` in blocks); entries outside it are filed in
    /// its edge sections. Re-files every entry (in its chunk's insertion order) when the range
    /// changes.
    pub fn set_height(&mut self, min_y: i32, height: i32) {
        let min_section = min_y >> 4;
        let max_section = ((min_y + height - 1) >> 4).max(min_section);
        if (min_section, max_section) == (self.min_section, self.max_section) {
            return;
        }
        self.min_section = min_section;
        self.max_section = max_section;
        for slices in self.chunks.values_mut() {
            let mut sections: BTreeMap<i32, Vec<IndexEntry>> = BTreeMap::new();
            for entry in &slices.all {
                if let Some(place) = self.places.get_mut(entry) {
                    place.section = place.section.clamp(min_section, max_section);
                    sections.entry(place.section).or_default().push(*entry);
                }
            }
            slices.sections = sections;
        }
    }

    /// The candidates of a query over `aabb` in Moonrise's order (see the module
    /// documentation), before the exact box test.
    pub fn candidates(&self, aabb: &Aabb) -> Vec<IndexEntry> {
        let mut out = Vec::new();
        self.for_each_candidate(aabb, |entry| out.push(entry));
        out
    }

    /// Visits the candidates of [`EntityIndex::candidates`] in the same order, without
    /// collecting them.
    pub fn for_each_candidate(&self, aabb: &Aabb, visit: impl FnMut(IndexEntry)) {
        self.for_each_candidate_in(aabb, |_| true, visit);
    }

    /// [`EntityIndex::for_each_candidate`] skipping the chunks for which `accepts` answers
    /// `false` given the kinds (with counts) of their entries. Skipping a chunk only leaves out
    /// entries the caller would reject: the order of the others is unchanged.
    pub fn for_each_candidate_in(
        &self,
        aabb: &Aabb,
        mut accepts: impl FnMut(&[(Kind, u32)]) -> bool,
        mut visit: impl FnMut(IndexEntry),
    ) {
        let min_cx = (floor(aabb[0]) - 2) >> 4;
        let max_cx = (floor(aabb[3]) + 2) >> 4;
        let min_cz = (floor(aabb[2]) - 2) >> 4;
        let max_cz = (floor(aabb[5]) + 2) >> 4;
        let min_section = (floor(aabb[1] - 4.0) >> 4).max(self.min_section);
        let max_section = (floor(aabb[4]) >> 4).min(self.max_section);
        if min_cx > max_cx || min_cz > max_cz || min_section > max_section {
            return;
        }
        let mask = (1 << REGION_SHIFT) - 1;
        let (min_rx, max_rx) = (min_cx >> REGION_SHIFT, max_cx >> REGION_SHIFT);
        let (min_rz, max_rz) = (min_cz >> REGION_SHIFT, max_cz >> REGION_SHIFT);
        for rz in min_rz..=max_rz {
            let lo_z = if rz == min_rz { min_cz & mask } else { 0 };
            let hi_z = if rz == max_rz { max_cz & mask } else { mask };
            for rx in min_rx..=max_rx {
                let lo_x = if rx == min_rx { min_cx & mask } else { 0 };
                let hi_x = if rx == max_rx { max_cx & mask } else { mask };
                for z in lo_z..=hi_z {
                    for x in lo_x..=hi_x {
                        let chunk =
                            ChunkPos::new((rx << REGION_SHIFT) | x, (rz << REGION_SHIFT) | z);
                        self.chunk_candidates(
                            chunk,
                            min_section,
                            max_section,
                            &mut accepts,
                            &mut visit,
                        );
                    }
                }
            }
        }
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.places.len()
    }

    /// Whether the index is empty.
    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }

    fn chunk_candidates(
        &self,
        chunk: ChunkPos,
        min_section: i32,
        max_section: i32,
        accepts: &mut impl FnMut(&[(Kind, u32)]) -> bool,
        visit: &mut impl FnMut(IndexEntry),
    ) {
        let Some(slices) = self.chunks.get(&chunk) else {
            return;
        };
        if slices.is_empty() || !self.chunk_level(chunk).is_loaded() || !accepts(&slices.kinds) {
            return;
        }
        for entries in slices
            .sections
            .range(min_section..=max_section)
            .map(|(_, e)| e)
        {
            for entry in entries {
                visit(*entry);
            }
        }
    }

    fn place_of(&self, pos: Vec3, kind: Kind) -> Place {
        Place {
            kind,
            chunk: ChunkPos::new(floor(pos.x) >> 4, floor(pos.z) >> 4),
            section: (floor(pos.y) >> 4).clamp(self.min_section, self.max_section),
        }
    }

    fn file(&mut self, entry: IndexEntry, place: Place) {
        let slices = self.chunks.entry(place.chunk).or_default();
        slices.all.push(entry);
        match slices
            .kinds
            .iter_mut()
            .find(|(kind, _)| *kind == place.kind)
        {
            Some((_, count)) => *count += 1,
            None => slices.kinds.push((place.kind, 1)),
        }
        slices
            .sections
            .entry(place.section)
            .or_default()
            .push(entry);
        self.places.insert(entry, place);
    }

    fn unfile(&mut self, entry: IndexEntry, place: Place) {
        let pushed = self.pushed;
        let Some(slices) = self.chunks.get_mut(&place.chunk) else {
            return;
        };
        if let Some(i) = slices.all.iter().position(|e| *e == entry) {
            slices.all.remove(i);
            if let Some(i) = slices
                .kinds
                .iter()
                .position(|(kind, _)| *kind == place.kind)
            {
                slices.kinds[i].1 -= 1;
                if slices.kinds[i].1 == 0 {
                    slices.kinds.swap_remove(i);
                }
            }
        }
        if let Some(list) = slices.sections.get_mut(&place.section) {
            if let Some(i) = list.iter().position(|e| *e == entry) {
                list.remove(i);
            }
            if list.is_empty() {
                slices.sections.remove(&place.section);
            }
        }
        // A pulled level is refreshed every phase; a pushed one is kept while the chunk is
        // loaded.
        let keep_level = pushed && slices.level.is_some_and(Visibility::is_loaded);
        if slices.is_empty() && !keep_level {
            self.chunks.remove(&place.chunk);
        }
    }

    fn store_level(&mut self, chunk: ChunkPos, level: Visibility) {
        let slices = self.chunks.entry(chunk).or_default();
        slices.level = Some(level);
        let drop_empty = !self.pushed || level == Visibility::Hidden;
        if slices.is_empty() && drop_empty {
            self.chunks.remove(&chunk);
        }
    }
}

/// `Mth.floor` for a coordinate.
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Java's Mth.floor"
)]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}
