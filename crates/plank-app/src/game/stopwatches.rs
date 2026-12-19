//! The server's stopwatches (`world.Stopwatches`): named timers kept in the
//! `minecraft:stopwatches` saved data. Each one is a creation time plus the
//! elapsed time accumulated before it, so a save stores the elapsed
//! milliseconds and a load re-anchors the creation time at the loading
//! moment (downtime is not counted), exactly like vanilla's pack/unpack.

use std::collections::BTreeMap;

use plank_nbt::{Compound, Tag};
use plank_types::Identifier;

/// One stopwatch (`world.Stopwatch`): when it started, and the elapsed
/// milliseconds it had already accumulated then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stopwatch {
    creation_ms: i64,
    accumulated_ms: i64,
}

impl Stopwatch {
    /// A stopwatch started at `now_ms` with nothing accumulated.
    pub(crate) const fn started(now_ms: i64) -> Self {
        Self {
            creation_ms: now_ms,
            accumulated_ms: 0,
        }
    }

    /// `elapsedMilliseconds(currentTime)`.
    pub(crate) const fn elapsed_ms(self, now_ms: i64) -> i64 {
        self.accumulated_ms + (now_ms - self.creation_ms)
    }

    /// `elapsedSeconds(currentTime)`.
    #[allow(
        clippy::cast_precision_loss,
        reason = "Java's long milliseconds to double division rounds the same way"
    )]
    pub(crate) fn elapsed_seconds(self, now_ms: i64) -> f64 {
        self.elapsed_ms(now_ms) as f64 / 1000.0
    }
}

/// The stopwatches (`world.Stopwatches`): the map and its saved-data form.
#[derive(Debug, Default)]
pub(crate) struct Stopwatches {
    stopwatches: BTreeMap<String, Stopwatch>,
    dirty: bool,
}

impl Stopwatches {
    /// The store from its saved `data` compound (`None`: no file), re-anchoring
    /// every timer at `now_ms` with its stored elapsed milliseconds.
    pub(crate) fn from_saved(data: Option<&Compound>, now_ms: i64) -> Self {
        let mut stopwatches = Self::default();
        if let Some(entries) = data.and_then(|data| data.compound("stopwatches")) {
            for (id, elapsed) in entries.iter() {
                let (Some(elapsed), Some(id)) = (elapsed.to_long(), Identifier::parse(id).ok())
                else {
                    continue;
                };
                stopwatches.stopwatches.insert(
                    id.to_string(),
                    Stopwatch {
                        creation_ms: now_ms,
                        accumulated_ms: elapsed,
                    },
                );
            }
        }
        stopwatches
    }

    /// The `data` compound to save: every timer's elapsed milliseconds at
    /// `now_ms`, in id order. `None` when nothing changed and the store is
    /// empty (vanilla's `isDirty` is also true while any stopwatch exists, so
    /// a non-empty store is written on every save).
    pub(crate) fn take_changes(&mut self, now_ms: i64) -> Option<Compound> {
        if !self.dirty && self.stopwatches.is_empty() {
            return None;
        }
        self.dirty = false;
        let mut entries = Compound::new();
        for (id, stopwatch) in &self.stopwatches {
            entries.insert(id, stopwatch.elapsed_ms(now_ms));
        }
        let mut data = Compound::new();
        data.insert("stopwatches", Tag::Compound(entries));
        Some(data)
    }

    /// The stopwatch `id`, if there is one.
    pub(crate) fn get(&self, id: &str) -> Option<Stopwatch> {
        self.stopwatches.get(id).copied()
    }

    /// Adds a stopwatch started at `now_ms`; `false` when `id` already exists
    /// (`putIfAbsent`).
    pub(crate) fn add(&mut self, id: String, now_ms: i64) -> bool {
        if self.stopwatches.contains_key(&id) {
            return false;
        }
        self.stopwatches.insert(id, Stopwatch::started(now_ms));
        self.dirty = true;
        true
    }

