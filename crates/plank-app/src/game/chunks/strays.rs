//! Entities that moved or spawned into a chunk nothing loads (Paper's transient entity
//! chunk): the chunk's entity slot is read once, the records join what it holds, and they
//! leave memory. No terrain is generated for them. A save and the server stop do the same at
//! once for every such chunk.

use plank_game::entity::nbt;
use plank_game::entity::store::EntityStore;
use plank_nbt::{Compound, Tag};
use plank_ports::{ChunkGenerator, EntityLoadResult, EntitySave, WorldStorage};
use plank_types::ChunkPos;
use tracing::warn;

use super::holder::{ChunkHolder, HolderState};
use super::{ChunkCtx, ChunkManager};

impl ChunkManager {
    /// The entity store holds records in the chunk at `pos`, which is not loaded; they came
    /// from the chunk `from`, when that one is loaded.
    pub(in crate::game) fn add_stray(&mut self, pos: ChunkPos, from: Option<ChunkPos>) {
        let sources = self.strays.entry(pos).or_default();
        if let Some(from) = from
            && !sources.contains(&from)
        {
            sources.push(from);
        }
    }

    /// Whether any chunk waits for its records to be written.
    pub(in crate::game) fn has_strays(&self) -> bool {
        !self.strays.is_empty()
    }

    /// Forgets the strays whose chunk got loaded (its records are saved with it) and starts a
    /// read for those nobody else loads. Returns the entity slots read since the last call,
    /// each with the chunks its records came from.
    pub(in crate::game) fn poll_strays(
        &mut self,
        storage: &dyn WorldStorage,
    ) -> Vec<(ChunkPos, Vec<ChunkPos>, EntityLoadResult)> {
        let mut read = Vec::new();
        for (pos, stored) in std::mem::take(&mut self.stray_reads) {
            if !self.holders.contains_key(&pos)
                && let Some(sources) = self.strays.remove(&pos)
            {
                read.push((pos, sources, stored));
            }
        }
        let holders = &self.holders;
        self.strays
            .retain(|pos, _| !holders.get(pos).is_some_and(ChunkHolder::is_ready));
        let unread: Vec<ChunkPos> = self
            .strays
            .keys()
            .filter(|pos| {
                holders
                    .get(pos)
                    .is_none_or(|h| h.probe && h.state == HolderState::Queued)
            })
            .copied()
            .collect();
        for pos in unread {
            if !self.holders.contains_key(&pos) {
                let epoch = self.epoch();
                let mut holder = ChunkHolder::queued(epoch);
                holder.probe = true;
                self.holders.insert(pos, holder);
            }
            self.issue_load(pos, storage);
        }
        read
    }

    /// [`ChunkManager::poll_strays`] for a save, which cannot wait: every chunk still
    /// waiting is read on this thread. A chunk somebody wants and that is on its way is
    /// brought in instead, so that its records are saved with it.
    pub(in crate::game) fn read_strays_now(
        &mut self,
        storage: &dyn WorldStorage,
        generator: &dyn ChunkGenerator,
        now: u64,
        mob_griefing: bool,
    ) -> Vec<(ChunkPos, Vec<ChunkPos>, EntityLoadResult)> {
        // Older than what this save writes.
        self.stray_reads.clear();
        let mut read = Vec::new();
        for (pos, sources) in std::mem::take(&mut self.strays) {
            if let Some(holder) = self.holders.get(&pos) {
                let unwanted = (holder.probe && holder.refs == 0)
                    || holder.state == (HolderState::Loading { doomed: true });
                match holder.state {
                    HolderState::Ready { .. } => continue,
                    // Its load reads what is written here.
                    HolderState::Queued => {}
                    // The load in flight would answer with the slot as it was before.
                    HolderState::Loading { .. } if unwanted => {
                        self.load_now(pos, storage, now, mob_griefing);
                    }
                    _ => {
                        if self.ensure_ready(pos, storage, generator, now, mob_griefing) {
                            continue;
                        }
                    }
                }
            }
            let (_, stored, _) = storage.load_chunk_blocking(self.key(pos));
            read.push((pos, sources, stored));
        }
        read
    }

