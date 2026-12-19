//! A player's statistics (`ServerStatsCounter`): the counters, their file, and the
//! `award_stats` packet.
//!
//! The file (`players/stats/<uuid>.json`) is vanilla's: `{"stats": {<stat type>: {<value>:
//! <count>}}, "DataVersion": <n>}`. Counts saturate at `i32::MAX` like vanilla's
//! `StatsCounter.increment`. Changed counters are sent to the client when it asks for them
//! (`ClientCommandAction::RequestStats`) as one [`AwardStats`] packet.

use std::collections::{BTreeMap, BTreeSet};

use plank_game::stat::{StatKey, StatKind};
use plank_protocol::packets::play::{AwardStats, StatValue};
use plank_protocol::types::VarInt;
use serde_json::{Map, Value};

use super::player::Player;

/// The data version written into the file (`data/26.3/version.json`).
/// The data version of the running server, stored in the JSON files.
pub fn data_version() -> i32 {
    plank_data::game_data::current().data_version()
}

/// One player's statistics.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerStats {
    values: BTreeMap<StatKey, i32>,
    /// Counters changed since the last packet.
    dirty: BTreeSet<StatKey>,
}

impl PlayerStats {
    /// Decodes a statistics file, or an empty counter when there is none or it is unreadable.
    /// Unknown stat types and values are dropped, as vanilla's codec does.
    pub fn load(json: Option<&str>) -> Self {
        let Some(json) = json else {
            return Self::default();
        };
        let Ok(value) = serde_json::from_str::<Value>(json) else {
            tracing::warn!("Ignoring an unreadable statistics file: it is not valid JSON");
            return Self::default();
        };
        let mut stats = Self::default();
        let Some(kinds) = value.get("stats").and_then(Value::as_object) else {
            return stats;
        };
        for (kind, entries) in kinds {
            let Some(kind) = StatKind::from_name(kind) else {
                continue;
            };
            let Some(entries) = entries.as_object() else {
                continue;
            };
            for (value, count) in entries {
                let Some(count) = count.as_i64() else {
                    continue;
                };
                let count =
                    i32::try_from(count).unwrap_or(if count < 0 { i32::MIN } else { i32::MAX });
                if count != 0 {
                    stats
                        .values
                        .insert(StatKey::new(kind, value.clone()), count);
                }
            }
        }
        stats
    }

    /// The file contents: every non-zero counter grouped by stat type, keys sorted, with the
    /// data version.
    pub fn save(&self) -> String {
        let mut kinds: BTreeMap<&str, Map<String, Value>> = BTreeMap::new();
        for (key, count) in &self.values {
            if *count == 0 {
                continue;
            }
            kinds
                .entry(key.kind.name())
                .or_default()
                .insert(key.value.clone(), Value::from(*count));
        }
        let stats: Map<String, Value> = kinds
            .into_iter()
            .map(|(kind, entries)| (kind.to_owned(), Value::Object(entries)))
            .collect();
        let mut root = Map::new();
        root.insert("stats".to_owned(), Value::Object(stats));
        root.insert("DataVersion".to_owned(), Value::from(data_version()));
        let mut text =
            serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".to_owned());
        text.push('\n');
        text
    }

    /// One counter.
    pub fn get(&self, key: &StatKey) -> i32 {
        self.values.get(key).copied().unwrap_or(0)
    }

    /// `StatsCounter.increment`: saturating at `i32::MAX`.
    pub fn award(&mut self, key: StatKey, amount: i32) {
        if amount == 0 {
            return;
        }
        let value = self.values.entry(key.clone()).or_insert(0);
        *value = value.saturating_add(amount);
        self.dirty.insert(key);
    }

    /// `StatsCounter.setValue`: replaces a counter (a statistic reset sets 0).
    pub fn set(&mut self, key: StatKey, value: i32) {
        if value == 0 {
            self.values.remove(&key);
        } else {
            self.values.insert(key.clone(), value);
        }
        self.dirty.insert(key);
    }

    /// Resets a counter to zero (`resetStat`).
    pub fn reset(&mut self, key: StatKey) {
        self.set(key, 0);
    }

    /// Every counter, in key order.
    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = (&StatKey, i32)> {
        self.values.iter().map(|(key, value)| (key, *value))
    }

