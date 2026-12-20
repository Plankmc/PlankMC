//! The POI index on the application side (M11e SK-W, filled by PO): [`PoiLevel`], the per-level
//! owner of the game's [`PoiManager`] and the wiring between chunks and that manager.
//!
//! The lifecycle mirrors vanilla's `PoiManager` around `ServerLevel`:
//!
//! * [`PoiLevel::load_section`] puts a chunk's stored sections (from its `poi/` record) in the
//!   index before its blocks are read: valid sections are trusted, invalid ones are rebuilt;
//! * [`PoiLevel::on_chunk_ready`] reconciles every section of a FULL chunk with its blocks
//!   (`PoiManager.checkConsistencyWithBlocks`): absent sections are created from the palette,
//!   invalid stored sections are rebuilt keeping their tickets, valid ones are left alone;
//! * [`PoiLevel::on_block_changed`] keeps the records of a loaded chunk current
//!   (`ServerLevel.updatePOIOnBlockStateChange`);
//! * [`PoiLevel::reconcile_chunk`] frees a loaded chunk's tickets that no living
//!   villager remembers, once its villagers have joined the store (a repair for
//!   tickets an older build took without a holder; see the game manager);
//! * [`PoiLevel::dirty_sections`] and [`PoiLevel::on_chunk_unload`] hand the changed sections
//!   back, which the caller stores with the chunk's POI record (valid sections with their
//!   tickets).
//!
//! The villager-facing queries ([`PoiLevel::acquire_job_site`], [`PoiLevel::acquire_home`],
//! [`PoiLevel::acquire_meeting`], [`PoiLevel::sections_to_village`]) go through the manager, so
//! they see the same sections and ticket counts.

use plank_game::entity::mob::kinds::villager::PoiClaim;
use plank_game::village::poi::{
    Occupancy, PoiKind, PoiManager, PoiRecord, PoiSection, PoiSectionData, TakenTicket,
};
use plank_ports::{
    ChunkKey, PoiLoadResult, PoiRecordSave, PoiSave, PoiSectionSave, StorageError, WorldStorage,
};
use plank_types::{BlockPos, ChunkPos, SectionPos};
use plank_world::{Chunk, Palette};
use rustc_hash::FxHashSet;

/// The per-level POI view: the loaded sections of the chunks read so far.
#[derive(Debug, Default)]
pub(crate) struct PoiLevel {
    manager: PoiManager,
    /// The chunks whose stored record was refused or unreadable: never written back.
    refused: FxHashSet<ChunkPos>,
    /// The chunks already asked from the chunk source for a POI search (vanilla's
    /// `loadedChunks`).
    requested: FxHashSet<ChunkPos>,
    /// Places given back while their records were not loaded.
    releases: Vec<PoiClaim>,
    /// Records of chunks that were only read to give a place back, waiting to be stored.
    released: Vec<(ChunkKey, PoiSave)>,
    /// Whether this world may be repaired at all: a Plank build saved it before (its
    /// brand is in `level.dat`) and the one-time repair record is absent. Set once at
    /// level open; worlds the official server or Paper wrote are never eligible.
    repair_eligible: bool,
    /// Whether the repair ran in this session and the record still has to reach the
    /// next save (see [`PoiLevel::poi_repair_done_pending`]).
    repair_ran: bool,
}

impl PoiLevel {
    /// An empty level.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The POI types present in the loaded sections, in registry order.
    pub(crate) fn kinds(&self) -> Vec<PoiKind> {
        PoiKind::ALL
            .into_iter()
            .filter(|kind| {
                self.manager
                    .sections()
                    .any(|(_, section)| !section.records(|k| k == *kind, Occupancy::Any).is_empty())
            })
            .collect()
    }

    /// The game manager (queries and tickets).
    pub(crate) fn manager(&self) -> &PoiManager {
        &self.manager
    }

    /// The game manager, mutably.
    pub(crate) fn manager_mut(&mut self) -> &mut PoiManager {
        &mut self.manager
    }

    /// Whether the chunk at `pos` is loaded in the index.
    pub(crate) fn is_chunk_loaded(&self, pos: ChunkPos) -> bool {
        self.manager.is_chunk_loaded(pos)
    }

    /// Puts one stored section of a chunk in the index (`SectionStorage.onSectionLoad`).
    pub(crate) fn load_section(&mut self, pos: ChunkPos, y: i32, data: PoiSectionData) {
        self.manager.mark_loaded(pos);
        self.manager
            .insert_section(SectionPos::new(pos.x, y, pos.z), PoiSection::unpack(data));
    }

