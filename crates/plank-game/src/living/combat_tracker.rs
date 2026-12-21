//! The combat tracker (M10 design D22, D31): the damage entries of the current fight, the
//! 100/300-tick reset, Paper's 10240-entry cap (`max-tracking-combat-entries`), and what the
//! death message reads ([`super::death_message`]).
//!
//! Times are the level's game time at each call; only their differences matter. Entries keep
//! the names the death message needs, resolved when the hit is recorded (vanilla reads them
//! from the live entities when the message is built; a name changing between the hit and the
//! death is the only difference).

use plank_types::TextComponent;

use super::damage::DamageSource;

/// Paper's `max-tracking-combat-entries` default (D2).
pub const MAX_ENTRIES: usize = 10240;

/// `CombatTracker.RESET_DAMAGE_STATUS_TIME`: entries are dropped this long after the last hit.
pub const RESET_DAMAGE_STATUS_TIME: i64 = 100;

/// `CombatTracker.RESET_COMBAT_STATUS_TIME`: the reset delay while in combat.
pub const RESET_COMBAT_STATUS_TIME: i64 = 300;

/// `FallLocation`: where a fall started (the `death.fell.accident.*` keys).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallLocation {
    /// `generic`.
    Generic,
    /// `ladder` (ladders and trapdoors).
    Ladder,
    /// `vines`.
    Vines,
    /// `weeping_vines`.
    WeepingVines,
    /// `twisting_vines`.
    TwistingVines,
    /// `scaffolding`.
    Scaffolding,
    /// `other_climbable`.
    OtherClimbable,
    /// `water`.
    Water,
}

impl FallLocation {
    /// The location's id (`death.fell.accident.<id>`).
    pub const fn id(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::Ladder => "ladder",
            Self::Vines => "vines",
            Self::WeepingVines => "weeping_vines",
            Self::TwistingVines => "twisting_vines",
            Self::Scaffolding => "scaffolding",
            Self::OtherClimbable => "other_climbable",
            Self::Water => "water",
        }
    }

    /// `blockToFallLocation`: the location of a climbable block (`trapdoor` is whether the
    /// block is in `#minecraft:trapdoors`).
    pub fn of_block(name: &str, trapdoor: bool) -> Self {
        match name {
            "minecraft:ladder" => Self::Ladder,
            _ if trapdoor => Self::Ladder,
            "minecraft:vine" => Self::Vines,
            "minecraft:weeping_vines" | "minecraft:weeping_vines_plant" => Self::WeepingVines,
            "minecraft:twisting_vines" | "minecraft:twisting_vines_plant" => Self::TwistingVines,
            "minecraft:scaffolding" => Self::Scaffolding,
            _ => Self::OtherClimbable,
        }
    }
}

/// An entity named by a combat entry.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedEntity {
    /// Its display name.
    pub name: TextComponent,
    /// The display name of its main-hand item when that item has a custom name (living
    /// entities only).
    pub held_item_name: Option<TextComponent>,
}

/// One recorded hit (`CombatEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct CombatEntry {
    /// The source.
    pub source: DamageSource,
    /// The damage.
    pub damage: f32,
    /// The fall distance at the time (the fall variants of the message).
    pub fall_distance: f64,
    /// Where the fall started (`getCurrentFallLocation`), when climbing or in water.
    pub fall_location: Option<FallLocation>,
    /// The source's causing entity (`DamageSource.getEntity`).
    pub causing: Option<NamedEntity>,
    /// The source's direct entity.
    pub direct: Option<NamedEntity>,
    /// The kill credit's player at the time (`getKillCredit`, the `.player` messages).
    pub kill_credit: Option<TextComponent>,
}

impl CombatEntry {
    /// An entry with no names or fall location.
    pub fn new(source: DamageSource, damage: f32, fall_distance: f64) -> Self {
        Self {
            source,
            damage,
            fall_distance,
            fall_location: None,
            causing: None,
            direct: None,
            kill_credit: None,
        }
    }
}

