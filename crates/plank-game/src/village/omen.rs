//! Omen effects (M11e SK-W): the hooks RA calls when a bad omen becomes a raid omen or a
//! raid omen expires.
//!
//! The effects themselves already exist as data (`minecraft:bad_omen`, `minecraft:raid_omen`
//! and `minecraft:hero_of_the_village`, [`crate::living::effects::behaviour`]). The source's
//! rules: a player with bad omen who enters a village turns it into a raid omen of the same
//! amplifier (bad omen is consumed), and the raid omen starts or joins a raid when it expires.
//! [`OmenHooks`] is the neutral seam for that transition; RA implements the rules and the
//! application implements the hooks.

/// `Raid.MAX_RAID_OMEN_LEVEL` (`Raid.DEFAULT_MAX_RAID_OMEN_LEVEL`): the highest omen level.
pub const MAX_RAID_OMEN_LEVEL: i32 = super::raid::DEFAULT_MAX_RAID_OMEN_LEVEL;

/// The effect ids the omen rules read (`MobEffects.BAD_OMEN`, `RAID_OMEN` and
/// `HERO_OF_THE_VILLAGE`).
pub mod effects {
    /// `minecraft:bad_omen`.
    pub const BAD_OMEN: &str = "minecraft:bad_omen";
    /// `minecraft:raid_omen`.
    pub const RAID_OMEN: &str = "minecraft:raid_omen";
    /// `minecraft:hero_of_the_village`.
    pub const HERO_OF_THE_VILLAGE: &str = "minecraft:hero_of_the_village";
}

/// What the omen rules report to the rest of the game (M11e SK-W).
///
/// The neutral implementation does nothing. Implementations must not draw from a random
/// here: the omen rules own their draws, if any, before they call a hook.
pub trait OmenHooks {
    /// A player's bad omen was consumed entering a village: the raid it started or joined,
    /// if the village had one.
    fn bad_omen_consumed(&mut self, player: i32, raid: Option<i32>) {
        let _ = (player, raid);
    }

    /// A player's raid omen expired: the raid it started or joined, if any.
    fn raid_omen_expired(&mut self, player: i32, raid: Option<i32>) {
        let _ = (player, raid);
    }

    /// A player's omen level changed (`raid_omen` amplifier), for the client's effect icon.
    fn omen_level_changed(&mut self, player: i32, level: i32) {
        let _ = (player, level);
    }
}

/// The neutral omen hooks: nothing is reported.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOmenHooks;

impl OmenHooks for NoOmenHooks {}

/// A raid's omen level while the raid is forming (the stored `raid_omen_level`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RaidOmen {
    /// The omen level, 0 to [`MAX_RAID_OMEN_LEVEL`].
    pub level: i32,
    /// Ticks left before it expires.
    pub ticks_left: i32,
}

impl RaidOmen {
    /// The omen of `level` with `ticks_left` left, the level clamped.
    pub fn new(level: i32, ticks_left: i32) -> Self {
        Self {
            level: level.clamp(0, MAX_RAID_OMEN_LEVEL),
            ticks_left,
        }
    }

    /// Whether the omen is gone (expired or never applied).
    pub const fn is_expired(&self) -> bool {
        self.ticks_left <= 0
    }

    /// The hero effect's amplifier for this omen level (`raidOmenLevel - 1`).
    pub const fn hero_amplifier(&self) -> i32 {
        self.level - 1
    }

    /// One tick, `false` when it just expired.
    pub fn tick(&mut self) -> bool {
        if self.ticks_left > 0 {
            self.ticks_left -= 1;
        }
        self.ticks_left > 0
    }
}
