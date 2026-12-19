//! The `minecraft:timeline` registry entries Plank knows (vanilla `Timeline`) and the clock
//! time markers they register (`ClockTimeMarker`), read once from the generated registry data.
//!
//! `/time` uses them for `time set <marker>` (`day`, `noon`, `night`, `midnight`, ...) and
//! `time query <timeline> [repetition]`. Only the parts `/time` needs are read here: the clock,
//! the period and the time markers. The attribute tracks the rules read (sky light, sun angle,
//! eyeblossoms, turtle eggs) are parsed by the domain (`plank_game::environment::timeline`,
//! M9b D6) and sampled once per tick for the rules' snapshot (`game::environment`).

use plank_data::game_data::PerVersion;
use serde_json::Value;

/// One timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Timeline {
    /// The timeline id, e.g. `minecraft:day`.
    pub id: String,
    /// The clock it follows, e.g. `minecraft:overworld`.
    pub clock: String,
    /// The period in ticks, if it repeats.
    pub period_ticks: Option<i32>,
    /// Its time markers.
    pub markers: Vec<TimeMarker>,
}

impl Timeline {
    /// The current tick within the period (`getCurrentTicks`).
    pub fn current_ticks(&self, total_ticks: i64) -> i64 {
        self.period_ticks
            .map_or(total_ticks, |period| total_ticks % i64::from(period))
    }

    /// Completed periods (`getPeriodCount`, Java's `(int)` narrowing).
    #[allow(clippy::cast_possible_truncation, reason = "Java (int) narrowing")]
    pub fn period_count(&self, total_ticks: i64) -> i32 {
        self.period_ticks
            .map_or(0, |period| (total_ticks / i64::from(period)) as i32)
    }
}

/// A time marker of a clock (vanilla `ClockTimeMarker`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TimeMarker {
    /// The marker id, e.g. `minecraft:noon`.
    pub id: String,
    /// The tick within the period (or the absolute tick without a period).
    pub ticks: i32,
    /// The period of the timeline that registered it.
    pub period_ticks: Option<i32>,
    /// Whether `/time set` suggests it.
    pub show_in_commands: bool,
}

impl TimeMarker {
    /// `occursAt`: whether the clock is exactly at the marker.
    pub fn occurs_at(&self, total_ticks: i64) -> bool {
        match self.period_ticks {
            None => i64::from(self.ticks) == total_ticks,
            Some(period) => i64::from(self.ticks) == total_ticks % i64::from(period),
        }
    }

    /// `resolveTimeToMoveTo`: the next total tick count at the marker (strictly after the
    /// current one within a period; the absolute tick without a period).
    pub fn resolve_time_to_move_to(&self, total_ticks: i64) -> i64 {
        let Some(period) = self.period_ticks else {
            return i64::from(self.ticks);
        };
        let period = i64::from(period);
        let duration = i64::from(self.ticks) - total_ticks % period;
        total_ticks
            + if duration > 0 {
                duration
            } else {
                period + duration
            }
    }
}

/// Every known timeline, in registry order.
pub(crate) fn timelines() -> &'static [Timeline] {
    static TIMELINES: PerVersion<Vec<Timeline>> = PerVersion::new();
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    TIMELINES.get_or_init(|| {
        plank_data::registry::registry_data("minecraft:timeline")
            .unwrap_or_default()
            .iter()
            .filter_map(|(id, json)| parse_timeline(id, json))
            .collect()
    })
}

/// The timeline `id` (`minecraft:` optional).
pub(crate) fn timeline(id: &str) -> Option<&'static Timeline> {
    let id = qualified(id);
    timelines().iter().find(|t| t.id == id)
}

/// The time marker `marker` of `clock` (both `minecraft:` optional).
pub(crate) fn time_marker(clock: &str, marker: &str) -> Option<&'static TimeMarker> {
    let (clock, marker) = (qualified(clock), qualified(marker));
    timelines()
        .iter()
        .filter(|t| t.clock == clock)
        .flat_map(|t| &t.markers)
        .find(|m| m.id == marker)
}

/// The markers `/time set` suggests for `clock` (`commandTimeMarkersForClock`).
pub(crate) fn command_time_markers(clock: &str) -> Vec<&'static str> {
    let clock = qualified(clock);
    let mut markers: Vec<&str> = timelines()
        .iter()
        .filter(|t| t.clock == clock)
        .flat_map(|t| &t.markers)
        .filter(|m| m.show_in_commands)
        .map(|m| m.id.as_str())
        .collect();
    markers.sort_unstable();
    markers
}