    /// A chunk became FULL: reconciles every section with its blocks.
    ///
    /// For each section from the chunk's bottom, in order: the palette check then, when it may
    /// hold a point of interest (or the stored section is invalid), every block in
    /// `SectionPos.blocksInside` order (X fastest, then Y, then Z). A valid stored section is
    /// never walked.
    pub(crate) fn on_chunk_ready(&mut self, chunk: &Chunk) {
        let pos = chunk.pos();
        self.manager.mark_loaded(pos);
        let min_section = chunk.min_section_y();
        for (index, blocks) in chunk.sections().iter().enumerate() {
            let y = min_section + i32::try_from(index).unwrap_or(0);
            let section_pos = SectionPos::new(pos.x, y, pos.z);
            let may_have = palette_may_have_poi(blocks.blocks().palette());
            self.manager
                .check_consistency_with_blocks(section_pos, may_have, |out| {
                    // `SectionPos.blocksInside`: X fastest, then Y, then Z.
                    for z in 0..16usize {
                        for local_y in 0..16usize {
                            for x in 0..16usize {
                                let state = blocks.block(x, local_y, z);
                                if let Some(kind) = PoiKind::for_state(state) {
                                    out(point(pos, x, y, local_y, z), kind);
                                }
                            }
                        }
                    }
                });
        }
        self.run_releases(pos);
    }

    /// Whether the one-time POI ticket repair may run on this world (see the field).
    pub(crate) fn set_poi_repair_eligible(&mut self, eligible: bool) {
        self.repair_eligible = eligible;
    }

    /// Whether the repair is eligible on this world.
    pub(crate) fn poi_repair_eligible(&self) -> bool {
        self.repair_eligible
    }

    /// Whether the repair ran in this session: the next level save records it, so it
    /// never runs twice on one world.
    pub(crate) fn poi_repair_done_pending(&self) -> bool {
        self.repair_ran
    }

    /// The chunk's villagers are in the store: frees the tickets of its records that
    /// no living villager remembers (the repair [`PoiManager::reconcile_chunk`] does;
    /// see there). Returns the number of tickets freed.
    ///
    /// Gated to the one-time repair: on a world that is not eligible (never branded
    /// by Plank, or the repair already recorded) nothing is freed and nothing is
    /// recorded. The caller also waits until the chunk's neighbourhood is loaded, so
    /// a holder in a nearby unloaded chunk is counted before any ticket is freed.
    pub(crate) fn reconcile_chunk(&mut self, pos: ChunkPos, claims: &[PoiClaim]) -> usize {
        if !self.repair_eligible {
            return 0;
        }
        let freed = self.manager.reconcile_chunk(pos, claims);
        self.repair_ran = true;
        freed
    }

    /// A block of a loaded chunk changed from `old` to `new` (vanilla's
    /// `updatePOIOnBlockStateChange`): the old point of interest is removed and the new one
    /// added.
    pub(crate) fn on_block_changed(&mut self, pos: BlockPos, old: u16, new: u16) {
        if !self.manager.is_chunk_loaded(pos.chunk()) {
            return;
        }
        let old_kind = PoiKind::for_state(old);
        let new_kind = PoiKind::for_state(new);
        if old_kind == new_kind {
            return;
        }
        if old_kind.is_some() {
            self.manager.remove(pos);
        }
        if let Some(kind) = new_kind {
            self.manager.add(pos, kind);
        }
    }

    /// `PoiManager.ensureLoadedAndValid`: the chunks to ask the chunk source for (at `EMPTY`)
    /// before searching around `center`, so their stored sections are read (a valid section is
    /// trusted, an invalid one is rebuilt once its blocks are there).
    ///
    /// The sections are those of the chunks within `radius / 16` of the center chunk and of
    /// the section Y layers within `radius` of the center's section (the level height is not
    /// known here; no search reads further). Each chunk is asked once per level, like
    /// vanilla's `loadedChunks` set, in `SectionPos.aroundChunk` order (X fastest, then Y,
    /// then Z).
    pub(crate) fn ensure_loaded_and_valid(
        &mut self,
        center: BlockPos,
        radius: i32,
    ) -> Vec<ChunkPos> {
        let chunk_radius = radius.div_euclid(16);
        let center_section = center.section();
        let mut request = Vec::new();
        for z in (center_section.z - chunk_radius)..=(center_section.z + chunk_radius) {
            for x in (center_section.x - chunk_radius)..=(center_section.x + chunk_radius) {
                for y in (center_section.y - chunk_radius)..=(center_section.y + chunk_radius) {
                    let pos = SectionPos::new(x, y, z);
                    if self.manager.section(pos).is_some_and(PoiSection::is_valid) {
                        continue;
                    }
                    let chunk = pos.chunk();
                    if self.requested.insert(chunk) {
                        request.push(chunk);
                    }
                }
            }
        }
        request
    }