/// `CombatTracker`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CombatTracker {
    /// The entries of the current fight, oldest first.
    pub entries: Vec<CombatEntry>,
    /// `inCombat`.
    pub in_combat: bool,
    /// `takingDamage`.
    pub taking_damage: bool,
    /// The game time of the last hit.
    pub last_damage_time: i64,
    /// `combatStartTime`.
    pub combat_start_time: i64,
    /// `combatEndTime`.
    pub combat_end_time: i64,
}

impl CombatTracker {
    /// The middle of `recordDamage` (the pipeline rechecks the status first and calls
    /// [`Self::enter_combat`] after): appends the entry (up to Paper's cap) and marks the
    /// tracker as taking damage.
    pub fn record(&mut self, entry: CombatEntry, game_time: i64) {
        if self.entries.len() < MAX_ENTRIES {
            self.entries.push(entry);
        }
        self.last_damage_time = game_time;
        self.taking_damage = true;
    }

    /// The tail of `recordDamage`: enters combat when not in combat yet, the source's causing
    /// entity is living (`living_cause`) and the entity is alive; `true` when it entered
    /// (`onEnterCombat`).
    pub fn enter_combat(&mut self, living_cause: bool, alive: bool, game_time: i64) -> bool {
        if self.in_combat || !alive || !living_cause {
            return false;
        }
        self.in_combat = true;
        self.combat_start_time = game_time;
        self.combat_end_time = game_time;
        true
    }

    /// `recheckStatus` for a living entity (every 20 ticks and before each record). Returns
    /// the combat duration when the entity left combat (`onLeaveCombat`).
    pub fn recheck_status(&mut self, game_time: i64) -> Option<i32> {
        self.recheck_status_alive(game_time, true)
    }

    /// `recheckStatus`: once the entity is dead (`alive` false, the death's recheck), or 100
    /// ticks (300 in combat) after the last hit, the entries are dropped and combat ends.
    /// Returns the combat duration when the entity left combat (`onLeaveCombat`:
    /// `player_combat_end`).
    pub fn recheck_status_alive(&mut self, game_time: i64, alive: bool) -> Option<i32> {
        let reset = if self.in_combat {
            RESET_COMBAT_STATUS_TIME
        } else {
            RESET_DAMAGE_STATUS_TIME
        };
        if !self.taking_damage || (alive && game_time - self.last_damage_time <= reset) {
            return None;
        }
        let was_in_combat = self.in_combat;
        self.taking_damage = false;
        self.in_combat = false;
        self.combat_end_time = game_time;
        self.entries.clear();
        was_in_combat.then(|| self.combat_duration(game_time))
    }

    /// `getCombatDuration`: from the start to now while in combat, else to the end.
    pub fn combat_duration(&self, game_time: i64) -> i32 {
        let end = if self.in_combat {
            game_time
        } else {
            self.combat_end_time
        };
        i32::try_from(end - self.combat_start_time).unwrap_or(i32::MAX)
    }

