//! Points of interest: the type registry, the per-section records with their tickets, the
//! manager and its queries, and the village distance index (M11e PO, from M11e SK-W).
//!
//! [`PoiKind`] is the `minecraft:point_of_interest_type` registry with the numbers every point
//! of interest carries in `PoiTypes.java`: the maximum number of tickets (how many entities may
//! claim it at once), the valid search range, the village types and the block states that
//! create each type.
//!
//! [`PoiSection`] is vanilla's section: at most one [`PoiRecord`] per block position of a
//! 16×16×16 section, indexed by type. A record owns its `free_tickets`, starting at the type's
//! capacity; taking a ticket decrements it, releasing one increments it, and neither can leave
//! `0..=capacity` (vanilla's `PoiRecord.acquireTicket`/`releaseTicket`). A section is *valid*
//! when its records are known to match its blocks; an invalid one is rebuilt from the blocks by
//! [`PoiSection::refresh`], which keeps the old record (and its tickets) at every position that
//! still holds a point of interest, exactly like vanilla.
//!
//! [`PoiManager`] is the per-level collection of loaded sections and reproduces Paper's POI
//! queries (`PoiAccess.findAnyPoiRecords`/`findNearestPoiRecord`): chunk rows by Z, chunks by
//! X inside a row, sections from the bottom, and within a section the type and record order of
//! Java's hash collections (`PositionSet` emulates `java.util.HashSet`). `find_closest`
//! queries return all records at the closest distance in that same scan order, which is what
//! Paper's BFS plus its order-restoring sort yields. [`PoiManager::get_random`] keeps
//! vanilla's shuffle (`Util.toShuffledList`), the behaviour the OR oracle captured, instead of
//! Paper's single-pick optimisation.
//!
//! [`PoiManager::sections_to_village`] is Paper's village distance: the Chebyshev distance in
//! sections from a queried section to the nearest loaded section holding an occupied village
//! point of interest, up to 6, and 7 beyond (vanilla's `DistanceTracker` stops at 5). It is
//! computed directly over the loaded centers instead of maintaining an incremental graph.
//!
//! [`PoiOccupancyHooks`] is the seam between the manager and the rest of the game: the manager
//! asks before it hands out a ticket and reports when one is taken or returned. The neutral
//! implementation allows every claim and reports nothing, so it neither changes the ticket
//! accounting nor draws from any random.

use std::sync::OnceLock;

use plank_types::{BlockPos, ChunkPos, SectionPos};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::entity::ai::brain::behaviors::villager_job::poi_releasable;
use crate::entity::mob::kinds::villager::PoiClaim;
use crate::loot::random::RandomSource;

/// One point-of-interest type, in `minecraft:point_of_interest_type` registry order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PoiKind {
    /// `minecraft:armorer` (a blast furnace).
    Armorer,
    /// `minecraft:butcher` (a smoker).
    Butcher,
    /// `minecraft:cartographer` (a cartography table).
    Cartographer,
    /// `minecraft:cleric` (a brewing stand).
    Cleric,
    /// `minecraft:farmer` (a composter).
    Farmer,
    /// `minecraft:fisherman` (a barrel).
    Fisherman,
    /// `minecraft:fletcher` (a fletching table).
    Fletcher,
    /// `minecraft:leatherworker` (any cauldron).
    Leatherworker,
    /// `minecraft:librarian` (a lectern).
    Librarian,
    /// `minecraft:mason` (a stonecutter).
    Mason,
    /// `minecraft:shepherd` (a loom).
    Shepherd,
    /// `minecraft:toolsmith` (a smithing table).
    Toolsmith,
    /// `minecraft:weaponsmith` (a grindstone).
    Weaponsmith,
    /// `minecraft:home` (a bed head).
    Home,
    /// `minecraft:meeting` (a bell).
    Meeting,
    /// `minecraft:beehive`.
    Beehive,
    /// `minecraft:bee_nest`.
    BeeNest,
    /// `minecraft:nether_portal`.
    NetherPortal,
    /// `minecraft:lodestone`.
    Lodestone,
    /// `minecraft:test_instance`.
    TestInstance,
    /// `minecraft:lightning_rod`.
    LightningRod,
}

impl PoiKind {
    /// Every type, in registry order.
    pub const ALL: [Self; 21] = [
        Self::Armorer,
        Self::Butcher,
        Self::Cartographer,
        Self::Cleric,
        Self::Farmer,
        Self::Fisherman,
        Self::Fletcher,
        Self::Leatherworker,
        Self::Librarian,
        Self::Mason,
        Self::Shepherd,
        Self::Toolsmith,
        Self::Weaponsmith,
        Self::Home,
        Self::Meeting,
        Self::Beehive,
        Self::BeeNest,
        Self::NetherPortal,
        Self::Lodestone,
        Self::TestInstance,
        Self::LightningRod,
    ];

    /// The type's registry name, e.g. `minecraft:home`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Armorer => "minecraft:armorer",
            Self::Butcher => "minecraft:butcher",
            Self::Cartographer => "minecraft:cartographer",
            Self::Cleric => "minecraft:cleric",
            Self::Farmer => "minecraft:farmer",
            Self::Fisherman => "minecraft:fisherman",
            Self::Fletcher => "minecraft:fletcher",
            Self::Leatherworker => "minecraft:leatherworker",
            Self::Librarian => "minecraft:librarian",
            Self::Mason => "minecraft:mason",
            Self::Shepherd => "minecraft:shepherd",
            Self::Toolsmith => "minecraft:toolsmith",
            Self::Weaponsmith => "minecraft:weaponsmith",
            Self::Home => "minecraft:home",
            Self::Meeting => "minecraft:meeting",
            Self::Beehive => "minecraft:beehive",
            Self::BeeNest => "minecraft:bee_nest",
            Self::NetherPortal => "minecraft:nether_portal",
            Self::Lodestone => "minecraft:lodestone",
            Self::TestInstance => "minecraft:test_instance",
            Self::LightningRod => "minecraft:lightning_rod",
        }
    }

    /// The type named `name` (`minecraft:` optional), `None` for an unknown name.
    pub fn from_name(name: &str) -> Option<Self> {
        let path = name.strip_prefix("minecraft:").unwrap_or(name);
        Some(match path {
            "armorer" => Self::Armorer,
            "butcher" => Self::Butcher,
            "cartographer" => Self::Cartographer,
            "cleric" => Self::Cleric,
            "farmer" => Self::Farmer,
            "fisherman" => Self::Fisherman,
            "fletcher" => Self::Fletcher,
            "leatherworker" => Self::Leatherworker,
            "librarian" => Self::Librarian,
            "mason" => Self::Mason,
            "shepherd" => Self::Shepherd,
            "toolsmith" => Self::Toolsmith,
            "weaponsmith" => Self::Weaponsmith,
            "home" => Self::Home,
            "meeting" => Self::Meeting,
            "beehive" => Self::Beehive,
            "bee_nest" => Self::BeeNest,
            "nether_portal" => Self::NetherPortal,
            "lodestone" => Self::Lodestone,
            "test_instance" => Self::TestInstance,
            "lightning_rod" => Self::LightningRod,
            _ => return None,
        })
    }

    /// `PoiType.maxTickets()`: how many entities may hold a ticket at once.
    pub const fn max_tickets(self) -> i32 {
        match self {
            // The meeting point is shared; every job site and the home are exclusive.
            Self::Meeting => 32,
            Self::Home => 1,
            _ => {
                if self.is_job_site() {
                    1
                } else {
                    0
                }
            }
        }
    }

    /// `PoiType.validRange()`: the distance from which the point is searched.
    pub const fn valid_range(self) -> i32 {
        match self {
            Self::Meeting => 6,
            _ => 1,
        }
    }

    /// Whether the type is an acquirable job site (`#minecraft:acquirable_job_site`).
    pub const fn is_job_site(self) -> bool {
        matches!(
            self,
            Self::Armorer
                | Self::Butcher
                | Self::Cartographer
                | Self::Cleric
                | Self::Farmer
                | Self::Fisherman
                | Self::Fletcher
                | Self::Leatherworker
                | Self::Librarian
                | Self::Mason
                | Self::Shepherd
                | Self::Toolsmith
                | Self::Weaponsmith
        )
    }

    /// Whether the type is a village point (`#minecraft:village`): every job site, the home
    /// and the meeting point.
    pub const fn is_village(self) -> bool {
        self.is_job_site() || matches!(self, Self::Home | Self::Meeting)
    }
}

/// The registry order index of every [`PoiKind`] (`PoiKind::ALL`).
const KINDS: usize = PoiKind::ALL.len();

impl PoiKind {
    /// The type's index in registry order (its position in [`PoiKind::ALL`]).
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The type of `state`, if its block state is a point of interest (`PoiTypes.forState`).
    ///
    /// Every state of a matching block is one, except beds: only the head half is a home.
    /// All copper lightning rods count, as the lightning rod point of interest (M11c1 L6).
    pub fn for_state(state: u16) -> Option<Self> {
        use plank_data::blocks::{block_of_state, property_of};
        let block = block_of_state(state)?;
        Some(match block.name {
            "minecraft:blast_furnace" => Self::Armorer,
            "minecraft:smoker" => Self::Butcher,
            "minecraft:cartography_table" => Self::Cartographer,
            "minecraft:brewing_stand" => Self::Cleric,
            "minecraft:composter" => Self::Farmer,
            "minecraft:barrel" => Self::Fisherman,
            "minecraft:fletching_table" => Self::Fletcher,
            "minecraft:cauldron"
            | "minecraft:lava_cauldron"
            | "minecraft:water_cauldron"
            | "minecraft:powder_snow_cauldron" => Self::Leatherworker,
            "minecraft:lectern" => Self::Librarian,
            "minecraft:stonecutter" => Self::Mason,
            "minecraft:loom" => Self::Shepherd,
            "minecraft:smithing_table" => Self::Toolsmith,
            "minecraft:grindstone" => Self::Weaponsmith,
            "minecraft:bell" => Self::Meeting,
            "minecraft:beehive" => Self::Beehive,
            "minecraft:bee_nest" => Self::BeeNest,
            "minecraft:nether_portal" => Self::NetherPortal,
            "minecraft:lodestone" => Self::Lodestone,
            "minecraft:test_instance_block" => Self::TestInstance,
            // The dyed beds only: nobody makes a straw bed their home.
            name if name.ends_with("_bed") && name != "minecraft:straw_bed" => {
                if property_of(state, "part") != Some("head") {
                    return None;
                }
                Self::Home
            }
            _ if crate::blocks::lightning_rod::is_rod(state) => Self::LightningRod,
            _ => return None,
        })
    }

