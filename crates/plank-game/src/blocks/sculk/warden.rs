//! The warden spawn tracker (M11c2 SC): the per-player counters a sculk shrieker warns
//! with, vanilla's `WardenSpawnTracker`.
//!
//! The tracker lives on the player: `ServerPlayer` keeps it, saves it under the
//! `warden_spawn_tracker` compound of the player data, and ticks it every tick
//! (`ticksSinceLastWarning`, `warningLevel`, `cooldownTicks`). The level's block phase reads the
//! snapshot in [`PlayerFacts`](crate::world::PlayerFacts) and asks for changes through
//! [`WorldContext::warden_tracker_updates`](crate::world::WorldContext); the application
//! applies them to its players, whose trackers it loads from and saves to the player data.
//!
//! [`try_warn`] is `WardenSpawnTracker.tryWarn`: a warden nearby refuses, a cooldown on any
//! nearby tracker refuses, then the highest warning level goes up and every nearby player's
//! tracker copies it.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::game_event::block_center;

/// `WardenSpawnTracker.MAX_WARNING_LEVEL`.
pub const MAX_WARNING_LEVEL: i32 = 4;
/// `WardenSpawnTracker.PLAYER_SEARCH_RADIUS`.
pub const PLAYER_SEARCH_RADIUS: f64 = 16.0;
/// `WardenSpawnTracker.WARNING_CHECK_DIAMETER`: the box the nearby-warden check covers.
pub const WARNING_CHECK_DIAMETER: f64 = 48.0;
/// `WardenSpawnTracker.DECREASE_WARNING_LEVEL_EVERY_INTERVAL`.
pub const DECREASE_WARNING_LEVEL_EVERY_INTERVAL: i32 = 12000;
/// `WardenSpawnTracker.WARNING_LEVEL_INCREASE_COOLDOWN`.
pub const WARNING_LEVEL_INCREASE_COOLDOWN: i32 = 200;

/// The player-data key of the tracker (`warden_spawn_tracker`).
pub const NBT_KEY: &str = "warden_spawn_tracker";

/// A player's warden spawn tracker (`WardenSpawnTracker`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WardenTracker {
    /// Ticks since the last warning.
    pub ticks_since_last_warning: i32,
    /// The warning level, 0..=4.
    pub warning_level: i32,
    /// The ticks before another warning is possible.
    pub cooldown_ticks: i32,
}

impl WardenTracker {
    /// `tick`: the level decreases every 12000 ticks without a warning; the cooldown counts
    /// down.
    pub fn tick(&mut self) {
        if self.ticks_since_last_warning >= DECREASE_WARNING_LEVEL_EVERY_INTERVAL {
            self.warning_level = (self.warning_level - 1).clamp(0, MAX_WARNING_LEVEL);
            self.ticks_since_last_warning = 0;
        } else {
            self.ticks_since_last_warning += 1;
        }
        if self.cooldown_ticks > 0 {
            self.cooldown_ticks -= 1;
        }
    }

    /// `reset`.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// `onCooldown`.
    pub const fn on_cooldown(&self) -> bool {
        self.cooldown_ticks > 0
    }

    /// `increaseWarningLevel`: no warning during the cooldown; otherwise one level up with a
    /// fresh 200-tick cooldown.
    pub fn increase_warning_level(&mut self) {
        if self.on_cooldown() {
            return;
        }
        self.ticks_since_last_warning = 0;
        self.cooldown_ticks = WARNING_LEVEL_INCREASE_COOLDOWN;
        self.warning_level = (self.warning_level + 1).clamp(0, MAX_WARNING_LEVEL);
    }

    /// `copyData`.
    pub fn copy_data(&mut self, from: Self) {
        *self = from;
    }

    /// Reads the `warden_spawn_tracker` compound of a player document (absent keys are 0,
    /// clamped non-negative).
    pub fn load(nbt: &plank_nbt::Compound) -> Self {
        let Some(compound) = nbt.compound(NBT_KEY) else {
            return Self::default();
        };
        Self {
            ticks_since_last_warning: compound.int("ticks_since_last_warning").unwrap_or(0).max(0),
            warning_level: compound
                .int("warning_level")
                .unwrap_or(0)
                .clamp(0, MAX_WARNING_LEVEL),
            cooldown_ticks: compound.int("cooldown_ticks").unwrap_or(0).max(0),
        }
    }

    /// Writes the `warden_spawn_tracker` compound (all three keys, as the codec does).
    pub fn save(&self, nbt: &mut plank_nbt::Compound) {
        let compound = plank_nbt::Compound::new()
            .with("ticks_since_last_warning", self.ticks_since_last_warning)
            .with("warning_level", self.warning_level)
            .with("cooldown_ticks", self.cooldown_ticks);
        nbt.insert(NBT_KEY, compound);
    }
}

/// `WardenSpawnTracker.hasNearbyWarden`: a warden in the 48-block box around `pos`.
pub fn has_nearby_warden(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let origin = block_center(pos);
    world.context_ref().entities.iter().any(|entity| {
        let p = entity.base.pos;
        (p.x - origin.x).abs() < WARNING_CHECK_DIAMETER / 2.0
            && (p.y - origin.y).abs() < WARNING_CHECK_DIAMETER / 2.0
            && (p.z - origin.z).abs() < WARNING_CHECK_DIAMETER / 2.0
            && crate::entity::types::type_name(entity.base.type_id) == Some("minecraft:warden")
    })
}