    /// The changed sections of chunk `pos` (their dirty flag is cleared), in section Y order,
    /// for a save that keeps the chunk loaded.
    pub(crate) fn dirty_sections(&mut self, pos: ChunkPos) -> Vec<(i32, PoiSectionData)> {
        let mut ys: Vec<i32> = self
            .manager
            .sections()
            .filter(|(section, _)| section.chunk() == pos)
            .map(|(section, _)| section.y)
            .collect();
        ys.sort_unstable();
        let mut changed = Vec::new();
        for y in ys {
            let Some(section) = self.manager.section_mut(SectionPos::new(pos.x, y, pos.z)) else {
                continue;
            };
            if section.take_dirty() {
                changed.push((y, section.pack()));
            }
        }
        changed
    }

    /// The chunk at `pos` unloads: its sections leave the index and the changed ones are
    /// handed back for its POI record, in section Y order.
    pub(crate) fn on_chunk_unload(&mut self, pos: ChunkPos) -> Vec<(i32, PoiSectionData)> {
        self.manager.mark_unloaded(pos);
        // Places that still wait for records the chunk never had.
        self.releases.retain(|claim| claim.pos.chunk() != pos);
        let refused = self.refused.remove(&pos);
        let mut ys: Vec<i32> = self
            .manager
            .sections()
            .filter(|(section, _)| section.chunk() == pos)
            .map(|(section, _)| section.y)
            .collect();
        ys.sort_unstable();
        let mut changed = Vec::new();
        for y in ys {
            let Some(mut section) = self
                .manager
                .remove_section(SectionPos::new(pos.x, y, pos.z))
            else {
                continue;
            };
            if !refused && section.take_dirty() {
                changed.push((y, section.pack()));
            }
        }
        changed
    }

    // --- storage ---------------------------------------------------------------------------

    /// Takes the POI record a chunk was loaded with, before [`PoiLevel::on_chunk_ready`]: the stored sections enter the index with their validity flag
    /// and known records (unknown types stay on disk). A refused or unreadable record marks the
    /// chunk so nothing is ever written back to it.
    pub(crate) fn on_poi_loaded(&mut self, key: ChunkKey, result: PoiLoadResult) {
        match result {
            PoiLoadResult::Loaded(sections) => {
                self.manager.mark_loaded(key.pos);
                for section in sections {
                    let data = PoiSectionData {
                        valid: section.valid,
                        records: section
                            .records
                            .iter()
                            .filter_map(|record| {
                                let kind = PoiKind::from_name(&record.kind)?;
                                Some(PoiRecord::restored(record.pos, kind, record.free_tickets))
                            })
                            .collect(),
                    };
                    self.manager.insert_section(
                        SectionPos::new(key.pos.x, section.y, key.pos.z),
                        PoiSection::unpack(data),
                    );
                }
                self.run_releases(key.pos);
            }
            PoiLoadResult::Missing => {}
            PoiLoadResult::Refused { .. } | PoiLoadResult::Corrupt { .. } => {
                self.refused.insert(key.pos);
            }
        }
    }

    /// Hands a chunk's changed sections to storage (they are drained), unless its record was
    /// refused or unreadable; returns the save request's number when one was handed over.
    pub(crate) fn save_poi(&mut self, storage: &dyn WorldStorage, key: ChunkKey) -> Option<u64> {
        if self.refused.contains(&key.pos) {
            return None;
        }
        let sections = self.dirty_sections(key.pos);
        if sections.is_empty() {
            return None;
        }
        Some(storage.save_poi(key, poi_save(&sections)))
    }

    /// The chunk at `pos` unloads: its sections leave the index and the changed ones are
    /// saved for its POI record. Returns the save request's number when one was handed over.
    pub(crate) fn unload_poi(&mut self, storage: &dyn WorldStorage, key: ChunkKey) -> Option<u64> {
        let sections = self.on_chunk_unload(key.pos);
        if sections.is_empty() {
            return None;
        }
        Some(storage.save_poi(key, poi_save(&sections)))
    }

    /// A POI save failed: a permanent failure stops further writes of this chunk's record for
    /// the session (stored points inconsistent with the terrain are not replaced with stale
    /// ones); an I/O failure is kept by storage and needs nothing here.
    pub(crate) fn on_save_failed(&mut self, pos: ChunkPos, error: &StorageError) {
        if error.kind.is_permanent() {
            self.refused.insert(pos);
        }
    }

    // --- places given back while not loaded ----------------------------------------------------