    /// Whether `state` creates any point of interest (`PoiTypes.hasPoi`).
    pub fn is_poi_state(state: u16) -> bool {
        Self::for_state(state).is_some()
    }
}

/// One point of interest: a position, its type and the tickets still free there.
///
/// Vanilla's record identity is the position only (`PoiRecord.equals`/`hashCode`); the type and
/// ticket count of a record at one position change in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoiRecord {
    pos: BlockPos,
    kind: PoiKind,
    free_tickets: i32,
}

impl PoiRecord {
    /// A new record with every ticket free (`PoiRecord(pos, type, setDirty)`).
    pub fn new(pos: BlockPos, kind: PoiKind) -> Self {
        Self {
            pos,
            kind,
            free_tickets: kind.max_tickets(),
        }
    }

    /// A record restored from storage: the ticket count is clamped to the type's capacity
    /// (`PoiRecord.Packed` reads any int; the count must stay in `0..=capacity`).
    pub fn restored(pos: BlockPos, kind: PoiKind, free_tickets: i32) -> Self {
        Self {
            pos,
            kind,
            free_tickets: free_tickets.clamp(0, kind.max_tickets()),
        }
    }

    /// The position.
    pub const fn pos(self) -> BlockPos {
        self.pos
    }

    /// The type.
    pub const fn kind(self) -> PoiKind {
        self.kind
    }

    /// `PoiRecord.getFreeTickets`: the tickets still free.
    pub const fn free_tickets(self) -> i32 {
        self.free_tickets
    }

    /// `PoiRecord.hasSpace`: at least one ticket is free.
    pub const fn has_space(self) -> bool {
        self.free_tickets > 0
    }

    /// `PoiRecord.isOccupied`: at least one ticket is taken.
    pub const fn is_occupied(self) -> bool {
        self.free_tickets != self.kind.max_tickets()
    }

    /// `PoiRecord.acquireTicket`: takes one ticket, `false` when none is free.
    fn acquire(&mut self) -> bool {
        if self.free_tickets <= 0 {
            return false;
        }
        self.free_tickets -= 1;
        true
    }

    /// `PoiRecord.releaseTicket`: returns one ticket, `false` when all were free already.
    fn release(&mut self) -> bool {
        if self.free_tickets >= self.kind.max_tickets() {
            return false;
        }
        self.free_tickets += 1;
        true
    }

    /// The section-relative key of the position (`SectionPos.sectionRelativePos`:
    /// `x << 8 | z << 4 | y`, the low four bits of each coordinate).
    fn relative_key(self) -> i16 {
        relative_key(self.pos)
    }
}

/// `SectionPos.sectionRelativePos`: the position inside its section as a short key.
#[allow(clippy::cast_possible_truncation)] // twelve bits (three times 0..=15)
fn relative_key(pos: BlockPos) -> i16 {
    let x = pos.x & 15;
    let y = pos.y & 15;
    let z = pos.z & 15;
    ((x << 8) | (z << 4) | y) as i16
}

/// `Vec3i.hashCode` of a position, spread by `HashMap.hash`.
fn java_hash(pos: BlockPos) -> u32 {
    let h = pos
        .y
        .wrapping_add(pos.z.wrapping_mul(31))
        .wrapping_mul(31)
        .wrapping_add(pos.x)
        .cast_unsigned();
    h ^ (h >> 16)
}

/// `HashMap.TREEIFY_THRESHOLD`: the bin length that asks for a tree (or a table resize).
const TREEIFY_THRESHOLD: usize = 8;
/// `HashMap.MIN_TREEIFY_CAPACITY`: below this table size a long bin doubles the table.
const MIN_TREEIFY_CAPACITY: usize = 64;
/// `HashMap.DEFAULT_INITIAL_CAPACITY`.
const INITIAL_CAPACITY: usize = 16;

/// `java.util.HashSet<BlockPos>` kept as Java's hash table, so it iterates in Java's order:
/// bins in index order, each bin in insertion (linked-list) order. Elements hash as their
/// position (`Vec3i.hashCode`).
///
/// Known gap, as in the level's portal index: a bin that Java turns into a red-black tree
/// (9 records of one bin in a table of 64 or more) is still iterated in insertion order.
#[derive(Debug, Default, Clone)]
struct PositionSet {
    /// The bins; empty before the first insertion (Java allocates the table lazily).
    table: Vec<Vec<BlockPos>>,
    /// The number of elements.
    size: usize,
}

impl PositionSet {
    /// The bin of `pos` in the current table.
    fn bin(&self, pos: BlockPos) -> usize {
        usize::try_from(java_hash(pos)).unwrap_or(0) & (self.table.len() - 1)
    }

    /// `HashSet.add`: appended to its bin; a bin that already had 8 elements doubles a table
    /// smaller than 64 (`treeifyBin`), then a size above three quarters of the table doubles it.
    fn insert(&mut self, pos: BlockPos) {
        if self.table.is_empty() {
            self.resize();
        }
        let bin = self.bin(pos);
        if self.table[bin].contains(&pos) {
            return;
        }
        let before = self.table[bin].len();
        self.table[bin].push(pos);
        if before >= TREEIFY_THRESHOLD && self.table.len() < MIN_TREEIFY_CAPACITY {
            self.resize();
        }
        self.size += 1;
        if self.size > self.table.len() / 4 * 3 {
            self.resize();
        }
    }

    /// `HashSet.remove`: the bin keeps the order of the others; the table never shrinks.
    fn remove(&mut self, pos: BlockPos) {
        if self.table.is_empty() {
            return;
        }
        let bin = self.bin(pos);
        if let Some(at) = self.table[bin].iter().position(|p| *p == pos) {
            self.table[bin].remove(at);
            self.size -= 1;
        }
    }

    /// `HashMap.resize`: the table doubles (16 at first); each bin splits in two keeping its
    /// order.
    fn resize(&mut self) {
        let capacity = (self.table.len() * 2).max(INITIAL_CAPACITY);
        let old = std::mem::replace(&mut self.table, vec![Vec::new(); capacity]);
        for pos in old.into_iter().flatten() {
            let bin = self.bin(pos);
            self.table[bin].push(pos);
        }
    }

    /// The elements in Java's iteration order.
    fn iter(&self) -> impl Iterator<Item = BlockPos> + '_ {
        self.table.iter().flatten().copied()
    }
}

/// What a query wants of a record's tickets (`PoiManager.Occupancy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Occupancy {
    /// At least one ticket is free.
    HasSpace,
    /// At least one ticket is taken.
    IsOccupied,
    /// Any record.
    Any,
}

impl Occupancy {
    /// `Occupancy.getTest`.
    pub const fn accepts(self, record: &PoiRecord) -> bool {
        match self {
            Self::HasSpace => record.has_space(),
            Self::IsOccupied => record.is_occupied(),
            Self::Any => true,
        }
    }
}

/// One section's records (`PoiSection`): one record per relative position, indexed by type.
///
/// The by-type sets are kept per type in registry order; Java iterates a `HashMap` of types in
/// an order that depends on JVM identity hashes, so no exact order exists to reproduce there
/// (within one type the set order is exact). Every query that accepts more than one type is
/// order-insensitive (any/min with a position tie-break), so the observable results match.
#[derive(Debug, Clone)]
pub struct PoiSection {
    records: FxHashMap<i16, PoiRecord>,
    by_kind: [PositionSet; KINDS],
    valid: bool,
    dirty: bool,
}

impl Default for PoiSection {
    fn default() -> Self {
        Self::fresh()
    }
}

impl PoiSection {
    /// A new, valid section (`new PoiSection(setDirty)`).
    pub fn fresh() -> Self {
        Self {
            records: FxHashMap::default(),
            by_kind: std::array::from_fn(|_| PositionSet::default()),
            valid: true,
            dirty: false,
        }
    }

    /// A section restored from storage: valid sections are trusted, invalid ones rebuild.
    pub fn restored(valid: bool) -> Self {
        Self {
            valid,
            ..Self::fresh()
        }
    }

    /// `PoiSection.isValid`.
    pub const fn is_valid(&self) -> bool {
        self.valid
    }

    /// Whether the section changed since the last [`PoiSection::take_dirty`].
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Clears and returns the dirty flag.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// The number of records.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether the section holds no record.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The record at `pos` (`PoiSection.getPoiRecord`).
    pub fn get(&self, pos: BlockPos) -> Option<PoiRecord> {
        self.records.get(&relative_key(pos)).copied()
    }

    /// The type at `pos` (`PoiSection.getType`).
    pub fn get_type(&self, pos: BlockPos) -> Option<PoiKind> {
        self.get(pos).map(PoiRecord::kind)
    }

    /// The free tickets at `pos`, `None` when no record is there.
    pub fn free_tickets(&self, pos: BlockPos) -> Option<i32> {
        self.get(pos).map(PoiRecord::free_tickets)
    }

    /// `PoiSection.exists`: a record at `pos` of a type `predicate` accepts.
    pub fn exists(&self, pos: BlockPos, predicate: impl Fn(PoiKind) -> bool) -> bool {
        self.get_type(pos).is_some_and(predicate)
    }

    /// `PoiSection.add`: adds the record of `pos` of `kind`, `None` when the same type was
    /// already there. A record of another type at the same position is replaced (vanilla logs
    /// the mismatch and replaces it too).
    pub fn add(&mut self, pos: BlockPos, kind: PoiKind) -> Option<PoiRecord> {
        let record = PoiRecord::new(pos, kind);
        self.add_record(record).then_some(record)
    }