    /// Replaces the stopwatch `id` with one started at `now_ms`; `false` when
    /// there is none (`computeIfPresent`).
    pub(crate) fn restart(&mut self, id: &str, now_ms: i64) -> bool {
        let Some(stopwatch) = self.stopwatches.get_mut(id) else {
            return false;
        };
        *stopwatch = Stopwatch::started(now_ms);
        self.dirty = true;
        true
    }

    /// Removes the stopwatch `id`; whether there was one.
    pub(crate) fn remove(&mut self, id: &str) -> bool {
        let removed = self.stopwatches.remove(id).is_some();
        self.dirty |= removed;
        removed
    }

    /// Every stopwatch id, in id order (the suggestion source).
    pub(crate) fn ids(&self) -> Vec<String> {
        self.stopwatches.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_counts_from_creation_plus_accumulated() {
        let watch = Stopwatch {
            creation_ms: 1_000,
            accumulated_ms: 250,
        };
        assert_eq!(watch.elapsed_ms(1_000), 250);
        assert_eq!(watch.elapsed_ms(3_500), 2_750);
        assert_eq!(watch.elapsed_seconds(3_500), 2.75);
    }

    #[test]
    fn add_restart_remove_follow_the_vanilla_booleans() {
        let mut store = Stopwatches::default();
        assert!(store.add("minecraft:a".to_owned(), 100));
        assert!(!store.add("minecraft:a".to_owned(), 200), "putIfAbsent");
        assert_eq!(store.get("minecraft:a").unwrap().elapsed_ms(300), 200);
        assert!(store.restart("minecraft:a", 300));
        assert_eq!(store.get("minecraft:a").unwrap().elapsed_ms(300), 0);
        assert!(!store.restart("minecraft:b", 300));
        assert!(store.remove("minecraft:a"));
        assert!(!store.remove("minecraft:a"));
        assert!(store.ids().is_empty());
    }

    #[test]
    fn pack_unpack_keeps_the_elapsed_and_reanchors() {
        let mut store = Stopwatches::default();
        assert!(store.add("minecraft:b".to_owned(), 0));
        assert!(store.add("test:a".to_owned(), 500));
        let data = store.take_changes(2_500).expect("changed");
        // Pack order is id order (vanilla's TreeMap).
        let entries = data.compound("stopwatches").unwrap();
        let keys: Vec<&str> = entries.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["minecraft:b", "test:a"]);
        assert_eq!(entries.get("minecraft:b").unwrap().to_long(), Some(2_500));
        assert_eq!(entries.get("test:a").unwrap().to_long(), Some(2_000));

        // Downtime between save and load is not counted.
        let loaded = Stopwatches::from_saved(Some(&data), 1_000_000);
        assert_eq!(
            loaded.get("minecraft:b").unwrap().elapsed_ms(1_000_000),
            2_500
        );
        assert_eq!(loaded.ids(), ["minecraft:b", "test:a"]);
    }

    #[test]
    fn unpack_skips_entries_that_do_not_decode() {
        let mut entries = Compound::new();
        entries.insert("minecraft:ok", 42_i64);
        entries.insert("bare", 7_i64);
        entries.insert("Bad Id", 1_i64);
        entries.insert("minecraft:text", "x");
        let mut data = Compound::new();
        data.insert("stopwatches", Tag::Compound(entries));
        let loaded = Stopwatches::from_saved(Some(&data), 100);
        // `bare` normalizes to the minecraft namespace, like the identifier codec.
        assert_eq!(loaded.ids(), ["minecraft:bare", "minecraft:ok"]);
        assert_eq!(loaded.get("minecraft:ok").unwrap().elapsed_ms(100), 42);
    }

    #[test]
    fn a_non_empty_store_is_written_on_every_save() {
        let mut store = Stopwatches::default();
        assert_eq!(store.take_changes(0), None, "empty and clean");
        assert!(store.add("minecraft:a".to_owned(), 0));
        assert!(store.take_changes(10).is_some());
        assert!(store.take_changes(20).is_some(), "non-empty stays dirty");
        assert!(store.remove("minecraft:a"));
        assert!(store.take_changes(30).is_some(), "the removal is written");
        assert_eq!(store.take_changes(40), None);
    }
}