    /// Gives a place back when the records of its chunk are loaded.
    pub(crate) fn release_when_loaded(&mut self, claim: PoiClaim) {
        self.releases.push(claim);
    }

    /// The chunks with places that still wait for their records.
    pub(crate) fn waiting_releases(&self) -> Vec<ChunkPos> {
        self.releases
            .iter()
            .map(|claim| claim.pos.chunk())
            .collect()
    }

    /// The records of `chunk` are loaded: gives back the places that waited for them.
    fn run_releases(&mut self, chunk: ChunkPos) {
        let manager = &mut self.manager;
        self.releases
            .retain(|claim| claim.pos.chunk() != chunk || !claim.release_in(manager));
    }

    /// The chunk `key` was read but is not kept: gives back its places in the stored record,
    /// which [`PoiLevel::write_released`] stores.
    pub(crate) fn release_stored(&mut self, key: ChunkKey, stored: PoiLoadResult) {
        let (here, elsewhere): (Vec<_>, Vec<_>) = std::mem::take(&mut self.releases)
            .into_iter()
            .partition(|claim| claim.pos.chunk() == key.pos);
        self.releases = elsewhere;
        if here.is_empty() {
            return;
        }
        // A level of its own: the sections never enter the live index.
        let mut read = Self::new();
        read.releases = here;
        read.on_poi_loaded(key, stored);
        let sections = read.on_chunk_unload(key.pos);
        if !sections.is_empty() {
            self.released.push((key, poi_save(&sections)));
        }
    }

    /// Stores the records [`PoiLevel::release_stored`] changed.
    pub(crate) fn write_released(&mut self, storage: &dyn WorldStorage) {
        for (key, save) in self.released.drain(..) {
            storage.save_poi(key, save);
        }
    }

    // --- queries ---------------------------------------------------------------------------

    /// The section level in the village distance index (`PoiManager.sectionsToVillage`).
    pub(crate) fn sections_to_village(&self, pos: BlockPos) -> i32 {
        self.manager.sections_to_village(pos.section())
    }

    /// Whether `pos` is within `distance` sections of a village center.
    pub(crate) fn is_close_to_village(&self, pos: BlockPos, distance: i32) -> bool {
        self.manager.is_close_to_village(pos, distance)
    }

    /// The type of the point of interest at `pos`.
    pub(crate) fn get_type(&self, pos: BlockPos) -> Option<PoiKind> {
        self.manager.get_type(pos)
    }

    /// The free tickets at `pos`.
    pub(crate) fn free_tickets(&self, pos: BlockPos) -> Option<i32> {
        self.manager.free_tickets(pos)
    }

    /// Claims a free point of interest of an accepted type near `center`.
    pub(crate) fn take(
        &mut self,
        predicate: impl Fn(PoiKind) -> bool,
        filter: impl Fn(PoiKind, BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        entity: i32,
    ) -> Option<TakenTicket> {
        self.manager.take(predicate, filter, center, radius, entity)
    }

    /// Returns a claimed ticket.
    pub(crate) fn release(&mut self, pos: BlockPos, entity: i32) -> Option<bool> {
        self.manager.release(pos, entity)
    }

    /// Claims a job site (`AcquirePoi` for `JOB_SITE`).
    pub(crate) fn acquire_job_site(
        &mut self,
        center: BlockPos,
        radius: i32,
        entity: i32,
    ) -> Option<TakenTicket> {
        self.take(PoiKind::is_job_site, |_, _| true, center, radius, entity)
    }

    /// Claims a bed head (`AcquirePoi` for `HOME`; bed validity itself is the block's).
    pub(crate) fn acquire_home(
        &mut self,
        center: BlockPos,
        radius: i32,
        entity: i32,
    ) -> Option<TakenTicket> {
        self.take(
            |kind| kind == PoiKind::Home,
            |_, _| true,
            center,
            radius,
            entity,
        )
    }

    /// Claims a meeting point (`AcquirePoi` for `MEETING_POINT`).
    pub(crate) fn acquire_meeting(
        &mut self,
        center: BlockPos,
        radius: i32,
        entity: i32,
    ) -> Option<TakenTicket> {
        self.take(
            |kind| kind == PoiKind::Meeting,
            |_, _| true,
            center,
            radius,
            entity,
        )
    }
}

/// The absolute position of local `(x, y, z)` in the section at global section Y
/// `section_y` of chunk `chunk`.
fn point(chunk: ChunkPos, x: usize, section_y: i32, y: usize, z: usize) -> BlockPos {
    BlockPos::new(
        (chunk.x << 4) + i32::try_from(x).unwrap_or(0),
        (section_y << 4) + i32::try_from(y).unwrap_or(0),
        (chunk.z << 4) + i32::try_from(z).unwrap_or(0),
    )
}

/// The sections as one save.
fn poi_save(sections: &[(i32, PoiSectionData)]) -> PoiSave {
    PoiSave {
        sections: sections
            .iter()
            .map(|(y, data)| section_save(*y, data))
            .collect(),
    }
}

/// One game section as stored.
fn section_save(y: i32, data: &PoiSectionData) -> PoiSectionSave {
    PoiSectionSave {
        y,
        valid: data.valid,
        records: data
            .records
            .iter()
            .map(|record| PoiRecordSave {
                pos: record.pos(),
                kind: record.kind().name().to_owned(),
                free_tickets: record.free_tickets(),
            })
            .collect(),
    }
}

/// The palette check of a section (`PoiTypes::hasPoi` over its states).
fn palette_may_have_poi(palette: &Palette) -> bool {
    let has = |id: u32| u16::try_from(id).is_ok_and(PoiKind::is_poi_state);
    match palette {
        Palette::Single(id) => has(*id),
        Palette::Indirect(ids) => ids.iter().any(|id| has(*id)),
        Palette::Global => true,
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_possible_truncation
)]
mod tests {
    use plank_data::dimension::dimension_type;
    use plank_game::village::poi::{Occupancy, PoiRecord};