    /// The counters changed since the last call, marked clean.
    pub fn take_dirty(&mut self) -> Vec<StatKey> {
        std::mem::take(&mut self.dirty).into_iter().collect()
    }

    /// Marks every counter dirty (vanilla's `markAllDirty` at join).
    pub fn mark_all_dirty(&mut self) {
        self.dirty = self.values.keys().cloned().collect();
    }
}

/// Sends the dirty statistics (`ServerStatsCounter.sendStats`), if any.
pub(crate) fn send_dirty(player: &mut Player) {
    let dirty = player.stats_mut().take_dirty();
    if dirty.is_empty() {
        return;
    }
    let stats = dirty
        .into_iter()
        .filter_map(|key| {
            Some(StatValue {
                stat_type: VarInt(i32::try_from(key.kind_id()?).ok()?),
                value: VarInt(i32::try_from(key.value_id()?).ok()?),
                amount: VarInt(player.stats().get(&key)),
            })
        })
        .collect();
    player.send(&AwardStats { stats });
}

/// The custom statistic `id` as a key (tests).
#[cfg(test)]
pub fn custom_key(id: &str) -> StatKey {
    StatKey::custom(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_game::stat::custom;

    #[test]
    fn a_counter_saturates_and_marks_dirty() {
        let key = custom_key(custom::PLAY_TIME);
        let mut stats = PlayerStats::default();
        stats.award(key.clone(), 5);
        stats.award(key.clone(), 5);
        assert_eq!(stats.get(&key), 10);
        assert_eq!(stats.take_dirty().as_slice(), std::slice::from_ref(&key));
        assert!(stats.take_dirty().is_empty());
        stats.set(key.clone(), i32::MAX);
        stats.award(key.clone(), 10);
        assert_eq!(stats.get(&key), i32::MAX);
    }

    /// Gates audit WF6: the statistics and the advancements file carry the running version's
    /// `DataVersion`.
    #[test]
    fn gates_stats_and_advancements_store_the_running_data_version() {
        use plank_data::{GameVersion, game_data};
        plank_mojang::testing::install_registries().expect("official server jar");

        let stored = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
            game_data::with_version(version, || {
                [
                    PlayerStats::default().save(),
                    crate::game::advancements::PlayerAdvancements::load(None).save(),
                ]
                .map(|text| {
                    serde_json::from_str::<Value>(&text).unwrap()["DataVersion"]
                        .as_i64()
                        .unwrap()
                })
            })
        });
        assert_eq!(
            stored,
            [[5023, 5023], [5136, 5136]],
            "(statistics, advancements) in 26.3 and 26.4"
        );
    }

    #[test]
    fn a_file_round_trips_and_drops_unknown_entries() {
        let mut stats = PlayerStats::default();
        stats.award(StatKey::custom(custom::PLAY_TIME), 1200);
        stats.award(StatKey::new(StatKind::Mined, "minecraft:stone"), 3);
        let text = stats.save();
        assert!(text.contains("\"minecraft:play_time\": 1200"));
        assert!(text.contains("\"DataVersion\": 5023"));
        let loaded = PlayerStats::load(Some(&text));
        assert_eq!(loaded.get(&StatKey::custom(custom::PLAY_TIME)), 1200);
        assert_eq!(
            loaded.get(&StatKey::new(StatKind::Mined, "minecraft:stone")),
            3
        );
        let with_unknown = r#"{"stats":{"minecraft:nope":{"x":1},"minecraft:custom":{"minecraft:jump":2}},"DataVersion":1}"#;
        let loaded = PlayerStats::load(Some(with_unknown));
        assert_eq!(loaded.iter().count(), 1);
        assert_eq!(loaded.get(&StatKey::custom(custom::JUMP)), 2);
        assert_eq!(PlayerStats::load(Some("not json")), PlayerStats::default());
        assert_eq!(PlayerStats::load(None), PlayerStats::default());
    }

    #[test]
    fn zero_counters_are_not_written() {
        let mut stats = PlayerStats::default();
        stats.award(StatKey::custom(custom::DEATHS), 1);
        stats.reset(StatKey::custom(custom::DEATHS));
        let text = stats.save();
        assert!(!text.contains("deaths"));
    }
}
