//! The `minecraft:raids` saved data (M11e SK-W): every raid of a level, the next id and the
//! store's tick, lossless.
//!
//! `Raids.CODEC` is `{raids: [{id, ...Raid.MAP_CODEC}], next_id, tick}`. [`RaidsStore`] reads
//! those three keys leniently: a missing or mistyped one takes its default (no raids, next id
//! 1, tick 0), the values vanilla's fallback `Raids::new` has when its codec rejects a
//! document. Every other key of the stored compound is kept untouched. A `raids` entry that is
//! not a compound cannot be a raid and is dropped (the source discards the whole document
//! then).
//!
//! The file is the overworld level's `data/minecraft/raids.dat` (Paper's layout; the root
//! `data/raids.dat` in vanilla's). Loading and saving it is the application's; [`RaidLevel`]
//! is the hook through which village code reaches the store of the level it runs in.

use plank_nbt::Compound;
use plank_types::BlockPos;

use super::raid::{RaidData, dist_sqr};

/// `Raids.RAID_FILE_ID`: the saved data's id (also its file name).
pub const TYPE: &str = "minecraft:raids";

/// The `minecraft:raids` document of one level.
#[derive(Debug, Clone, PartialEq)]
pub struct RaidsStore {
    raids: Vec<RaidData>,
    next_id: i32,
    tick: i32,
    extra: Compound,
}

impl RaidsStore {
    /// An empty store: no raid, the id counter 1 (`Raids.nextId`'s initial value; the first
    /// raid gets 2), tick 0.
    pub fn new() -> Self {
        Self {
            raids: Vec::new(),
            next_id: 1,
            tick: 0,
            extra: Compound::new(),
        }
    }

    /// The store of `nbt` (`Raids.CODEC`): the raids in stored order, the next id and the
    /// tick; unknown keys are kept. A missing or mistyped key takes its default.
    pub fn from_nbt(nbt: &Compound) -> Self {
        let mut extra = nbt.clone();
        for key in KEYS {
            extra.remove(key);
        }
        Self {
            raids: nbt.list("raids").map_or_default(|list| {
                list.iter()
                    .filter_map(plank_nbt::Tag::as_compound)
                    .map(RaidData::from_nbt)
                    .collect()
            }),
            next_id: nbt.int("next_id").unwrap_or(1),
            tick: nbt.int("tick").unwrap_or(0),
            extra,
        }
    }

    /// The stored compound: the raids list if there is a raid, the next id and the tick, then the
    /// unknown keys.
    pub fn to_nbt(&self) -> Compound {
        let mut out = self.extra.clone();
        // `Raids.CODEC` omits an empty list (`optionalFieldOf` with a default).
        if !self.raids.is_empty() {
            out.insert(
                "raids",
                plank_nbt::Tag::List(
                    self.raids
                        .iter()
                        .map(|raid| plank_nbt::Tag::Compound(raid.to_nbt()))
                        .collect(),
                ),
            );
        }
        out.insert("next_id", self.next_id);
        out.insert("tick", self.tick);
        out
    }

    /// The raids, in stored order.
    pub fn raids(&self) -> &[RaidData] {
        &self.raids
    }

    /// The raid `id` (vanilla's map: one per id).
    pub fn get(&self, id: i32) -> Option<&RaidData> {
        self.raids.iter().find(|raid| raid.id == id)
    }

    /// The raid `id`, for change.
    pub fn get_mut(&mut self, id: i32) -> Option<&mut RaidData> {
        self.raids.iter_mut().find(|raid| raid.id == id)
    }

    /// Puts `raid` in the store, replacing the entry of its id (or appending it).
    pub fn put(&mut self, raid: RaidData) {
        match self.raids.iter_mut().find(|stored| stored.id == raid.id) {
            Some(stored) => *stored = raid,
            None => self.raids.push(raid),
        }
    }

    /// Removes the raid `id`, returning it.
    pub fn remove(&mut self, id: i32) -> Option<RaidData> {
        let index = self.raids.iter().position(|raid| raid.id == id)?;
        Some(self.raids.remove(index))
    }

    /// `Raids.getUniqueId`: `++nextId`, so a fresh store's first raid is 2.
    pub fn next_id(&mut self) -> i32 {
        self.next_id = self.next_id.wrapping_add(1);
        self.next_id
    }

    /// The stored next id, without consuming it.
    pub fn peek_next_id(&self) -> i32 {
        self.next_id
    }

    /// The store's tick counter (`Raids.tick`).
    pub fn tick_count(&self) -> i32 {
        self.tick
    }

    /// `Raids.tick++`: one more level tick, wrapping like Java's int.
    pub fn advance_tick(&mut self) -> i32 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    /// `Raids.getNearbyRaid`: the nearest **active** raid whose centre is strictly closer
    /// than the limit in squared distance (ties keep the first stored), or `None`.
    pub fn get_nearby_raid(&self, origin: BlockPos, limit_sqr: i32) -> Option<i32> {
        let mut best_id = None;
        let mut best_sqr = f64::from(limit_sqr);
        for stored in &self.raids {
            // Activity is settled before any distance is worked out, and the bar only
            // moves on a strictly smaller reach, so a tie keeps the earlier stored raid.
            if stored.active {
                let reach_sqr = dist_sqr(stored.center, origin);
                if reach_sqr < best_sqr {
                    best_id = Some(stored.id);
                    best_sqr = reach_sqr;
                }
            }
        }
        best_id
    }

    /// The stored keys the store does not own.
    pub fn extra(&self) -> &Compound {
        &self.extra
    }
}

impl Default for RaidsStore {
    fn default() -> Self {
        Self::new()
    }
}

/// The keys [`RaidsStore`] reads and writes (`Raids.CODEC`).
const KEYS: [&str; 3] = ["raids", "next_id", "tick"];

/// What village code may ask of the level that owns the raids (M11e SK-W).
///
/// The application's `RaidsLevel` (held by `World`) implements it over the level's
/// [`RaidsStore`] once RS loads the saved data; the neutral implementation has no store, so
/// every read is `None` and a change request does nothing.
pub trait RaidLevel {
    /// The level's raids, if loaded.
    fn raids(&self) -> Option<&RaidsStore> {
        None
    }

    /// The level's raids, for a change.
    fn raids_mut(&mut self) -> Option<&mut RaidsStore> {
        None
    }

    /// The store changed: its saved data must be written.
    fn mark_raids_dirty(&mut self) {}

    /// Hands the loaded store over for a raid tick, which needs the store and the level at
    /// once; [`Self::restore_raids`] gives it back. The default has none.
    fn take_raids(&mut self) -> Option<RaidsStore> {
        None
    }

    /// Puts the store [`Self::take_raids`] handed over back.
    fn restore_raids(&mut self, store: RaidsStore) {
        let _ = store;
    }
}

/// The neutral level hook: no raids, nothing to mark.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRaids;

impl RaidLevel for NoRaids {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_raids_key_is_written_only_when_there_is_a_raid() {
        // A stored file without the key reads as no raids.
        let stored = Compound::new().with("next_id", 3).with("tick", 200);
        let store = RaidsStore::from_nbt(&stored);
        assert!(store.raids().is_empty());
        assert_eq!(store.to_nbt(), stored);

        let raid = plank_nbt::Tag::Compound(Compound::new().with("id", 1));
        let stored = stored.with("raids", plank_nbt::Tag::List(vec![raid]));
        let written = RaidsStore::from_nbt(&stored).to_nbt();
        assert_eq!(written.list("raids").map(<[_]>::len), Some(1));
    }
}