    /// Adds `record` unless a record of the same type is at its position; a record of another
    /// type there is replaced.
    fn add_record(&mut self, record: PoiRecord) -> bool {
        let key = record.relative_key();
        if let Some(old) = self.records.get(&key) {
            if old.kind == record.kind {
                return false;
            }
            tracing::warn!(
                "POI data mismatch: {} is already {} but is now {}",
                record.pos,
                old.kind.name(),
                record.kind.name()
            );
            self.by_kind[old.kind.index()].remove(old.pos);
        }
        self.records.insert(key, record);
        self.by_kind[record.kind.index()].insert(record.pos);
        self.dirty = true;
        true
    }

    /// `PoiSection.remove`: drops the record at `pos` (vanilla logs an error when none is
    /// there).
    pub fn remove(&mut self, pos: BlockPos) -> Option<PoiRecord> {
        let record = self.records.remove(&relative_key(pos))?;
        self.by_kind[record.kind.index()].remove(record.pos);
        self.dirty = true;
        Some(record)
    }

    /// `PoiSection.release`: returns a ticket at `pos`. `None` when no record is registered
    /// there (vanilla throws); `Some(false)` when every ticket was free already.
    pub fn release(&mut self, pos: BlockPos) -> Option<bool> {
        let key = relative_key(pos);
        let record = self.records.get_mut(&key)?;
        let released = record.release();
        self.dirty |= released;
        Some(released)
    }

    /// Takes one ticket at `pos` if the record is there and has space.
    fn acquire(&mut self, pos: BlockPos) -> Option<PoiRecord> {
        let key = relative_key(pos);
        let record = self.records.get_mut(&key)?;
        if !record.acquire() {
            return None;
        }
        self.dirty = true;
        Some(*record)
    }

    /// `PoiSection.getRecords(predicate, occupancy)`: the matching records, type by type.
    pub fn records(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        occupancy: Occupancy,
    ) -> Vec<PoiRecord> {
        let mut out = Vec::new();
        for kind in PoiKind::ALL {
            if !predicate(kind) {
                continue;
            }
            for pos in self.by_kind[kind.index()].iter() {
                if let Some(record) = self.records.get(&relative_key(pos))
                    && occupancy.accepts(record)
                {
                    out.push(*record);
                }
            }
        }
        out
    }

    /// `PoiSection.refresh`: rebuilds an invalid section from the blocks the updater reports.
    ///
    /// The old record at a position is kept, with its type and tickets, when a point of
    /// interest is reported there; positions without one are dropped. Sets the section valid
    /// and dirty. `false` (and no call) when the section was valid already.
    pub fn refresh(&mut self, updater: impl FnOnce(&mut dyn FnMut(BlockPos, PoiKind))) -> bool {
        if self.valid {
            return false;
        }
        let old = std::mem::take(&mut self.records);
        self.by_kind = std::array::from_fn(|_| PositionSet::default());
        let mut found: Vec<(BlockPos, PoiKind)> = Vec::new();
        updater(&mut |pos, kind| found.push((pos, kind)));
        for (pos, kind) in found {
            let record = old
                .get(&relative_key(pos))
                .copied()
                .unwrap_or_else(|| PoiRecord::new(pos, kind));
            self.add_record(record);
        }
        self.valid = true;
        self.dirty = true;
        true
    }

    /// Whether the section holds an occupied village point of interest (`PoiManager
    /// .isVillageCenter`).
    pub fn is_village_center(&self) -> bool {
        self.records
            .values()
            .any(|record| record.kind.is_village() && record.is_occupied())
    }

    /// `PoiSection.pack`: the validity flag and every record, in a canonical position order.
    pub fn pack(&self) -> PoiSectionData {
        let mut records: Vec<PoiRecord> = self.records.values().copied().collect();
        records.sort_by_key(|record| (record.pos.x, record.pos.y, record.pos.z));
        PoiSectionData {
            valid: self.valid,
            records,
        }
    }

    /// `PoiSection.Packed.unpack`: a section from stored data (its records enter the by-type
    /// sets in stored order). It starts clean: it matches what was stored.
    pub fn unpack(data: PoiSectionData) -> Self {
        let mut section = Self::restored(data.valid);
        for record in data.records {
            // Stored records are inserted as they are, keeping their ticket count (clamped).
            let record = PoiRecord::restored(record.pos, record.kind, record.free_tickets);
            section.add_record(record);
        }
        section.dirty = false;
        section
    }
}

/// One section as stored (`PoiSection.Packed`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PoiSectionData {
    /// `Valid`: whether the records match the section's blocks.
    pub valid: bool,
    /// `Records`.
    pub records: Vec<PoiRecord>,
}

/// The POI query results of a `take` that read a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakenTicket {
    /// The position claimed.
    pub pos: BlockPos,
    /// Its type.
    pub kind: PoiKind,
    /// The tickets free after the claim.
    pub free_tickets: i32,
}

/// What PO's manager asks the game before it takes or returns a ticket (M11e SK-W).
///
/// The manager owns the ticket accounting; the hooks let another subsystem see a claim it
/// would otherwise miss (a job or home change, a raid's bell). Implementations must not
/// change the world from here, and the neutral one does nothing.
pub trait PoiOccupancyHooks {
    /// Whether `entity` may take a ticket at `pos`: `false` refuses the claim.
    fn can_acquire(&mut self, kind: PoiKind, pos: BlockPos, entity: i32) -> bool {
        let _ = (kind, pos, entity);
        true
    }

    /// A ticket at `pos` was taken by `entity`.
    fn acquired(&mut self, kind: PoiKind, pos: BlockPos, entity: i32) {
        let _ = (kind, pos, entity);
    }

    /// `entity` returned its ticket at `pos`.
    fn released(&mut self, kind: PoiKind, pos: BlockPos, entity: i32) {
        let _ = (kind, pos, entity);
    }
}

/// The neutral occupancy hooks: every claim is allowed and nothing is observed.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPoiOccupancy;

impl PoiOccupancyHooks for NoPoiOccupancy {}

/// The section key of a position in the section grid (vanilla's `SectionPos`).
fn section_of(pos: BlockPos) -> SectionPos {
    pos.section()
}

/// `Vec3i.distSqr` in Java's double arithmetic.
fn distance_sqr(a: BlockPos, b: BlockPos) -> f64 {
    let dx = f64::from(a.x) - f64::from(b.x);
    let dy = f64::from(a.y) - f64::from(b.y);
    let dz = f64::from(a.z) - f64::from(b.z);
    dx * dx + dy * dy + dz * dz
}

/// `PoiAccess.dist` as an unsigned long: the squared distance with Java's wrapping long
/// arithmetic, compared unsigned (`Long.compareUnsigned`).
fn distance_sqr_unsigned(a: BlockPos, b: BlockPos) -> u64 {
    let dx = i64::from(a.x) - i64::from(b.x);
    let dy = i64::from(a.y) - i64::from(b.y);
    let dz = i64::from(a.z) - i64::from(b.z);
    dx.wrapping_mul(dx)
        .wrapping_add(dy.wrapping_mul(dy))
        .wrapping_add(dz.wrapping_mul(dz))
        .cast_unsigned()
}

/// The per-level collection of loaded POI sections (`PoiManager`).
///
/// Sections are loaded and unloaded by the caller (the application); the manager only owns
/// what is loaded. Vanilla reads a missing section from disk at once; here the answer for it is
/// "not loaded" ([`PoiManager::is_loaded`]), which is not the same as "no such place". `H` sees
/// every ticket claim ([`PoiOccupancyHooks`]).
#[derive(Debug)]
pub struct PoiManager<H: PoiOccupancyHooks = NoPoiOccupancy> {
    sections: FxHashMap<SectionPos, PoiSection>,
    /// The chunks whose records are loaded: a section missing there holds no place.
    loaded: FxHashSet<ChunkPos>,
    /// The village center sections, found on the first read after a change: village
    /// distance is asked for by many mobs a tick.
    centers: OnceLock<Vec<SectionPos>>,
    hooks: H,
}

impl PoiManager {
    /// A manager with the neutral hooks.
    pub fn new() -> Self {
        Self::with_hooks(NoPoiOccupancy)
    }
}

impl Default for PoiManager {
    fn default() -> Self {
        Self::new()
    }
}

impl<H: PoiOccupancyHooks> PoiManager<H> {
    /// A manager whose claims go through `hooks`.
    pub fn with_hooks(hooks: H) -> Self {
        Self {
            sections: FxHashMap::default(),
            loaded: FxHashSet::default(),
            centers: OnceLock::new(),
            hooks,
        }
    }

    /// The occupancy hooks.
    pub fn hooks(&self) -> &H {
        &self.hooks
    }

    /// The occupancy hooks, mutably.
    pub fn hooks_mut(&mut self) -> &mut H {
        &mut self.hooks
    }

    /// The records of `chunk` are loaded: from now on a missing section holds no place.
    pub fn mark_loaded(&mut self, chunk: ChunkPos) {
        self.loaded.insert(chunk);
    }

    /// The records of `chunk` leave with it (its sections are removed one by one).
    pub fn mark_unloaded(&mut self, chunk: ChunkPos) {
        self.loaded.remove(&chunk);
    }

    /// Whether the records of `chunk` are loaded.
    pub fn is_chunk_loaded(&self, chunk: ChunkPos) -> bool {
        self.loaded.contains(&chunk)
    }

    /// Whether the index knows what is at `pos`. When it does not, [`PoiManager::get_type`],
    /// [`PoiManager::free_tickets`] and [`PoiManager::release`] answer `None` for a place that
    /// may well exist.
    pub fn is_loaded(&self, pos: BlockPos) -> bool {
        self.is_chunk_loaded(pos.chunk()) || self.sections.contains_key(&section_of(pos))
    }