    /// `getMostSignificantFall`: the entry before the longest fall hurt (the fall itself when
    /// it is the first entry) if that fall exceeded 5 blocks, else the heaviest entry with a
    /// fall location if it dealt more than 5.
    pub fn most_significant_fall(&self) -> Option<&CombatEntry> {
        let mut best: Option<&CombatEntry> = None;
        let mut best_distance = 0.0_f64;
        let mut alternative: Option<&CombatEntry> = None;
        let mut alternative_damage = 0.0_f32;
        for (index, entry) in self.entries.iter().enumerate() {
            let always = entry
                .source
                .is_tagged("minecraft:always_most_significant_fall");
            let distance = if always {
                f64::from(f32::MAX)
            } else {
                entry.fall_distance
            };
            if (entry.source.is_tagged("minecraft:is_fall") || always)
                && distance > 0.0
                && (best.is_none() || distance > best_distance)
            {
                best = Some(if index > 0 {
                    &self.entries[index - 1]
                } else {
                    entry
                });
                best_distance = distance;
            }
            if entry.fall_location.is_some()
                && (alternative.is_none() || entry.damage > alternative_damage)
            {
                alternative = Some(entry);
                alternative_damage = entry.damage;
            }
        }
        if best_distance > 5.0 && best.is_some() {
            best
        } else if alternative_damage > 5.0 {
            alternative
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(kind: &str) -> CombatEntry {
        CombatEntry::new(DamageSource::of(kind), 1.0, 0.0)
    }

    /// D22: entries reset 100 ticks after the last hit, 300 in combat; leaving combat reports
    /// the duration; a dead entity resets at once; Paper's cap holds.
    #[test]
    fn combat_tracker_reset_100_300() {
        let mut tracker = CombatTracker::default();
        tracker.record(hit("minecraft:generic"), 1000);
        assert_eq!(tracker.recheck_status(1100), None);
        assert_eq!(tracker.entries.len(), 1);
        assert_eq!(tracker.recheck_status(1101), None);
        assert!(tracker.entries.is_empty());
        assert!(!tracker.taking_damage);

        tracker.record(hit("minecraft:player_attack"), 2000);
        assert!(tracker.enter_combat(true, true, 2000));
        assert!(!tracker.enter_combat(true, true, 2010));
        tracker.record(hit("minecraft:player_attack"), 2050);
        assert_eq!(tracker.recheck_status(2350), None);
        assert_eq!(tracker.combat_duration(2350), 350);
        assert_eq!(tracker.recheck_status(2351), Some(351));
        assert!(!tracker.in_combat);
        assert!(tracker.entries.is_empty());

        tracker.record(hit("minecraft:generic"), 3000);
        assert_eq!(tracker.recheck_status_alive(3000, false), None);
        assert!(tracker.entries.is_empty());

        assert!(!tracker.enter_combat(false, true, 4000));
        assert!(!tracker.enter_combat(true, false, 4000));

        let mut full = CombatTracker::default();
        for tick in 0..=MAX_ENTRIES {
            full.record(hit("minecraft:generic"), i64::try_from(tick).unwrap());
        }
        assert_eq!(full.entries.len(), MAX_ENTRIES);
    }

    /// Without damage being taken the recheck changes nothing, even long after the last hit
    /// or once dead; a reset stamps the end time, clears the entries and only a tracker that
    /// was in combat reports a duration.
    #[test]
    fn recheck_guards_and_end_fields() {
        let mut tracker = CombatTracker {
            entries: vec![hit("minecraft:generic")],
            in_combat: true,
            taking_damage: false,
            last_damage_time: 1000,
            combat_start_time: 900,
            combat_end_time: 950,
        };
        assert_eq!(tracker.recheck_status_alive(5000, true), None);
        assert_eq!(tracker.recheck_status_alive(5000, false), None);
        assert_eq!(tracker.entries.len(), 1);
        assert_eq!(
            (tracker.in_combat, tracker.combat_end_time),
            (true, 950),
            "the guard leaves every field alone"
        );

        // Dead while in combat: resets at once and reports the span to the recheck time.
        let mut tracker = CombatTracker::default();
        tracker.record(hit("minecraft:player_attack"), 2000);
        assert!(tracker.enter_combat(true, true, 2000));
        assert_eq!(tracker.recheck_status_alive(2100, false), Some(100));
        assert_eq!(
            (
                tracker.taking_damage,
                tracker.in_combat,
                tracker.combat_end_time,
                tracker.combat_duration(9999)
            ),
            (false, false, 2100, 100)
        );
        assert!(tracker.entries.is_empty());

        // Expired outside combat: fields reset and the end stamped, but nothing reported.
        let mut tracker = CombatTracker::default();
        tracker.record(hit("minecraft:generic"), 3000);
        assert_eq!(tracker.recheck_status(3200), None);
        assert_eq!(
            (
                tracker.taking_damage,
                tracker.in_combat,
                tracker.combat_end_time
            ),
            (false, false, 3200)
        );
    }

    #[test]
    fn fall_locations_from_blocks() {
        assert_eq!(
            FallLocation::of_block("minecraft:ladder", false),
            FallLocation::Ladder
        );
        assert_eq!(
            FallLocation::of_block("minecraft:oak_trapdoor", true),
            FallLocation::Ladder
        );
        assert_eq!(
            FallLocation::of_block("minecraft:weeping_vines_plant", false),
            FallLocation::WeepingVines
        );
        assert_eq!(
            FallLocation::of_block("minecraft:cave_vines", false),
            FallLocation::OtherClimbable
        );
    }
}
