//! One loaded (or loading) chunk position and what may happen to it.

use std::sync::Arc;

use plank_game::entity::Entity;
use plank_game::entity::nbt::{self, Decoded};
use plank_nbt::Compound;
use plank_ports::{ConnectionId, EntityLoadResult, SaveIntent};
use plank_world::{Chunk, ProtoCarry};

use super::super::light::HolderLight;
use super::generation::CancelFlag;

/// Where a chunk position is in its lifecycle.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum HolderState {
    /// Wanted, but no load was issued yet (waiting for a load slot, R73).
    Queued,
    /// One `load_chunk` is outstanding. The holder lives until its completion arrives, so a
    /// position never has two loads in flight (R73). `doomed` means it was unloaded while
    /// loading: the result is dropped and the holder removed when it arrives.
    Loading {
        /// Remove the holder when the completion arrives.
        doomed: bool,
    },
    /// Waiting for the generator (the stored chunk was missing, unfinished or unreadable,
    /// R78). `persistence` and `intent` are already fixed; a non-persistent generator turns
    /// `Persistent` into `Volatile(NotReproducible)` when it runs.
    Generating {
        /// Whether the generated chunk may be saved.
        persistence: Persistence,
        /// What its saves may overwrite.
        intent: SaveIntent,
        /// The stored proto chunk's carry, adopted by the generated chunk (R19).
        carry: Option<Box<ProtoCarry>>,
        /// A stored chunk whose 26.4 retrogen only reruns the biomes step: its content
        /// waits here until the step runs.
        retrogen: Option<Box<RetrogenPending>>,
    },
    /// Handed to the generation workers ([`super::generation`]); the chunk arrives through
    /// the inbox. Unloading the holder cancels the request. The fields are those of
    /// `Generating`.
    GenerationPending {
        /// Whether the generated chunk may be saved.
        persistence: Persistence,
        /// What its saves may overwrite.
        intent: SaveIntent,
        /// The stored proto chunk's carry, adopted by the generated chunk (R19).
        carry: Option<Box<ProtoCarry>>,
        /// See `Generating`; never handed to the generation pool.
        retrogen: Option<Box<RetrogenPending>>,
        /// Cancels the request when the holder unloads first.
        cancel: CancelFlag,
    },
    /// Loaded and usable.
    Ready {
        /// The chunk.
        chunk: Box<Chunk>,
        /// Whether it may be saved.
        persistence: Persistence,
        /// What its saves may overwrite.
        intent: SaveIntent,
    },
}

/// A stored chunk whose 26.4 retrogen only reruns the biomes step: its content is kept until
/// the step runs from its own stored noise biomes and its neighbours'.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RetrogenPending {
    /// The chunk with everything it stored.
    pub chunk: Box<Chunk>,
    /// The 64 noise biomes of every section, bottom first.
    pub noise_biomes: std::sync::Arc<Vec<Vec<u32>>>,
}

/// Whether a chunk may ever be written back (D9, D10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Persistence {
    /// Saved on unload, autosave and shutdown when dirty.
    Persistent,
    /// Never saved this session.
    Volatile(VolatileReason),
}

/// Why a chunk is never saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VolatileReason {
    /// The stored chunk was saved by a version Plank does not read.
    Refused,
    /// The stored chunk is damaged or could not be read.
    Corrupt,
    /// The generator cannot reproduce the world's stored generator (an empty stand-in).
    NotReproducible,
    /// Storage refused a save (the slot is protected or was found unreadable).
    SaveRefused,
    /// A save was too large for the region file. It is tried once more when the chunk leaves
    /// the game.
    SaveTooLarge,
    /// A save could not be encoded. It is tried once more when the chunk leaves the game.
    SaveFailed,
}

/// The request numbers of the saves the holder issued, by kind (0 = none yet): a failure
/// completion only counts when it carries the current request of the holder that asked.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct SaveRequests {
    /// The last chunk save request.
    pub chunk: u64,
    /// The last entity save request.
    pub entities: u64,
    /// The last POI save or invalidation request.
    pub poi: u64,
}

/// The state of one chunk position plus its bookkeeping.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of one holder: probe and pending spawn"
)]
pub(crate) struct ChunkHolder {
    /// How many players' loaded squares contain this position.
    pub refs: u32,
    /// The lifecycle state.
    pub state: HolderState,
    /// Tags this holder's current pending unload; a ticket bump changes it so older unload
    /// entries are ignored. Values come from a manager-wide counter, so a removed and
    /// re-created holder never matches an old entry.
    pub unload_epoch: u32,
    /// Tags this holder's current autosave entry, like `unload_epoch`.
    pub autosave_epoch: u32,
    /// The player whose in-flight load budget this holder's outstanding load uses.
    pub issued_by: Option<ConnectionId>,
    /// The chunk's entity slot (D27), known once the load completed.
    pub entities: Option<EntitySlot>,
    /// Whether the chunk is lit, and its light sections changed since the last broadcast
    /// (M8 D34, D35).
    pub light: HolderLight,
    /// The chunk's post-processing ran (vanilla runs it once, when the chunk and its 8
    /// neighbours are full, before the chunk is sent or ticks).
    pub post_processed: bool,
    /// A newly generated chunk whose creature pass (vanilla's `SPAWN` status) has not run yet;
    /// it runs once the chunk and its neighbours are lit (`ChunkManager::take_generation_spawn`).
    pub generation_spawn_pending: bool,
    /// Created by a portal search to read the chunk's portal blocks (M12 Q2): with no
    /// reference left when the load completes, the chunk is read and dropped, and a missing
    /// chunk is not generated.
    pub probe: bool,
    /// The request numbers of the holder's latest saves.
    pub save_requests: SaveRequests,
}