/// The tracker `world` knows for player `id`: the last update queued this tick, else the
/// player snapshot, else a fresh tracker.
pub fn tracker_of(world: &dyn BlockWorld, id: i32) -> WardenTracker {
    if let Some((_, tracker)) = world
        .context_ref()
        .warden_tracker_updates
        .iter()
        .rev()
        .find(|(player, _)| *player == id)
    {
        return *tracker;
    }
    world
        .players()
        .iter()
        .find(|player| player.entity_id == id)
        .map_or_else(WardenTracker::default, |player| player.warden_tracker)
}

/// Queues a tracker change for player `id` (the application applies it to its player).
pub fn queue_update(world: &mut dyn BlockWorld, id: i32, tracker: WardenTracker) {
    world.context().warden_tracker_updates.push((id, tracker));
}

/// `WardenSpawnTracker.tryWarn`: the new warning level, or `None` when refused. `trigger` is
/// the player who caused the vibration (always counted, inside the radius or not).
pub fn try_warn(world: &mut dyn BlockWorld, pos: BlockPos, trigger: i32) -> Option<i32> {
    if has_nearby_warden(world.as_dyn(), pos) {
        return None;
    }
    let origin = block_center(pos);
    let mut players: Vec<i32> = world
        .players()
        .iter()
        .filter(|player| {
            !player.spectator
                && player.alive
                && (player.feet.x - origin.x).powi(2)
                    + (player.feet.y - origin.y).powi(2)
                    + (player.feet.z - origin.z).powi(2)
                    < PLAYER_SEARCH_RADIUS * PLAYER_SEARCH_RADIUS
        })
        .map(|player| player.entity_id)
        .collect();
    if !players.contains(&trigger) {
        players.push(trigger);
    }
    let trackers: Vec<WardenTracker> = players
        .iter()
        .map(|id| tracker_of(world.as_dyn(), *id))
        .collect();
    if trackers.iter().any(WardenTracker::on_cooldown) {
        return None;
    }
    let mut highest = trackers
        .iter()
        .copied()
        .max_by_key(|tracker| tracker.warning_level)?;
    highest.increase_warning_level();
    for id in players {
        queue_update(world, id, highest);
    }
    Some(highest.warning_level)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    #[test]
    fn the_tracker_ticks_like_vanilla() {
        let mut tracker = WardenTracker::default();
        for _ in 0..=DECREASE_WARNING_LEVEL_EVERY_INTERVAL {
            tracker.tick();
        }
        assert_eq!(tracker.ticks_since_last_warning, 0);
        assert_eq!(tracker.warning_level, 0);
        tracker.increase_warning_level();
        assert_eq!(tracker.warning_level, 1);
        assert!(tracker.on_cooldown());
        // No second increase during the cooldown.
        tracker.increase_warning_level();
        assert_eq!(tracker.warning_level, 1);
        for _ in 0..WARNING_LEVEL_INCREASE_COOLDOWN {
            tracker.tick();
        }
        assert!(!tracker.on_cooldown());
        tracker.increase_warning_level();
        assert_eq!(tracker.warning_level, 2);
    }

    #[test]
    fn the_tracker_round_trips_through_player_nbt() {
        let tracker = WardenTracker {
            ticks_since_last_warning: 12,
            warning_level: 3,
            cooldown_ticks: 7,
        };
        let mut nbt = plank_nbt::Compound::new();
        tracker.save(&mut nbt);
        assert!(nbt.compound(NBT_KEY).is_some());
        assert_eq!(WardenTracker::load(&nbt), tracker);
        assert_eq!(
            WardenTracker::load(&plank_nbt::Compound::new()),
            WardenTracker::default()
        );
        // Out-of-range values are clamped.
        let bad = plank_nbt::Compound::new().with(
            NBT_KEY,
            plank_nbt::Compound::new()
                .with("warning_level", 9)
                .with("cooldown_ticks", -3),
        );
        let loaded = WardenTracker::load(&bad);
        assert_eq!(loaded.warning_level, MAX_WARNING_LEVEL);
        assert_eq!(loaded.cooldown_ticks, 0);
    }

    #[test]
    fn try_warn_raises_every_nearby_tracker() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 0, 0);
        let mut first =
            crate::world::PlayerFacts::standing(1, plank_types::Vec3::new(1.0, 0.0, 0.0));
        first.warden_tracker.warning_level = 2;
        world.add_player(first);
        world.add_player(crate::world::PlayerFacts::standing(
            2,
            plank_types::Vec3::new(2.0, 0.0, 0.0),
        ));
        assert_eq!(try_warn(&mut world, pos, 1), Some(3));
        let updates = world.context_ref().warden_tracker_updates.clone();
        assert_eq!(updates.len(), 2);
        assert!(
            updates
                .iter()
                .all(|(_, tracker)| tracker.warning_level == 3)
        );
    }
}