    /// Every loaded section.
    pub fn sections(&self) -> impl Iterator<Item = (&SectionPos, &PoiSection)> {
        self.sections.iter()
    }

    /// The number of loaded sections.
    pub fn section_count(&self) -> usize {
        self.sections.len()
    }

    /// The loaded section at `pos`.
    pub fn section(&self, pos: SectionPos) -> Option<&PoiSection> {
        self.sections.get(&pos)
    }

    /// The loaded section at `pos`, mutably.
    pub fn section_mut(&mut self, pos: SectionPos) -> Option<&mut PoiSection> {
        self.centers.take();
        self.sections.get_mut(&pos)
    }

    /// Puts a section loaded from storage in the index (`SectionStorage.onSectionLoad`).
    pub fn insert_section(&mut self, pos: SectionPos, section: PoiSection) -> Option<PoiSection> {
        self.centers.take();
        self.sections.insert(pos, section)
    }

    /// Drops a section, handing it back for saving (`SectionStorage` on unload).
    pub fn remove_section(&mut self, pos: SectionPos) -> Option<PoiSection> {
        self.centers.take();
        self.sections.remove(&pos)
    }

    /// `PoiManager.add`: registers a point of interest, creating its section.
    pub fn add(&mut self, pos: BlockPos, kind: PoiKind) -> Option<PoiRecord> {
        self.centers.take();
        self.sections
            .entry(section_of(pos))
            .or_insert_with(PoiSection::fresh)
            .add(pos, kind)
    }

    /// `PoiManager.remove`: drops the record at `pos`, if its section is loaded.
    pub fn remove(&mut self, pos: BlockPos) -> Option<PoiRecord> {
        self.centers.take();
        self.sections.get_mut(&section_of(pos))?.remove(pos)
    }

    /// The type at `pos` (`PoiManager.getType`), if the record is loaded.
    pub fn get_type(&self, pos: BlockPos) -> Option<PoiKind> {
        self.sections.get(&section_of(pos))?.get_type(pos)
    }

    /// `PoiManager.exists`: a record at `pos` of an accepted type; `None` when the records
    /// there are not loaded, so nobody can tell.
    pub fn exists(&self, pos: BlockPos, predicate: impl Fn(PoiKind) -> bool) -> Option<bool> {
        self.is_loaded(pos)
            .then(|| self.get_type(pos).is_some_and(predicate))
    }

    /// `PoiManager.existsAtPosition`: a record at `pos` of exactly `kind`; `None` when the
    /// records there are not loaded.
    pub fn exists_at_position(&self, kind: PoiKind, pos: BlockPos) -> Option<bool> {
        self.exists(pos, |found| found == kind)
    }

    /// The free tickets at `pos`, if the record is loaded.
    pub fn free_tickets(&self, pos: BlockPos) -> Option<i32> {
        self.sections.get(&section_of(pos))?.free_tickets(pos)
    }

    /// The records of `chunk`'s sections matching `predicate` and `occupancy`, from the bottom
    /// section up (`PoiManager.getInChunk`).
    pub fn get_in_chunk(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        chunk: ChunkPos,
        occupancy: Occupancy,
    ) -> Vec<PoiRecord> {
        let mut sections: Vec<(&SectionPos, &PoiSection)> = self
            .sections
            .iter()
            .filter(|(pos, _)| pos.chunk() == chunk)
            .collect();
        sections.sort_by_key(|(pos, _)| pos.y);
        sections
            .into_iter()
            .flat_map(|(_, section)| section.records(&predicate, occupancy))
            .collect()
    }