/// One chunk's entity slot (D27, ADR 0010; M10 D9): what was loaded and what was last handed
/// to storage. The simulated entities themselves (items included) live in the level's entity
/// store.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent save-state flags of one slot"
)]
pub(crate) struct EntitySlot {
    /// The slot may be written (`Missing` or `Loaded`); never after `Refused`, `Corrupt` or a
    /// refused save.
    pub writable: bool,
    /// The loaded root ([`plank_ports::StoredEntities::raw`]), handed back on every save.
    pub raw: Option<Arc<Compound>>,
    /// Entities Plank does not simulate, verbatim and in disk order.
    pub opaque: Vec<Compound>,
    /// Loaded records of the entity store's kinds (M10 D9) not yet in the store, in disk
    /// order; their ids are given when the game loop adopts them.
    pub pending_records: Vec<Entity>,
    /// The slot on disk (or in storage's queue) holds entities, or a terrain save storage has
    /// still to write may bring generated ones into it, so an empty list must be saved once to
    /// clear it.
    pub stored_any: bool,
    /// The last save (or the load) included simulated entities (items or store records), so
    /// the next save must rewrite them even if none are left.
    pub stored_simulated: bool,
    /// Entities generated with the chunk joined the slot and are not saved yet, so the next
    /// save must write the slot even when nothing simulated changed.
    pub generated_unsaved: bool,
}

impl EntitySlot {
    /// The slot of a completed load: every compound the entity codecs decode into a record of
    /// the store (items whose `Item` decodes, M7, and the other simulated kinds, M10 D9);
    /// everything else stays opaque, in disk order (D19, D27).
    pub fn from_load(result: EntityLoadResult, mob_griefing: bool) -> Self {
        let writable = result.is_writable();
        let (entities, raw) = match result {
            EntityLoadResult::Loaded(stored) => (stored.entities, Some(stored.raw)),
            _ => (Vec::new(), None),
        };
        let stored_any = !entities.is_empty();
        let mut opaque = Vec::new();
        let mut pending_records = Vec::new();
        for entity in entities {
            match nbt::decode(&entity) {
                Decoded::Record(mut record) => {
                    // Paper's constructor of a loaded fireball: a large one reads
                    // mob_griefing, a small one keeps the abstract default true.
                    if let plank_game::entity::EntityKind::Projectile(projectile) = &mut record.kind
                    {
                        projectile.on_constructed(mob_griefing);
                    }
                    pending_records.push(*record);
                }
                Decoded::Opaque(stored) => opaque.push(stored),
            }
        }
        Self {
            writable,
            raw,
            opaque,
            stored_simulated: !pending_records.is_empty(),
            pending_records,
            stored_any,
            generated_unsaved: false,
        }
    }

    /// Adds the entities generated with the chunk (structure mobs, minecarts, armor stands;
    /// M12 layer 7): each one gets a fresh `UUID` (vanilla gives every created entity one),
    /// then the kinds the entity store simulates become pending records and every other kind
    /// stays opaque, stored as generated until a later milestone simulates it. Nothing is
    /// added to a slot that may not be written.
    pub fn adopt_generated(&mut self, entities: Vec<Compound>) {
        if !self.writable || entities.is_empty() {
            return;
        }
        for mut entity in entities {
            if !entity.contains_key("UUID") {
                let (most, least) = uuid::Uuid::new_v4().as_u64_pair();
                #[allow(clippy::cast_possible_truncation)] // the four ints of a UUID
                let ints = vec![
                    (most >> 32) as i32,
                    most as i32,
                    (least >> 32) as i32,
                    least as i32,
                ];
                entity.insert("UUID", plank_nbt::Tag::IntArray(ints));
            }
            match nbt::decode(&entity) {
                Decoded::Record(record) => {
                    self.pending_records.push(*record);
                    self.stored_simulated = true;
                }
                Decoded::Opaque(stored) => self.opaque.push(stored),
            }
        }
        self.generated_unsaved = true;
        // Storage may still hold these entities with the chunk's terrain save: should all of
        // them be gone before the first save, it must still hear that the slot is empty.
        self.stored_any = true;
    }
}

impl ChunkHolder {
    /// A newly wanted position.
    pub fn queued(unload_epoch: u32) -> Self {
        Self {
            refs: 0,
            state: HolderState::Queued,
            unload_epoch,
            autosave_epoch: 0,
            issued_by: None,
            entities: None,
            light: HolderLight::default(),
            post_processed: false,
            generation_spawn_pending: false,
            probe: false,
            save_requests: SaveRequests::default(),
        }
    }

    /// The chunk, when the holder is `Ready`.
    pub fn chunk(&self) -> Option<&Chunk> {
        match &self.state {
            HolderState::Ready { chunk, .. } => Some(chunk),
            _ => None,
        }
    }

    /// Whether the holder is `Ready` and its chunk is saved (not `Volatile`).
    pub fn is_persistent(&self) -> bool {
        matches!(
            self.state,
            HolderState::Ready {
                persistence: Persistence::Persistent,
                ..
            }
        )
    }

    /// Whether the entities in the chunk are saved: those of a persistent chunk and of one whose
    /// own save failed. The latter is the stored chunk with newer edits, so its entities are in
    /// the right place; left out, one that walked away would be stored twice and one that came
    /// would be lost.
    pub fn saves_entities(&self) -> bool {
        matches!(
            self.state,
            HolderState::Ready {
                persistence: Persistence::Persistent
                    | Persistence::Volatile(
                        VolatileReason::SaveRefused
                            | VolatileReason::SaveTooLarge
                            | VolatileReason::SaveFailed
                    ),
                ..
            }
        )
    }

    /// Whether the holder is `Ready`.
    pub fn is_ready(&self) -> bool {
        matches!(self.state, HolderState::Ready { .. })
    }
}
