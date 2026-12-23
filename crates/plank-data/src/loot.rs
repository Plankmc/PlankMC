//! The vanilla loot tables, the predicates they name and the trial spawner configs,
//! read from the official server jar at startup.
//!
//! The slots are hand-overs in compact form only: the loader packs each entry into
//! a deflate block ([`crate::packed`]) as soon as it has read and checked it, and
//! only the blocks stay in memory until `plank_game` streams the entries back out:
//! at start-up to validate them without keeping anything decoded, and at the first
//! use to build its maps, after which [`Slot::take`] has freed the block. A server
//! installs only the loot of the version it runs.

use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::GameVersion;

/// One group of loot tables with the predicate files its tables name (directly or
/// through other predicates), each as one packed block of `(id, JSON)` entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedTables {
    /// The tables.
    pub tables: Vec<u8>,
    /// The predicates the tables name.
    pub predicates: Vec<u8>,
}

/// One hand-over slot per version. The lock is taken only to install, to take the
/// content out and to borrow it for a validation pass, never to look a table up.
pub struct Slot<T>([Mutex<Option<T>>; 2]);

/// The block loot tables (`blocks/`).
pub static BLOCK_TABLES: Slot<PackedTables> = Slot::new();

/// Every other loot table the server ships.
pub static OTHER_TABLES: Slot<PackedTables> = Slot::new();

/// The `minecraft:trial_spawner` configs, one packed block.
pub static TRIAL_SPAWNERS: Slot<Vec<u8>> = Slot::new();

impl<T> Slot<T> {
    const fn new() -> Self {
        Self([Mutex::new(None), Mutex::new(None)])
    }

    /// Locks `version`'s slot, recovering its contents if a holder panicked.
    fn lock(&self, version: GameVersion) -> MutexGuard<'_, Option<T>> {
        let index = match version {
            GameVersion::V26_3 => 0,
            GameVersion::V26_4 => 1,
        };
        self.0[index].lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hands `value` over, unless something already awaits (the first install
    /// wins). Returns whether this call installed it.
    pub fn install(&self, version: GameVersion, value: T) -> bool {
        let mut slot = self.lock(version);
        if slot.is_some() {
            return false;
        }
        *slot = Some(value);
        true
    }

    /// Takes the content out of the slot.
    pub fn take(&self, version: GameVersion) -> Option<T> {
        self.lock(version).take()
    }

    /// Whether something awaits in the slot.
    pub fn is_installed(&self, version: GameVersion) -> bool {
        self.lock(version).is_some()
    }

    /// Runs `f` on the content while holding the slot lock, without taking it out.
    pub fn with<R>(&self, version: GameVersion, f: impl FnOnce(&T) -> R) -> Option<R> {
        self.lock(version).as_ref().map(f)
    }
}