    /// Paper's `PoiManager.getInSquare` (`PoiAccess.findAnyPoiRecords`): the loaded records
    /// of an accepted type and occupancy whose X and Z are within `radius` of `center`.
    ///
    /// The sections searched are those of the chunks from `(center - radius) >> 4` to
    /// `(center + radius) >> 4`, and the sections from `(center.y - radius) >> 4` to
    /// `(center.y + radius) >> 4`; no vertical distance is filtered beyond that.
    pub fn get_in_square(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Vec<PoiRecord> {
        self.scan(predicate, None, center, radius, f64::MAX, occupancy)
    }

    /// Paper's `PoiManager.getInRange`: [`PoiManager::get_in_square`] with the squared
    /// Euclidean distance to the center's low corner at most `radius²`.
    pub fn get_in_range(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Vec<PoiRecord> {
        self.scan(
            predicate,
            None,
            center,
            radius,
            f64::from(radius) * f64::from(radius),
            occupancy,
        )
    }

    /// The number of records [`PoiManager::get_in_range`] finds (`getCountInRange`).
    pub fn count_in_range(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> usize {
        self.get_in_range(predicate, center, radius, occupancy)
            .len()
    }

    /// Paper's `findAnyPoiRecord`: the first accepted record of the scan order.
    pub fn find_any(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        filter: impl Fn(PoiKind, BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Option<PoiRecord> {
        self.scan(
            predicate,
            Some(&filter),
            center,
            radius,
            f64::from(radius) * f64::from(radius),
            occupancy,
        )
        .into_iter()
        .next()
    }

    /// `PoiManager.findAll`: the positions in range accepted by `filter`.
    pub fn find_all(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        filter: impl Fn(BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Vec<BlockPos> {
        self.find_all_with_type(predicate, filter, center, radius, occupancy)
            .into_iter()
            .map(|(_, pos)| pos)
            .collect()
    }

    /// `PoiManager.findAllWithType`: the (type, position) pairs in range accepted by `filter`.
    pub fn find_all_with_type(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        filter: impl Fn(BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Vec<(PoiKind, BlockPos)> {
        self.scan(
            predicate,
            Some(&|_, pos| filter(pos)),
            center,
            radius,
            f64::from(radius) * f64::from(radius),
            occupancy,
        )
        .into_iter()
        .map(|record| (record.kind, record.pos))
        .collect()
    }

    /// `PoiManager.findAllClosestFirstWithType`: [`PoiManager::find_all_with_type`] sorted by
    /// distance, stably (Paper's `PoiAccess.compareDistances` on the unsigned squared long).
    pub fn find_all_closest_first_with_type(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        filter: impl Fn(BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Vec<(PoiKind, BlockPos)> {
        let mut found = self.find_all_with_type(predicate, filter, center, radius, occupancy);
        found.sort_by_key(|(_, pos)| distance_sqr_unsigned(*pos, center));
        found
    }

    /// `PoiManager.find`: the first position of [`PoiManager::find_all`].
    pub fn find(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        filter: impl Fn(BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Option<BlockPos> {
        self.find_any(predicate, |_, pos| filter(pos), center, radius, occupancy)
            .map(|record| record.pos)
    }

    /// `PoiManager.findClosest`: the record closest to `center` (the first of the scan order
    /// on a tie).
    pub fn find_closest(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Option<BlockPos> {
        self.find_closest_with_type(predicate, center, radius, occupancy)
            .map(|(_, pos)| pos)
    }

    /// `PoiManager.findClosestWithType`.
    pub fn find_closest_with_type(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Option<(PoiKind, BlockPos)> {
        self.get_in_range(predicate, center, radius, occupancy)
            .into_iter()
            .min_by(|a, b| distance_sqr(a.pos, center).total_cmp(&distance_sqr(b.pos, center)))
            .map(|record| (record.kind, record.pos))
    }

    /// `PoiManager.find` for a meeting point (`WanderingTraderSpawner` 88:
    /// `find(p -> p.is(MEETING), p -> true, center, radius, Occupancy.ANY)`): the first
    /// `minecraft:meeting` record in scan order within `radius` of `center`, any occupancy.
    pub fn find_meeting_point(&self, center: BlockPos, radius: i32) -> Option<BlockPos> {
        self.get_in_range(
            |kind| kind == PoiKind::Meeting,
            center,
            radius,
            Occupancy::Any,
        )
        .first()
        .map(|record| record.pos)
    }

    /// `PoiManager.findClosest(predicate, filter, ...)`.
    pub fn find_closest_filtered(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        filter: impl Fn(BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: Occupancy,
    ) -> Option<BlockPos> {
        self.get_in_range(predicate, center, radius, occupancy)
            .into_iter()
            .filter(|record| filter(record.pos))
            .min_by(|a, b| distance_sqr(a.pos, center).total_cmp(&distance_sqr(b.pos, center)))
            .map(|record| record.pos)
    }

    /// `PoiManager.take`: claims the first free accepted record and returns its position.
    ///
    /// The record must pass `predicate`, `filter`, the occupancy check and
    /// [`PoiOccupancyHooks::can_acquire`]; a refused record is skipped and the next candidate
    /// is tried. The ticket is reported to the hooks.
    pub fn take(
        &mut self,
        predicate: impl Fn(PoiKind) -> bool,
        filter: impl Fn(PoiKind, BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        entity: i32,
    ) -> Option<TakenTicket> {
        let candidates = self.scan(
            predicate,
            Some(&filter),
            center,
            radius,
            f64::from(radius) * f64::from(radius),
            Occupancy::HasSpace,
        );
        for candidate in candidates {
            if !self
                .hooks
                .can_acquire(candidate.kind, candidate.pos, entity)
            {
                continue;
            }
            self.centers.take();
            let taken = self
                .sections
                .get_mut(&section_of(candidate.pos))
                .and_then(|section| section.acquire(candidate.pos));
            if let Some(record) = taken {
                self.hooks.acquired(record.kind, record.pos, entity);
                return Some(TakenTicket {
                    pos: record.pos,
                    kind: record.kind,
                    free_tickets: record.free_tickets,
                });
            }
        }
        None
    }

    /// `PoiManager.release`: returns a ticket at `pos`.
    ///
    /// `None` when no record is loaded there (vanilla throws); `Some(false)` when every ticket
    /// was free already. The hooks see a successful release.
    pub fn release(&mut self, pos: BlockPos, entity: i32) -> Option<bool> {
        self.centers.take();
        let section = self.sections.get_mut(&section_of(pos))?;
        let kind = section.get_type(pos)?;
        let released = section.release(pos)?;
        if released {
            self.hooks.released(kind, pos, entity);
        }
        Some(released)
    }

    /// Frees the tickets of `chunk`'s records that no living villager's memory holds:
    /// each record returns to as many free tickets as it has holders fewer than its
    /// capacity. A holder is a claim whose memory's type predicate accepts the record's
    /// kind (`Villager.POI_MEMORIES`, as [`PoiClaim::release_in`] tests); a memory a
    /// profession cannot hold counts for nothing.
    ///
    /// This is a repair, not vanilla behaviour: the official server frees a ticket only
    /// from its holder (`releasePoi`), so a record saved with a taken ticket and no
    /// holder — an older build claimed a workstation for a villager that could not hold
    /// it, then erased the memory without releasing — would stay occupied for ever. A
    /// world the official server or Paper saved has a holder for every taken ticket in
    /// its loaded chunks, so reconciliation changes nothing there. The hooks see each
    /// freed ticket with entity `-1`: no villager gave it back.
    ///
    /// Returns the number of tickets freed.
    pub fn reconcile_chunk(&mut self, chunk: ChunkPos, claims: &[PoiClaim]) -> usize {
        let mut excess: Vec<(BlockPos, i32)> = Vec::new();
        for section in self.sections.values() {
            for record in section.records(|_| true, Occupancy::Any) {
                if record.pos.chunk() != chunk {
                    continue;
                }
                let holders = claims
                    .iter()
                    .filter(|claim| {
                        claim.pos == record.pos
                            && poi_releasable(claim.memory, record.kind, claim.profession)
                    })
                    .count();
                let taken = record.kind.max_tickets() - record.free_tickets;
                let freed = taken.saturating_sub(i32::try_from(holders).unwrap_or(i32::MAX));
                if freed > 0 {
                    excess.push((record.pos, freed));
                }
            }
        }
        let mut total = 0usize;
        for (pos, freed) in excess {
            for _ in 0..freed {
                if self.release(pos, -1) == Some(true) {
                    total += 1;
                }
            }
        }
        total
    }

    /// `PoiManager.getRandom`: the first accepted record after shuffling the in-range ones
    /// with `random` (`Util.toShuffledList`: Java's backward Fisher-Yates, `size - 1` draws,
    /// then the position filter).
    ///
    /// Paper replaces the shuffle with one `nextInt(size)` pick (its `PoiAccess` lookup, a
    /// distribution-equivalent optimisation that consumes a different number of draws); the
    /// OR oracle captured the vanilla jar, so Plank keeps vanilla's stream here.
    pub fn get_random(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        filter: impl Fn(BlockPos) -> bool,
        occupancy: Occupancy,
        center: BlockPos,
        radius: i32,
        random: &mut impl RandomSource,
    ) -> Option<BlockPos> {
        let mut records = self.scan(
            predicate,
            None,
            center,
            radius,
            f64::from(radius) * f64::from(radius),
            occupancy,
        );
        for i in (2..=records.len()).rev() {
            let swap_to =
                usize::try_from(random.next_int_bounded(i32::try_from(i).unwrap_or(i32::MAX)))
                    .unwrap_or(0);
            records.swap(i - 1, swap_to);
        }
        records
            .into_iter()
            .find(|record| filter(record.pos))
            .map(|record| record.pos)
    }

    /// Paper's `PoiAccess.findAnyPoiRecords` scan: the accepted records in source order.
    ///
    /// Chunk rows by Z, then chunks by X, then sections from the bottom; within a section the
    /// records of each accepted type in Java's set order. The sections are limited to the
    /// chunks and section Y within `radius` of `center` (a larger search finds no more: every
    /// record beyond is filtered out by the X/Z or the distance check).
    fn scan(
        &self,
        predicate: impl Fn(PoiKind) -> bool,
        position_filter: Option<&dyn Fn(PoiKind, BlockPos) -> bool>,
        center: BlockPos,
        radius: i32,
        max_distance_sqr: f64,
        occupancy: Occupancy,
    ) -> Vec<PoiRecord> {
        let lower_x = center.x.wrapping_sub(radius) >> 4;
        let lower_y = center.y.wrapping_sub(radius) >> 4;
        let lower_z = center.z.wrapping_sub(radius) >> 4;
        let upper_x = center.x.wrapping_add(radius) >> 4;
        let upper_y = center.y.wrapping_add(radius) >> 4;
        let upper_z = center.z.wrapping_add(radius) >> 4;
        let mut out = Vec::new();
        for z in lower_z..=upper_z {
            for x in lower_x..=upper_x {
                for y in lower_y..=upper_y {
                    let Some(section) = self.sections.get(&SectionPos::new(x, y, z)) else {
                        continue;
                    };
                    for record in section.records(&predicate, occupancy) {
                        if (record.pos.x - center.x).abs() > radius
                            || (record.pos.z - center.z).abs() > radius
                        {
                            continue;
                        }
                        if distance_sqr(record.pos, center) > max_distance_sqr {
                            continue;
                        }
                        if position_filter.is_some_and(|filter| !filter(record.kind, record.pos)) {
                            continue;
                        }
                        out.push(record);
                    }
                }
            }
        }
        out
    }

    /// `PoiManager.sectionsToVillage`: the section's level in the village distance index
    /// (see the module documentation on [`PoiManager`]).
    ///
    /// A section six away reads 6, as on Paper; only further ones read 7.
    pub fn sections_to_village(&self, pos: SectionPos) -> i32 {
        let centers = self.centers.get_or_init(|| {
            self.sections
                .iter()
                .filter(|(_, section)| section.is_village_center())
                .map(|(pos, _)| *pos)
                .collect()
        });
        centers
            .iter()
            .map(|center| {
                let (dx, dy, dz) = (center.x - pos.x, center.y - pos.y, center.z - pos.z);
                dx.abs().max(dy.abs()).max(dz.abs())
            })
            .filter(|distance| *distance <= MAX_VILLAGE_DISTANCE)
            .min()
            .unwrap_or(MAX_VILLAGE_DISTANCE + 1)
    }

    /// `ServerLevel.isCloseToVillage`: within `distance` sections of a village center.
    pub fn is_close_to_village(&self, pos: BlockPos, distance: i32) -> bool {
        distance <= MAX_VILLAGE_DISTANCE && self.sections_to_village(section_of(pos)) <= distance
    }

    /// `PoiManager.checkConsistencyWithBlocks`: reconciles the stored section of `pos` with
    /// the chunk's blocks.
    ///
    /// `may_have_poi` is the palette check (`PoiTypes::hasPoi` over the section's states);
    /// `blocks` reports every point-of-interest block of the section in
    /// `SectionPos.blocksInside` order (X fastest, then Y, then Z) when asked. A loaded valid
    /// section is left alone; an invalid one is rebuilt keeping its tickets at surviving
    /// positions; an absent one is created empty only when the palette may hold a POI.
    pub fn check_consistency_with_blocks(
        &mut self,
        pos: SectionPos,
        may_have_poi: bool,
        blocks: impl FnOnce(&mut dyn FnMut(BlockPos, PoiKind)),
    ) {
        self.centers.take();
        if let Some(section) = self.sections.get_mut(&pos) {
            section.refresh(|out| {
                if may_have_poi {
                    blocks(out);
                }
            });
        } else if may_have_poi {
            let section = self.sections.entry(pos).or_insert_with(PoiSection::fresh);
            blocks(&mut |block, kind| {
                section.add(block, kind);
            });
        }
    }
}

/// `PoiManager.MAX_VILLAGE_DISTANCE`: the furthest distance the index counts.
pub const MAX_VILLAGE_DISTANCE: i32 = 6;

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
mod tests {
    use super::*;
    use crate::loot::random::LegacyRandom;

    fn pos(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    #[test]
    fn a_chunk_without_loaded_records_is_not_a_chunk_without_places() {
        let mut manager = PoiManager::new();
        let place = pos(1, 70, 2);
        let home = |manager: &PoiManager| manager.exists(place, |kind| kind == PoiKind::Home);
        assert_eq!(home(&manager), None, "not loaded");
        manager.mark_loaded(place.chunk());
        assert_eq!(home(&manager), Some(false), "loaded, without a section");
        manager.add(place, PoiKind::Home);
        assert_eq!(home(&manager), Some(true));
        manager.remove_section(place.section());
        manager.mark_unloaded(place.chunk());
        assert_eq!(home(&manager), None, "unloaded again");
    }

    fn section_with(records: &[(BlockPos, PoiKind)]) -> PoiSection {
        let mut section = PoiSection::fresh();
        for &(pos, kind) in records {
            section.add(pos, kind);
        }
        section
    }

    // --- registry --------------------------------------------------------------------------

    #[test]
    fn m11e_po_block_states_map_to_types() {
        let bed = plank_data::blocks::default_state("minecraft:red_bed").unwrap();
        let head = plank_data::blocks::block_of_state(bed)
            .unwrap()
            .state_with(&[("part", "head")])
            .unwrap();
        assert_eq!(PoiKind::for_state(head), Some(PoiKind::Home));
        assert_eq!(PoiKind::for_state(bed), None, "the foot half is not a POI");
        // `PoiTypes.BEDS` holds the 16 dyed beds: a straw bed is nobody's home.
        let straw = plank_data::blocks::block("minecraft:straw_bed")
            .unwrap()
            .state_with(&[("part", "head")])
            .unwrap();
        assert_eq!(PoiKind::for_state(straw), None);
        let homes = plank_data::blocks::BLOCKS
            .iter()
            .filter(|block| {
                block
                    .state_with(&[("part", "head")])
                    .and_then(PoiKind::for_state)
                    == Some(PoiKind::Home)
            })
            .count();
        assert_eq!(homes, 16);
        assert_eq!(
            PoiKind::for_state(plank_data::blocks::default_state("minecraft:bell").unwrap()),
            Some(PoiKind::Meeting)
        );
        assert_eq!(
            PoiKind::for_state(
                plank_data::blocks::default_state("minecraft:water_cauldron").unwrap()
            ),
            Some(PoiKind::Leatherworker)
        );
        assert_eq!(
            PoiKind::for_state(
                plank_data::blocks::default_state("minecraft:waxed_oxidized_lightning_rod")
                    .unwrap()
            ),
            Some(PoiKind::LightningRod)
        );
        assert_eq!(
            PoiKind::for_state(
                plank_data::blocks::default_state("minecraft:blast_furnace").unwrap()
            ),
            Some(PoiKind::Armorer)
        );
        assert_eq!(
            PoiKind::for_state(plank_data::blocks::default_state("minecraft:air").unwrap()),
            None
        );
        assert!(!PoiKind::is_poi_state(
            plank_data::blocks::default_state("minecraft:stone").unwrap()
        ));
    }

    // --- records and tickets ----------------------------------------------------------------

    #[test]
    fn m11e_po_ticket_counts_stay_in_capacity() {
        let mut home = PoiRecord::new(pos(0, 64, 0), PoiKind::Home);
        assert_eq!(home.free_tickets(), 1);
        assert!(home.has_space());
        assert!(!home.is_occupied());
        assert!(home.acquire());
        assert!(!home.has_space());
        assert!(home.is_occupied());
        assert!(!home.acquire(), "no ticket left: never negative");
        assert_eq!(home.free_tickets(), 0);
        assert!(home.release());
        assert!(!home.release(), "all free: never above capacity");
        assert_eq!(home.free_tickets(), 1);

        let mut bell = PoiRecord::new(pos(1, 64, 1), PoiKind::Meeting);
        for _ in 0..32 {
            assert!(bell.acquire());
        }
        assert_eq!(bell.free_tickets(), 0);
        assert!(!bell.acquire());
        assert!(!PoiRecord::new(pos(2, 64, 2), PoiKind::Beehive).has_space());

        // A stored count outside the capacity is clamped on load.
        assert_eq!(
            PoiRecord::restored(pos(0, 64, 0), PoiKind::Home, 9).free_tickets(),
            1
        );
        assert_eq!(
            PoiRecord::restored(pos(0, 64, 0), PoiKind::Home, -3).free_tickets(),
            0
        );
    }

    /// A ticket taken in a saved record whose holder memory is already gone (an older
    /// build's wrong claim, erased without a release) is freed by reconciliation to the
    /// holder count; a ticket a living villager still holds stays taken, and a memory
    /// whose type its profession cannot hold is no holder.
    #[test]
    fn leaked_tickets_are_freed_to_the_holder_count() {
        use crate::entity::ai::brain::memory::MemoryId;
        use crate::entity::mob::kinds::villager::PoiClaim;

        fn profession(name: &str) -> u32 {
            plank_data::registry::static_registry("minecraft:villager_profession")
                .unwrap()
                .id_of(name)
                .unwrap()
        }
        fn claim(pos: BlockPos, memory: MemoryId, profession: u32) -> PoiClaim {
            PoiClaim {
                pos,
                memory,
                profession,
                villager: 7,
            }
        }
        fn stored(composter: BlockPos) -> PoiManager {
            let mut manager = PoiManager::new();
            manager.mark_loaded(composter.chunk());
            manager.insert_section(
                composter.section(),
                PoiSection::unpack(PoiSectionData {
                    valid: true,
                    records: vec![PoiRecord::restored(composter, PoiKind::Farmer, 0)],
                }),
            );
            manager
        }

        let composter = pos(1, 70, 2);
        let mut manager = stored(composter);
        assert_eq!(manager.free_tickets(composter), Some(0));
        assert_eq!(manager.reconcile_chunk(composter.chunk(), &[]), 1);
        assert_eq!(manager.free_tickets(composter), Some(1));

        let mut manager = stored(composter);
        let farmer = claim(composter, MemoryId::JobSite, profession("minecraft:farmer"));
        assert_eq!(manager.reconcile_chunk(composter.chunk(), &[farmer]), 0);
        assert_eq!(manager.free_tickets(composter), Some(0));

        let mut manager = stored(composter);
        let nitwit = claim(composter, MemoryId::JobSite, profession("minecraft:nitwit"));
        assert_eq!(manager.reconcile_chunk(composter.chunk(), &[nitwit]), 1);
        assert_eq!(manager.free_tickets(composter), Some(1));
    }

    #[test]
    fn m11e_po_section_add_remove_and_release() {
        let mut section = PoiSection::fresh();
        assert_eq!(
            section.add(pos(1, 70, 2), PoiKind::Home),
            Some(PoiRecord::new(pos(1, 70, 2), PoiKind::Home))
        );
        assert_eq!(
            section.add(pos(1, 70, 2), PoiKind::Home),
            None,
            "same type: no-op"
        );
        assert_eq!(section.len(), 1);
        assert!(section.take_dirty());
        assert!(!section.take_dirty());

        assert_eq!(section.release(pos(1, 70, 2)), Some(false), "all free");
        assert!(section.acquire(pos(1, 70, 2)).is_some());
        assert_eq!(section.release(pos(1, 70, 2)), Some(true));
        assert_eq!(section.release(pos(9, 9, 9)), None, "never registered");

        // A different type at the same position replaces the record.
        section.add(pos(1, 70, 2), PoiKind::Meeting);
        assert_eq!(section.get_type(pos(1, 70, 2)), Some(PoiKind::Meeting));
        assert_eq!(
            section.remove(pos(1, 70, 2)).map(PoiRecord::kind),
            Some(PoiKind::Meeting)
        );
        assert!(section.is_empty());
        assert_eq!(section.remove(pos(1, 70, 2)), None);
    }

    #[test]
    fn m11e_po_records_filter_by_type_and_occupancy() {
        let mut section = section_with(&[
            (pos(0, 64, 0), PoiKind::Home),
            (pos(0, 64, 1), PoiKind::Home),
            (pos(1, 64, 0), PoiKind::Meeting),
        ]);
        assert!(section.acquire(pos(0, 64, 1)).is_some());
        let homes = |kind| kind == PoiKind::Home;
        assert_eq!(section.records(homes, Occupancy::Any).len(), 2);
        assert_eq!(section.records(homes, Occupancy::HasSpace).len(), 1);
        assert_eq!(section.records(homes, Occupancy::IsOccupied).len(), 1);
        assert_eq!(section.records(|_| true, Occupancy::Any).len(), 3);
    }

    #[test]
    fn m11e_po_refresh_keeps_tickets_at_surviving_positions() {
        let mut section = PoiSection::restored(false);
        section.add(pos(1, 70, 2), PoiKind::Home);
        section.acquire(pos(1, 70, 2)).unwrap();
        // A second block appears, the bed is gone; the position 1,70,2 keeps its record (and
        // ticket) even though the block there is now a bell, as vanilla's refresh does.
        let refreshed = section.refresh(|out| {
            out(pos(1, 70, 2), PoiKind::Meeting);
            out(pos(3, 70, 4), PoiKind::Meeting);
        });
        assert!(refreshed);
        assert!(section.is_valid());
        assert_eq!(section.len(), 2);
        assert_eq!(section.get(pos(1, 70, 2)).unwrap().kind(), PoiKind::Home);
        assert_eq!(section.get(pos(1, 70, 2)).unwrap().free_tickets(), 0);
        assert_eq!(section.get(pos(3, 70, 4)).unwrap().free_tickets(), 32);
        // A valid section is never refreshed again.
        assert!(!section.refresh(|_| panic!("valid sections are trusted")));
    }

    #[test]
    fn m11e_po_pack_round_trips_tickets_and_validity() {
        let mut section = PoiSection::restored(false);
        section.add(pos(1, -10, 2), PoiKind::Home);
        section.acquire(pos(1, -10, 2)).unwrap();
        section.add(pos(-3, 5, 7), PoiKind::Meeting);
        let packed = section.pack();
        assert!(!packed.valid);
        assert_eq!(packed.records.len(), 2);
        let back = PoiSection::unpack(packed.clone());
        assert!(!back.is_valid());
        assert_eq!(back.pack(), packed);
        assert_eq!(back.free_tickets(pos(1, -10, 2)), Some(0));
        assert_eq!(back.free_tickets(pos(-3, 5, 7)), Some(32));
    }

    // --- Java set order ---------------------------------------------------------------------

    #[test]
    fn m11e_po_position_set_iterates_in_java_order() {
        let mut set = PositionSet::default();
        for x in 0..13 {
            set.insert(pos(x, 0, 0));
        }
        // 13 elements: the table doubled from 16 to 32 at the 13th (> 3/4 of 16).
        assert_eq!(set.table.len(), 32);
        assert_eq!(
            set.iter().map(|p| p.x).collect::<Vec<_>>(),
            (0..13).collect::<Vec<_>>()
        );
        set.remove(pos(4, 0, 0));
        assert_eq!(set.size, 12);
        assert_eq!(set.table.len(), 32, "the table never shrinks");
    }

    // --- manager queries --------------------------------------------------------------------

    fn manager_with(records: &[(BlockPos, PoiKind)]) -> PoiManager {
        let mut manager = PoiManager::new();
        for &(pos, kind) in records {
            manager.add(pos, kind);
        }
        manager
    }

    #[test]
    fn m11e_po_queries_walk_z_then_x_then_y() {
        // One record per section, all in range of the center.
        let records = [
            (pos(0, 64, 0), PoiKind::Home),
            (pos(0, 64, 16), PoiKind::Home),
            (pos(16, 64, 0), PoiKind::Home),
            (pos(0, 80, 0), PoiKind::Home),
        ];
        let manager = manager_with(&records);
        let found = manager.get_in_square(|_| true, pos(0, 64, 0), 16, Occupancy::Any);
        let positions: Vec<BlockPos> = found.into_iter().map(|r| r.pos).collect();
        assert_eq!(
            positions,
            [pos(0, 64, 0), pos(0, 80, 0), pos(16, 64, 0), pos(0, 64, 16),],
            "Z rows, X inside a row, sections bottom-up"
        );
    }

    #[test]
    fn m11e_po_square_filters_x_z_only_but_range_filters_distance() {
        let manager = manager_with(&[
            (pos(0, 64, 0), PoiKind::Home),
            (pos(10, 64, 10), PoiKind::Home),
            (pos(0, 73, 0), PoiKind::Home),
        ]);
        let square = manager.get_in_square(|_| true, pos(0, 64, 0), 8, Occupancy::Any);
        assert_eq!(
            square.iter().map(|r| r.pos).collect::<Vec<_>>(),
            [pos(0, 64, 0), pos(0, 73, 0)],
            "10,10 is outside the X/Z square; the Y distance is not filtered"
        );
        let range = manager.get_in_range(|_| true, pos(0, 64, 0), 8, Occupancy::Any);
        assert_eq!(
            range.iter().map(|r| r.pos).collect::<Vec<_>>(),
            [pos(0, 64, 0)],
            "the Y distance counts for the Euclidean range"
        );
        assert_eq!(
            manager.count_in_range(|_| true, pos(0, 64, 0), 8, Occupancy::Any),
            1
        );
    }

    #[test]
    fn m11e_po_sections_outside_the_radius_window_are_not_searched() {
        let manager = manager_with(&[(pos(0, 200, 0), PoiKind::Home)]);
        // Same chunk, but 136 blocks up: outside the section window of the radius.
        assert!(
            manager
                .get_in_square(|_| true, pos(0, 64, 0), 8, Occupancy::Any)
                .is_empty()
        );
        assert!(
            !manager
                .get_in_square(|_| true, pos(0, 200, 0), 8, Occupancy::Any)
                .is_empty()
        );
    }

    #[test]
    fn m11e_po_find_closest_keeps_scan_order_on_ties() {
        // (3, 64, -4) in chunk (0, -1) and (-4, 64, 3) in chunk (-1, 0): both 25 away.
        let manager = manager_with(&[
            (pos(-4, 64, 3), PoiKind::Home),
            (pos(3, 64, -4), PoiKind::Home),
        ]);
        let center = pos(0, 64, 0);
        assert_eq!(
            manager.find_closest(|_| true, center, 16, Occupancy::Any),
            Some(pos(3, 64, -4)),
            "chunk Z -1 comes before chunk X -1"
        );
        assert_eq!(
            manager.find_closest_with_type(|_| true, center, 16, Occupancy::Any),
            Some((PoiKind::Home, pos(3, 64, -4)))
        );
    }

    #[test]
    fn m11e_po_find_all_and_first_match() {
        let manager = manager_with(&[
            (pos(2, 64, 2), PoiKind::Home),
            (pos(1, 64, 1), PoiKind::Home),
            (pos(3, 64, 3), PoiKind::Meeting),
        ]);
        let center = pos(0, 64, 0);
        assert_eq!(
            manager.find_all(|_| true, |_| true, center, 8, Occupancy::Any),
            [pos(1, 64, 1), pos(2, 64, 2), pos(3, 64, 3)]
        );
        assert_eq!(
            manager.find(|_| true, |pos| pos.x == 2, center, 8, Occupancy::Any),
            Some(pos(2, 64, 2))
        );
        assert_eq!(
            manager.find_all_with_type(
                |k| k == PoiKind::Meeting,
                |_| true,
                center,
                8,
                Occupancy::Any
            ),
            [(PoiKind::Meeting, pos(3, 64, 3))]
        );
        let closest =
            manager.find_all_closest_first_with_type(|_| true, |_| true, center, 8, Occupancy::Any);
        assert_eq!(
            closest,
            [
                (PoiKind::Home, pos(1, 64, 1)),
                (PoiKind::Home, pos(2, 64, 2)),
                (PoiKind::Meeting, pos(3, 64, 3)),
            ]
        );
    }

    #[test]
    fn m11e_po_get_random_shuffles_like_java() {
        let manager = manager_with(&[
            (pos(0, 64, 0), PoiKind::Home),
            (pos(1, 64, 0), PoiKind::Home),
            (pos(2, 64, 0), PoiKind::Home),
        ]);
        let center = pos(0, 64, 0);
        let mut random = LegacyRandom::new(42);
        let picked = manager.get_random(|_| true, |_| true, Occupancy::Any, center, 8, &mut random);
        // `Util.shuffle`: one `nextInt(i)` per i from the size down to 2, then the first.
        let mut probe = LegacyRandom::new(42);
        let mut order = [pos(0, 64, 0), pos(1, 64, 0), pos(2, 64, 0)];
        for i in (2..=order.len()).rev() {
            let swap_to =
                usize::try_from(probe.next_int_bounded(i32::try_from(i).unwrap())).unwrap();
            order.swap(i - 1, swap_to);
        }
        assert_eq!(picked, Some(order[0]));
        assert_eq!(random.next_int(), probe.next_int(), "the same draws");

        // The filter runs after the shuffle: it does not change the draws.
        let mut filtered = LegacyRandom::new(42);
        assert_eq!(
            manager.get_random(
                |_| true,
                |_| false,
                Occupancy::Any,
                center,
                8,
                &mut filtered
            ),
            None
        );
        let mut probe = LegacyRandom::new(42);
        for i in (2..=3).rev() {
            probe.next_int_bounded(i);
        }
        assert_eq!(filtered.next_int(), probe.next_int());
    }

    // --- tickets and hooks ------------------------------------------------------------------

    #[derive(Debug, Default)]
    struct Recorder {
        allowed: bool,
        seen: Vec<(PoiKind, BlockPos, i32)>,
    }

    impl PoiOccupancyHooks for Recorder {
        fn can_acquire(&mut self, kind: PoiKind, pos: BlockPos, entity: i32) -> bool {
            self.seen.push((kind, pos, entity));
            self.allowed
        }

        fn acquired(&mut self, kind: PoiKind, pos: BlockPos, entity: i32) {
            self.seen.push((kind, pos, entity));
        }

        fn released(&mut self, kind: PoiKind, pos: BlockPos, entity: i32) {
            self.seen.push((kind, pos, entity));
        }
    }

    #[test]
    fn m11e_po_take_claims_the_first_free_record() {
        let mut manager = PoiManager::with_hooks(Recorder {
            allowed: true,
            seen: Vec::new(),
        });
        manager.add(pos(0, 64, 0), PoiKind::Home);
        manager.add(pos(1, 64, 0), PoiKind::Home);
        let taken = manager
            .take(|k| k == PoiKind::Home, |_, _| true, pos(0, 64, 0), 8, 7)
            .unwrap();
        assert_eq!(taken.pos, pos(0, 64, 0));
        assert_eq!(taken.free_tickets, 0);
        assert_eq!(manager.free_tickets(pos(0, 64, 0)), Some(0));
        // The claimed record has no space: the next take gets the other one.
        assert_eq!(
            manager
                .take(|k| k == PoiKind::Home, |_, _| true, pos(0, 64, 0), 8, 7)
                .unwrap()
                .pos,
            pos(1, 64, 0)
        );
        assert!(
            manager
                .take(|k| k == PoiKind::Home, |_, _| true, pos(0, 64, 0), 8, 7)
                .is_none()
        );
        assert_eq!(manager.release(pos(0, 64, 0), 7), Some(true));
        assert_eq!(manager.release(pos(0, 64, 0), 7), Some(false));
        assert_eq!(manager.release(pos(9, 9, 9), 7), None);
    }

    #[test]
    fn m11e_po_refused_claims_are_skipped() {
        let mut manager = PoiManager::with_hooks(Recorder {
            allowed: false,
            seen: Vec::new(),
        });
        manager.add(pos(0, 64, 0), PoiKind::Home);
        assert!(
            manager
                .take(|_| true, |_, _| true, pos(0, 64, 0), 8, 1)
                .is_none()
        );
        assert_eq!(manager.free_tickets(pos(0, 64, 0)), Some(1));
        assert_eq!(manager.hooks().seen, [(PoiKind::Home, pos(0, 64, 0), 1)]);
    }

    // --- village distance -------------------------------------------------------------------

    #[test]
    fn m11e_po_sections_to_village_is_chebyshev_distance() {
        let mut manager = PoiManager::new();
        let bell = pos(8, 64, 8);
        manager.add(bell, PoiKind::Meeting);
        // Unoccupied meeting points are not village centers.
        assert_eq!(manager.sections_to_village(SectionPos::new(0, 4, 0)), 7);
        manager.take(|k| k == PoiKind::Meeting, |_, _| true, bell, 8, 1);
        assert_eq!(manager.sections_to_village(SectionPos::new(0, 4, 0)), 0);
        assert_eq!(manager.sections_to_village(SectionPos::new(1, 4, 0)), 1);
        assert_eq!(manager.sections_to_village(SectionPos::new(5, 4, -5)), 5);
        // Paper counts the sixth section too; vanilla's tracker stops at five.
        assert_eq!(manager.sections_to_village(SectionPos::new(6, 4, -6)), 6);
        assert!(manager.is_close_to_village(pos(104, 64, 0), 6));
        assert!(!manager.is_close_to_village(pos(120, 64, 0), 6));
        assert_eq!(manager.sections_to_village(SectionPos::new(7, 4, 0)), 7);
        assert!(manager.is_close_to_village(pos(16, 64, 0), 1));
        assert!(!manager.is_close_to_village(pos(16, 64, 0), 0));
        assert!(
            !manager.is_close_to_village(pos(0, 64, 0), 7),
            "only 6 is a village distance"
        );
        // A village POI in an unloaded section is not a source.
        assert_eq!(manager.sections_to_village(SectionPos::new(100, 4, 100)), 7);
    }

    // --- block consistency ------------------------------------------------------------------

    #[test]
    fn m11e_po_check_consistency_rebuilds_and_creates() {
        let mut manager = PoiManager::new();
        let section_pos = SectionPos::new(0, 4, 0);
        // Absent and the palette may hold a POI: created, records from the blocks.
        manager.check_consistency_with_blocks(section_pos, true, |out| {
            out(pos(1, 70, 2), PoiKind::Home);
        });
        assert_eq!(manager.get_type(pos(1, 70, 2)), Some(PoiKind::Home));
        // Absent and the palette cannot: nothing is created.
        manager.check_consistency_with_blocks(SectionPos::new(5, 4, 5), false, |_| {
            panic!("the blocks are not walked")
        });
        assert!(manager.section(SectionPos::new(5, 4, 5)).is_none());
        // A stored invalid section keeps the ticket of a surviving position.
        let mut section = PoiSection::restored(false);
        section.add(pos(1, 70, 2), PoiKind::Home);
        manager.insert_section(section_pos, section);
        manager
            .section_mut(section_pos)
            .unwrap()
            .acquire(pos(1, 70, 2));
        manager.check_consistency_with_blocks(section_pos, true, |out| {
            out(pos(1, 70, 2), PoiKind::Home);
            out(pos(2, 70, 2), PoiKind::Home);
        });
        assert_eq!(manager.free_tickets(pos(1, 70, 2)), Some(0));
        assert_eq!(manager.free_tickets(pos(2, 70, 2)), Some(1));
        // A stored valid section is trusted.
        manager.check_consistency_with_blocks(section_pos, true, |_| {
            panic!("valid sections are trusted")
        });
    }

    // --- the OR oracle digest -----------------------------------------------------------------

    /// The OR `PoiGolden` capture (`m11e_poi.digest`): each entry is
    /// `<key>#<occurrence> <hash>`, the hash being the first 8 bytes of SHA-256 over the
    /// canonical output line.
    const POI_DIGEST: &str = include_str!("../entity/ai/testdata/m11e_poi.digest");

    fn digest_entries() -> Vec<(&'static str, &'static str)> {
        POI_DIGEST
            .lines()
            .filter(|line| !line.starts_with('#') && !line.is_empty())
            .map(|line| line.rsplit_once(' ').expect("key and hash"))
            .collect()
    }

    fn sha16(line: &str) -> String {
        use sha2::{Digest, Sha256};
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let digest = Sha256::digest(line.as_bytes());
        let mut out = String::with_capacity(16);
        for byte in digest.iter().take(8) {
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0xf)]));
        }
        out
    }

    fn type_name(kind: PoiKind) -> &'static str {
        kind.name()
            .strip_prefix("minecraft:")
            .unwrap_or(kind.name())
    }

    fn rel_name(pos: BlockPos) -> String {
        format!("{},{},{}", pos.x, pos.y, pos.z)
    }

    fn records(manager: &PoiManager, center: BlockPos, radius: i32) -> String {
        let rows: Vec<String> = manager
            .get_in_range(|_| true, center, radius, Occupancy::Any)
            .into_iter()
            .map(|record| {
                format!(
                    "{}:{}:free={}:occ={}",
                    rel_name(record.pos()),
                    type_name(record.kind()),
                    record.free_tickets(),
                    i32::from(u8::from(record.is_occupied()))
                )
            })
            .collect();
        if rows.is_empty() {
            "-".to_owned()
        } else {
            rows.join(";")
        }
    }

    fn raw_order(manager: &PoiManager, center: BlockPos, radius: i32) -> String {
        let rows: Vec<String> = manager
            .get_in_range(|_| true, center, radius, Occupancy::Any)
            .into_iter()
            .map(|record| rel_name(record.pos()))
            .collect();
        if rows.is_empty() {
            "-".to_owned()
        } else {
            rows.join(",")
        }
    }

    fn counts(manager: &PoiManager, center: BlockPos, radius: i32) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        for (occupancy, name) in [
            (Occupancy::HasSpace, "HAS_SPACE"),
            (Occupancy::IsOccupied, "IS_OCCUPIED"),
            (Occupancy::Any, "ANY"),
        ] {
            write!(
                out,
                "{name}={};",
                manager.count_in_range(|_| true, center, radius, occupancy)
            )
            .unwrap();
        }
        out
    }

    /// `villageLevels`: the 15×15 section grid around the center section (rows by dz, then
    /// dx), each level as one digit. The capture is from the vanilla jar, which reads 7 six
    /// sections away where Paper reads 6.
    fn village_levels(manager: &PoiManager) -> String {
        let center = SectionPos::new(1, 0, 1);
        let mut rows = Vec::new();
        for dz in -7..=7 {
            let mut row = String::new();
            for dx in -7..=7 {
                let level = manager.sections_to_village(SectionPos::new(
                    center.x + dx,
                    center.y,
                    center.z + dz,
                ));
                let level = if level == 6 { 7 } else { level };
                row.push(char::from_digit(u32::try_from(level).unwrap(), 10).unwrap());
            }
            rows.push(row);
        }
        rows.join("/")
    }

    /// Replays `PoiGolden.manager` and returns its `P` lines in order.
    #[allow(
        clippy::too_many_lines,
        reason = "one linear replay of the oracle scenario"
    )]
    fn poi_manager_oracle_lines() -> Vec<String> {
        let center = pos(16, 0, 16);
        let (bed1, bed2) = (pos(2, 0, 2), pos(3, 0, 2));
        let (bell, farm, lib) = (pos(20, 0, 20), pos(5, 0, 21), pos(21, 0, 5));
        let mut manager = PoiManager::new();
        for (at, kind) in [
            (bed1, PoiKind::Home),
            (bed2, PoiKind::Home),
            (bell, PoiKind::Meeting),
            (farm, PoiKind::Farmer),
            (lib, PoiKind::Librarian),
        ] {
            manager.add(at, kind);
        }
        let mut lines: Vec<String> = vec![format!("P add state={}", records(&manager, center, 48))];
        lines.push(format!(
            "P exists home={} farmer={} meeting@farm={} type@lib={}",
            manager.exists_at_position(PoiKind::Home, bed1).unwrap(),
            manager.exists_at_position(PoiKind::Farmer, farm).unwrap(),
            manager.exists_at_position(PoiKind::Meeting, farm).unwrap(),
            manager.get_type(lib).map_or("-", type_name)
        ));
        lines.push(format!("P counts r=8 {}", counts(&manager, center, 8)));
        lines.push(format!("P counts r=48 {}", counts(&manager, center, 48)));
        lines.push(format!(
            "P rawOrder r=48 {}",
            raw_order(&manager, center, 48)
        ));
        lines.push(format!(
            "P closest home={}",
            manager
                .find_closest(|kind| kind == PoiKind::Home, center, 48, Occupancy::Any)
                .map_or_else(|| "-".to_owned(), rel_name)
        ));
        for seed in 0..8 {
            let mut random = LegacyRandom::new(seed);
            let picked = manager.get_random(
                |kind| kind == PoiKind::Home,
                |_| true,
                Occupancy::Any,
                center,
                48,
                &mut random,
            );
            lines.push(format!(
                "P random seed={seed} home={} next={:x}",
                picked.map_or_else(|| "-".to_owned(), rel_name),
                random.next_long()
            ));
        }
        for index in 0..5 {
            let taken = manager.take(|kind| kind == PoiKind::Home, |_, _| true, center, 48, 0);
            lines.push(format!(
                "P take {index} pos={} state={}",
                taken.map_or_else(|| "-".to_owned(), |ticket| rel_name(ticket.pos)),
                records(&manager, center, 48)
            ));
        }
        for label in ["bed1", "bed1-again"] {
            lines.push(format!(
                "P release {label}={} state={}",
                manager.release(bed1, 0).unwrap(),
                records(&manager, center, 48)
            ));
        }
        lines.push(format!("P village before={}", village_levels(&manager)));
        manager.add(bell, PoiKind::Meeting);
        lines.push(format!("P village bell-repos={}", village_levels(&manager)));
        manager.remove(bell);
        lines.push(format!(
            "P village after-remove={}",
            village_levels(&manager)
        ));
        manager.remove(bed2);
        lines.push(format!(
            "P remove bed2 state={}",
            records(&manager, center, 48)
        ));
        for label in ["bed2", "bed2-again"] {
            lines.push(format!(
                "P readd {label}={} state={}",
                manager.add(bed2, PoiKind::Home).is_some(),
                records(&manager, center, 48)
            ));
        }
        lines
    }

    /// Checks every line against the committed digest, keyed by its first three tokens and
    /// occurrence.
    fn check_poi_digest(lines: &[String]) {
        let entries = digest_entries();
        for line in lines {
            let base: Vec<&str> = line.split(' ').take(3).collect();
            let key = format!("{}#1", base.join(" "));
            let expected = entries
                .iter()
                .find(|(candidate, _)| *candidate == key)
                .map_or_else(|| panic!("no digest entry for {key}"), |(_, hash)| *hash);
            assert_eq!(sha16(line), expected, "{line}");
        }
    }

    /// The `P` lines of the OR capture: the `PoiManager` state machine. The `C`/`T` brain lines
    /// belong to the villager behavior packages.
    #[test]
    fn m11e_po_manager_matches_the_oracle_digest() {
        let lines = poi_manager_oracle_lines();
        check_poi_digest(&lines);
        assert_eq!(lines.len(), 27, "every P line of the oracle is replayed");
        let oracle_p = digest_entries()
            .iter()
            .filter(|(key, _)| key.starts_with("P "))
            .count();
        assert_eq!(oracle_p, 27, "and none is left unchecked");
    }

    #[test]
    fn m11e_po_get_in_chunk_walks_sections_from_the_bottom() {
        let mut manager = PoiManager::new();
        manager.insert_section(
            SectionPos::new(0, 5, 0),
            section_with(&[(pos(1, 80, 1), PoiKind::Home)]),
        );
        manager.insert_section(
            SectionPos::new(0, 3, 0),
            section_with(&[(pos(1, 48, 1), PoiKind::Meeting)]),
        );
        let records = manager.get_in_chunk(|_| true, ChunkPos::new(0, 0), Occupancy::Any);
        assert_eq!(
            records.iter().map(|r| r.pos).collect::<Vec<_>>(),
            [pos(1, 48, 1), pos(1, 80, 1)]
        );
    }
}