fn qualified(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

fn parse_timeline(id: &str, json: &str) -> Option<Timeline> {
    let value: Value = serde_json::from_str(json).ok()?;
    let clock = value.get("clock")?.as_str()?.to_owned();
    let period_ticks = value
        .get("period_ticks")
        .and_then(Value::as_i64)
        .and_then(|p| i32::try_from(p).ok());
    let markers = value
        .get("time_markers")
        .and_then(Value::as_object)
        .map_or_else(Vec::new, |markers| {
            markers
                .iter()
                .filter_map(|(marker, info)| {
                    // Either a plain tick count, or `{ticks, show_in_commands = false}`.
                    let (ticks, show_in_commands) = match info {
                        Value::Number(n) => (n.as_i64()?, false),
                        Value::Object(o) => (
                            o.get("ticks")?.as_i64()?,
                            o.get("show_in_commands")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        ),
                        _ => return None,
                    };
                    Some(TimeMarker {
                        id: marker.clone(),
                        ticks: i32::try_from(ticks).ok()?,
                        period_ticks,
                        show_in_commands,
                    })
                })
                .collect()
        });
    Some(Timeline {
        id: id.to_owned(),
        clock,
        period_ticks,
        markers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_day_timeline_and_its_markers() {
        let day = timeline("day").unwrap();
        assert_eq!(day.clock, "minecraft:overworld");
        assert_eq!(day.period_ticks, Some(24_000));
        assert_eq!(
            command_time_markers("minecraft:overworld"),
            [
                "minecraft:day",
                "minecraft:midnight",
                "minecraft:night",
                "minecraft:noon"
            ]
        );
        let noon = time_marker("minecraft:overworld", "noon").unwrap();
        assert_eq!((noon.ticks, noon.show_in_commands), (6000, true));
        let wake = time_marker("overworld", "wake_up_from_sleep").unwrap();
        assert_eq!((wake.ticks, wake.show_in_commands), (0, false));
        assert!(time_marker("minecraft:the_end", "noon").is_none());
        assert!(command_time_markers("minecraft:the_end").is_empty());
        let ids: Vec<&str> = timelines().iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "minecraft:day",
                "minecraft:early_game",
                "minecraft:moon",
                "minecraft:villager_schedule"
            ]
        );
        assert_eq!(timeline("early_game").unwrap().period_ticks, None);
    }

    #[test]
    fn timelines_follow_both_version_data_sets() {
        use plank_data::{GameVersion, game_data};

        let snapshots = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
            game_data::with_version(version, || {
                timelines()
                    .iter()
                    .map(|t| {
                        (
                            t.id.clone(),
                            t.clock.clone(),
                            t.period_ticks,
                            t.markers.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
        });
        assert_eq!(snapshots[0], snapshots[1]);
        assert!(!snapshots[0].is_empty());
    }

    #[test]
    fn marker_arithmetic_matches_clock_time_marker() {
        let noon = time_marker("overworld", "noon").unwrap();
        assert!(noon.occurs_at(6000));
        assert!(noon.occurs_at(30_000));
        assert!(!noon.occurs_at(6001));
        // Before noon: the same day; at or after: the next day.
        assert_eq!(noon.resolve_time_to_move_to(1000), 6000);
        assert_eq!(noon.resolve_time_to_move_to(6000), 30_000);
        assert_eq!(noon.resolve_time_to_move_to(7000), 30_000);
        let absolute = TimeMarker {
            id: "x:y".to_owned(),
            ticks: 50,
            period_ticks: None,
            show_in_commands: false,
        };
        assert!(absolute.occurs_at(50));
        assert_eq!(absolute.resolve_time_to_move_to(1000), 50);
    }

    /// The markers' timelines are the domain's timelines (M9b D6): same ids, clocks and periods.
    #[test]
    fn timelines_agree_with_the_domain() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let domain = plank_game::environment::timeline::timelines();
        assert_eq!(domain.len(), timelines().len());
        for (ours, theirs) in timelines().iter().zip(domain) {
            assert_eq!(ours.id, theirs.id);
            assert_eq!(ours.clock, theirs.clock);
            assert_eq!(ours.period_ticks, theirs.period_ticks);
        }
    }

    #[test]
    fn timeline_queries() {
        let day = timeline("minecraft:day").unwrap();
        assert_eq!(day.current_ticks(50_000), 2000);
        assert_eq!(day.period_count(50_000), 2);
        let early = timeline("early_game").unwrap();
        assert_eq!(early.current_ticks(50_000), 50_000);
        assert_eq!(early.period_count(50_000), 0);
    }
}