    /// Writes the records the store holds in the chunk at `pos`, which is not loaded, beside
    /// what its entity slot `stored` holds. The chunks they came from are written first,
    /// without them, so no two slots keep the same entity. Returns the ids of the records
    /// written, riders included.
    pub(in crate::game) fn write_strays(
        &mut self,
        pos: ChunkPos,
        sources: &[ChunkPos],
        stored: EntityLoadResult,
        ctx: &ChunkCtx<'_>,
    ) -> Vec<i32> {
        let Some(store) = ctx.entities else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        let mut records = Vec::new();
        for id in store.entities_in_chunk(pos) {
            let Some(entity) = store.get(id) else {
                continue;
            };
            if store.travels_with_player(entity) {
                continue;
            }
            if let Some(record) = nbt::encode_root(entity, &|id| store.get(id)) {
                records.push(record);
                stack_ids(store, id, &mut ids);
            }
        }
        if records.is_empty() {
            return Vec::new();
        }
        if !stored.is_writable() {
            warn!(
                "The entities that moved into chunk [{}, {}] are not saved: what it holds cannot \
                 be read",
                pos.x, pos.z
            );
            return Vec::new();
        }
        for &source in sources {
            self.save_entities(source, ctx);
        }
        let (mut list, raw) = match stored {
            EntityLoadResult::Loaded(stored) => (stored.entities, Some(stored.raw)),
            _ => (Vec::new(), None),
        };
        let mut written = Vec::new();
        for record in &records {
            uuids(record, &mut written);
        }
        remove_replaced(&mut list, &written);
        list.extend(records);
        ctx.storage.save_entities(
            self.key(pos),
            EntitySave {
                entities: list,
                raw,
            },
        );
        ids
    }

    /// The server stop: every record in a chunk that is not loaded is written now, its slot
    /// read on this thread.
    pub(super) fn write_unloaded_records(&mut self, ctx: &ChunkCtx<'_>) {
        let Some(store) = ctx.entities else {
            return;
        };
        for pos in store.occupied_chunks() {
            if self.is_ready(pos) || store.entities_in_chunk(pos).is_empty() {
                continue;
            }
            let (_, stored, _) = ctx.storage.load_chunk_blocking(self.key(pos));
            self.write_strays(pos, &[], stored, ctx);
        }
        self.strays.clear();
    }
}

/// `id` and every stored rider of it.
fn stack_ids(store: &EntityStore, id: i32, out: &mut Vec<i32>) {
    let Some(entity) = store.get(id) else {
        return;
    };
    out.push(id);
    for &rider in &entity.base.passenger_ids {
        stack_ids(store, rider, out);
    }
}

/// The UUIDs of a stored entity and of its riders.
fn uuids(record: &Compound, out: &mut Vec<Vec<i32>>) {
    if let Some(uuid) = record.int_array("UUID") {
        out.push(uuid.to_vec());
    }
    for rider in record.list("Passengers").into_iter().flatten() {
        if let Some(rider) = rider.as_compound() {
            uuids(rider, out);
        }
    }
}

/// Takes out of a stored list every entity, or rider, that `written` holds a newer form of.
fn remove_replaced(list: &mut Vec<Compound>, written: &[Vec<i32>]) {
    list.retain(|record| {
        record
            .int_array("UUID")
            .is_none_or(|uuid| !written.iter().any(|w| w.as_slice() == uuid))
    });
    for record in list {
        if let Some(Tag::List(riders)) = record.get_mut("Passengers") {
            let mut kept: Vec<Compound> = riders
                .iter()
                .filter_map(Tag::as_compound)
                .cloned()
                .collect();
            remove_replaced(&mut kept, written);
            *riders = kept.into_iter().map(Tag::Compound).collect();
        }
    }
}
