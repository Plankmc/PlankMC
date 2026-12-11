//! The level's raids on the application side (M11e SK-W): the `minecraft:raids` saved data
//! once RS loads it. Neutral: no store and nothing dirty.

use plank_game::village::raid_store::{RaidLevel, RaidsStore};

/// The raids of one level and whether they changed since they were last saved.
#[derive(Debug, Default)]
pub(crate) struct RaidsLevel {
    store: Option<RaidsStore>,
    dirty: bool,
}

impl RaidsLevel {
    /// The store, if the saved data was loaded.
    pub(crate) fn store(&self) -> Option<&RaidsStore> {
        self.store.as_ref()
    }

    /// Installs the loaded saved data (the storage port's load).
    pub(crate) fn set_store(&mut self, store: RaidsStore) {
        self.store = Some(store);
    }

    /// The store when it changed since the last save (and clears the flag).
    pub(crate) fn take_changes(&mut self) -> Option<&RaidsStore> {
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        self.store.as_ref()
    }

    /// One tick of the level's raids: RS fills it; neutral does nothing.
    #[allow(clippy::unused_self, reason = "RS fills the raid tick")]
    pub(crate) fn tick(&mut self) {}
}

impl RaidLevel for RaidsLevel {
    fn raids(&self) -> Option<&RaidsStore> {
        self.store.as_ref()
    }

    fn raids_mut(&mut self) -> Option<&mut RaidsStore> {
        self.store.as_mut()
    }

    fn mark_raids_dirty(&mut self) {
        self.dirty = true;
    }
}