    use super::*;

    fn overworld() -> &'static plank_data::dimension::DimensionType {
        plank_mojang::testing::install_registries().expect("official server jar");
        dimension_type("minecraft:overworld").unwrap()
    }

    fn chunk(pos: ChunkPos) -> Chunk {
        Chunk::empty(pos, overworld(), 0)
    }

    fn state(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap()
    }

    fn bed_head() -> u16 {
        plank_data::blocks::block_of_state(state("minecraft:red_bed"))
            .unwrap()
            .state_with(&[("part", "head")])
            .unwrap()
    }

    fn section_data(records: &[(BlockPos, PoiKind, i32)], valid: bool) -> PoiSectionData {
        PoiSectionData {
            valid,
            records: records
                .iter()
                .map(|&(pos, kind, free)| PoiRecord::restored(pos, kind, free))
                .collect(),
        }
    }

    #[test]
    fn m11e_po_ready_chunk_scans_poi_blocks_in_order() {
        let pos = ChunkPos::new(0, 0);
        let mut chunk = chunk(pos);
        chunk.set_block_state(1, 70, 2, bed_head());
        chunk.set_block_state(3, 70, 4, state("minecraft:bell"));
        let mut level = PoiLevel::new();
        level.on_chunk_ready(&chunk);
        assert_eq!(level.get_type(BlockPos::new(1, 70, 2)), Some(PoiKind::Home));
        assert_eq!(
            level.get_type(BlockPos::new(3, 70, 4)),
            Some(PoiKind::Meeting)
        );
        assert_eq!(level.free_tickets(BlockPos::new(3, 70, 4)), Some(32));
        assert_eq!(level.kinds(), vec![PoiKind::Home, PoiKind::Meeting]);
    }

    #[test]
    fn m11e_po_stored_valid_sections_are_trusted_and_invalid_ones_rebuilt() {
        let pos = ChunkPos::new(0, 0);
        let mut chunk = chunk(pos);
        chunk.set_block_state(1, 70, 2, bed_head());
        chunk.set_block_state(2, 70, 2, state("minecraft:bell"));
        let mut level = PoiLevel::new();
        // One valid stored record at 2,70,2 with a taken ticket: the section is trusted, so
        // the bed at 1,70,2 is not added.
        level.load_section(
            pos,
            4,
            section_data(&[(BlockPos::new(2, 70, 2), PoiKind::Meeting, 31)], true),
        );
        level.on_chunk_ready(&chunk);
        assert_eq!(level.get_type(BlockPos::new(1, 70, 2)), None);
        assert_eq!(level.free_tickets(BlockPos::new(2, 70, 2)), Some(31));

        // An invalid stored section is rebuilt: the bed keeps its position and ticket, the
        // bell is added.
        let mut level = PoiLevel::new();
        level.load_section(
            pos,
            4,
            section_data(&[(BlockPos::new(1, 70, 2), PoiKind::Home, 0)], false),
        );
        level.on_chunk_ready(&chunk);
        assert_eq!(level.get_type(BlockPos::new(1, 70, 2)), Some(PoiKind::Home));
        assert_eq!(level.free_tickets(BlockPos::new(1, 70, 2)), Some(0));
        assert_eq!(
            level.get_type(BlockPos::new(2, 70, 2)),
            Some(PoiKind::Meeting)
        );
    }

    #[test]
    fn m11e_po_block_changes_add_and_remove() {
        let pos = ChunkPos::new(0, 0);
        let mut chunk = chunk(pos);
        chunk.set_block_state(1, 70, 2, bed_head());
        let mut level = PoiLevel::new();
        level.on_chunk_ready(&chunk);
        let bed = BlockPos::new(1, 70, 2);
        assert_eq!(level.get_type(bed), Some(PoiKind::Home));
        level.on_block_changed(bed, bed_head(), state("minecraft:bell"));
        assert_eq!(level.get_type(bed), Some(PoiKind::Meeting));
        level.on_block_changed(bed, state("minecraft:bell"), state("minecraft:air"));
        assert_eq!(level.get_type(bed), None);
        level.on_block_changed(bed, state("minecraft:air"), state("minecraft:stone"));
        assert_eq!(level.get_type(bed), None);
    }

    #[test]
    fn m11e_po_unload_returns_dirty_sections_and_reload_keeps_tickets() {
        let pos = ChunkPos::new(0, 0);
        let mut chunk = chunk(pos);
        chunk.set_block_state(1, 70, 2, bed_head());
        let mut level = PoiLevel::new();
        level.on_chunk_ready(&chunk);
        let bed = BlockPos::new(1, 70, 2);
        level.acquire_home(bed, 8, 1).unwrap();
        assert_eq!(level.free_tickets(bed), Some(0));
        let saved = level.on_chunk_unload(pos);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].0, 4);
        assert_eq!(saved[0].1.records[0].free_tickets(), 0);

        // Reload from the saved section: the ticket is still taken.
        let mut level = PoiLevel::new();
        level.load_section(pos, 4, saved[0].1.clone());
        level.on_chunk_ready(&chunk);
        assert_eq!(level.free_tickets(bed), Some(0));
        assert_eq!(level.release(bed, 1), Some(true));
        assert_eq!(level.free_tickets(bed), Some(1));
        assert_eq!(level.on_chunk_unload(pos).len(), 1);
    }

    /// A workstation whose only ticket was taken by an older build's wrong claim (the
    /// holder's memory was erased without a release, so the saved record has no free
    /// ticket) becomes claimable again when the chunk's tickets are reconciled against
    /// the living villagers' memories at load; a ticket a villager still holds as its
    /// job site stays taken.
    #[test]
    fn a_leaked_workstation_ticket_is_claimable_after_load() {
        use plank_game::entity::ai::brain::memory::MemoryId;

        let profession = |name: &str| {
            plank_data::registry::static_registry("minecraft:villager_profession")
                .unwrap()
                .id_of(name)
                .unwrap()
        };
        let pos = ChunkPos::new(0, 0);
        let composter = BlockPos::new(1, 70, 2);
        let farmer_claim = PoiClaim {
            pos: composter,
            memory: MemoryId::JobSite,
            profession: profession("minecraft:farmer"),
            villager: 7,
        };

        let mut chunk = chunk(pos);
        chunk.set_block_state(1, 70, 2, state("minecraft:composter"));

        // No living villager remembers the composter: the leaked ticket is freed and
        // the workstation can be claimed again. The world is an old Plank world (the
        // repair is eligible) and the chunk's neighbourhood is loaded.
        let mut level = PoiLevel::new();
        level.set_poi_repair_eligible(true);
        level.load_section(
            pos,
            4,
            section_data(&[(composter, PoiKind::Farmer, 0)], true),
        );
        level.on_chunk_ready(&chunk);
        assert_eq!(level.free_tickets(composter), Some(0));
        assert_eq!(level.reconcile_chunk(pos, &[]), 1);
        assert_eq!(level.free_tickets(composter), Some(1));
        assert!(
            level.acquire_job_site(composter, 8, 3).is_some(),
            "the freed workstation is claimable"
        );

        // A farmer still holding the composter as his job site keeps its ticket.
        let mut level = PoiLevel::new();
        level.set_poi_repair_eligible(true);
        level.load_section(
            pos,
            4,
            section_data(&[(composter, PoiKind::Farmer, 0)], true),
        );
        level.on_chunk_ready(&chunk);
        assert_eq!(level.reconcile_chunk(pos, &[farmer_claim]), 0);
        assert_eq!(level.free_tickets(composter), Some(0));
        assert!(
            level.acquire_job_site(composter, 8, 3).is_none(),
            "the held workstation stays taken"
        );
    }

    /// A world no Plank build ever wrote (no Plank brand in its `level.dat`) is never
    /// repaired: a holderless-looking taken ticket stays taken even though no loaded
    /// villager remembers it, because its holder may sit in an unloaded chunk of a
    /// Paper or vanilla world, where such a ticket is not a leak.
    #[test]
    fn a_world_without_the_plank_marker_keeps_its_tickets() {
        let pos = ChunkPos::new(0, 0);
        let composter = BlockPos::new(1, 70, 2);
        let mut chunk = chunk(pos);
        chunk.set_block_state(1, 70, 2, state("minecraft:composter"));
        let mut level = PoiLevel::new();
        level.load_section(
            pos,
            4,
            section_data(&[(composter, PoiKind::Farmer, 0)], true),
        );
        level.on_chunk_ready(&chunk);
        assert_eq!(level.free_tickets(composter), Some(0));
        assert_eq!(level.reconcile_chunk(pos, &[]), 0, "no marker, no repair");
        assert_eq!(level.free_tickets(composter), Some(0));
        assert!(
            !level.poi_repair_done_pending(),
            "nothing ran, so nothing is recorded"
        );
    }

    /// The repair runs once per world: the session that ran it reports the record for
    /// the next save, and a world opened with the record present is no longer eligible,
    /// so a ticket taken later (or held from an unloaded chunk) is left alone.
    #[test]
    fn the_poi_repair_runs_once_per_world() {
        let pos = ChunkPos::new(0, 0);
        let composter = BlockPos::new(1, 70, 2);
        let mut chunk = chunk(pos);
        chunk.set_block_state(1, 70, 2, state("minecraft:composter"));

        let mut level = PoiLevel::new();
        level.set_poi_repair_eligible(true);
        level.load_section(
            pos,
            4,
            section_data(&[(composter, PoiKind::Farmer, 0)], true),
        );
        level.on_chunk_ready(&chunk);
        assert_eq!(level.reconcile_chunk(pos, &[]), 1);
        assert!(
            level.poi_repair_done_pending(),
            "the run is recorded for the next save"
        );

        // The next open reads the record back: not eligible any more.
        let mut reopened = PoiLevel::new();
        reopened.load_section(
            pos,
            4,
            section_data(&[(composter, PoiKind::Farmer, 0)], true),
        );
        reopened.on_chunk_ready(&chunk);
        assert_eq!(reopened.reconcile_chunk(pos, &[]), 0);
        assert_eq!(reopened.free_tickets(composter), Some(0));
    }

    #[test]
    fn m11e_po_acquire_helpers_claim_their_type() {
        let pos = ChunkPos::new(0, 0);
        let mut chunk = chunk(pos);
        chunk.set_block_state(1, 70, 2, state("minecraft:composter"));
        chunk.set_block_state(2, 70, 2, bed_head());
        chunk.set_block_state(3, 70, 2, state("minecraft:bell"));
        let mut level = PoiLevel::new();
        level.on_chunk_ready(&chunk);
        let center = BlockPos::new(0, 70, 0);
        assert_eq!(
            level.acquire_job_site(center, 8, 1).unwrap().kind,
            PoiKind::Farmer
        );
        assert!(
            level.acquire_job_site(center, 8, 1).is_none(),
            "one ticket only"
        );
        assert_eq!(
            level.acquire_home(center, 8, 1).unwrap().pos,
            BlockPos::new(2, 70, 2)
        );
        assert_eq!(
            level.acquire_meeting(center, 8, 1).unwrap().pos,
            BlockPos::new(3, 70, 2)
        );
        assert_eq!(level.free_tickets(BlockPos::new(3, 70, 2)), Some(31));
    }

    #[test]
    fn m11e_po_village_distance_follows_occupied_village_pois() {
        let pos = ChunkPos::new(0, 0);
        let mut chunk = chunk(pos);
        chunk.set_block_state(0, 64, 0, state("minecraft:bell"));
        let mut level = PoiLevel::new();
        level.on_chunk_ready(&chunk);
        let bell = BlockPos::new(0, 64, 0);
        assert_eq!(
            level.sections_to_village(bell),
            7,
            "unoccupied: not a center"
        );
        level.acquire_meeting(bell, 8, 1).unwrap();
        assert_eq!(level.sections_to_village(bell), 0);
        assert_eq!(level.sections_to_village(BlockPos::new(16, 64, 0)), 1);
        assert!(level.is_close_to_village(BlockPos::new(16, 64, 0), 1));
        assert!(!level.is_close_to_village(BlockPos::new(16, 64, 0), 0));
    }

    #[test]
    fn m11e_po_storage_round_trip() {
        use plank_ports::testing::{CollectingSink, MemoryStorage, Request};
        use plank_ports::{IoCompletion, PoiLoadResult, PoiRecordSave, PoiSectionSave};

        let sink = CollectingSink::new();
        let storage = MemoryStorage::new(sink.clone());
        let key = ChunkKey::overworld(ChunkPos::new(0, 0));
        storage.script_poi(
            key,
            PoiLoadResult::Loaded(vec![PoiSectionSave {
                y: 4,
                valid: true,
                records: vec![PoiRecordSave {
                    pos: BlockPos::new(1, 70, 2),
                    kind: "minecraft:home".to_owned(),
                    free_tickets: 1,
                }],
            }]),
        );
        let mut level = PoiLevel::new();
        storage.load_chunk(key);
        assert_eq!(storage.requests(), [Request::LoadChunk(key)]);
        assert!(storage.complete_next());
        let Some(IoCompletion::ChunkLoaded {
            key: loaded,
            poi: result,
            ..
        }) = sink.drain().into_iter().next()
        else {
            panic!("a chunk load completes");
        };
        assert_eq!(loaded, key);
        level.on_poi_loaded(loaded, result);
        let bed = BlockPos::new(1, 70, 2);
        assert_eq!(level.free_tickets(bed), Some(1));

        // The chunk becomes FULL; the valid stored section is trusted and the bed is claimed.
        let mut chunk = chunk(ChunkPos::new(0, 0));
        chunk.set_block_state(1, 70, 2, bed_head());
        level.on_chunk_ready(&chunk);
        assert_eq!(level.acquire_home(bed, 8, 1).unwrap().free_tickets, 0);

        // The claimed ticket is written back through the storage port.
        level.save_poi(&storage, key);
        assert_eq!(storage.requests().last(), Some(&Request::SavePoi(key)));
        assert!(storage.complete_all() > 0);
        let stored = storage.poi_sections(key);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].records[0].free_tickets, 0);
    }

    #[test]
    fn m11e_po_refused_records_are_never_written() {
        use plank_ports::PoiLoadResult;
        use plank_ports::testing::{CollectingSink, MemoryStorage, Request};

        let sink = CollectingSink::new();
        let storage = MemoryStorage::new(sink.clone());
        let key = ChunkKey::overworld(ChunkPos::new(0, 0));
        storage.script_poi(
            key,
            PoiLoadResult::Refused {
                data_version: Some(5100),
            },
        );
        let mut level = PoiLevel::new();
        storage.load_chunk(key);
        storage.complete_all();
        level.on_poi_loaded(
            key,
            PoiLoadResult::Refused {
                data_version: Some(5100),
            },
        );
        let mut chunk = chunk(ChunkPos::new(0, 0));
        chunk.set_block_state(1, 70, 2, bed_head());
        level.on_chunk_ready(&chunk);
        level.save_poi(&storage, key);
        assert!(!storage.requests().contains(&Request::SavePoi(key)));
        assert!(level.on_chunk_unload(key.pos).is_empty());
    }

    #[test]
    fn m11e_po_ensure_loaded_asks_each_chunk_once() {
        let mut level = PoiLevel::new();
        let requested = level.ensure_loaded_and_valid(BlockPos::new(0, 64, 0), 16);
        assert_eq!(requested.len(), 9, "the 3x3 chunks around the center");
        assert_eq!(requested[0], ChunkPos::new(-1, -1));
        assert_eq!(requested[8], ChunkPos::new(1, 1));
        assert!(
            level
                .ensure_loaded_and_valid(BlockPos::new(0, 64, 0), 16)
                .is_empty(),
            "each chunk is asked once"
        );

        // A chunk whose searched sections are all valid is not asked.
        let chunk = ChunkPos::new(5, 5);
        for y in 3..=5 {
            level.load_section(
                chunk,
                y,
                PoiSectionData {
                    valid: true,
                    records: Vec::new(),
                },
            );
        }
        let requested = level.ensure_loaded_and_valid(BlockPos::new(80, 64, 80), 16);
        assert_eq!(requested.len(), 8);
        assert!(!requested.contains(&chunk));
    }

    #[test]
    fn m11e_po_queries_see_occupancy() {
        let pos = ChunkPos::new(0, 0);
        let mut chunk = chunk(pos);
        chunk.set_block_state(1, 70, 2, bed_head());
        let mut level = PoiLevel::new();
        level.on_chunk_ready(&chunk);
        let bed = BlockPos::new(1, 70, 2);
        let records =
            level
                .manager()
                .get_in_range(|k| k == PoiKind::Home, bed, 8, Occupancy::HasSpace);
        assert_eq!(records.len(), 1);
        level.acquire_home(bed, 8, 1).unwrap();
        let records =
            level
                .manager()
                .get_in_range(|k| k == PoiKind::Home, bed, 8, Occupancy::HasSpace);
        assert!(records.is_empty());
    }
}
