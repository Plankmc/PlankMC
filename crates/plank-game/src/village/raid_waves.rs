//! Raid waves (M11e SK-W): the raider kinds and their per-wave spawn counts.
//!
//! `Raid.RaiderType` holds the five raider kinds and, for each, how many it spawns in a wave
//! before the difficulty's bonus. The arrays have eight entries: waves 0 to 6 (the hardest
//! difficulty's group count) and the bonus wave, which uses the last entry. The counts are
//! static data, kept here so RA builds the waves from one source. RA owns the spawning rules
//! (attempts, riders, captains and the bonus composition).

/// One kind of raider `Raid.RaiderType` spawns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RaiderKind {
    /// `minecraft:vindicator`.
    Vindicator,
    /// `minecraft:evoker`.
    Evoker,
    /// `minecraft:pillager`.
    Pillager,
    /// `minecraft:witch`.
    Witch,
    /// `minecraft:ravager`.
    Ravager,
}

impl RaiderKind {
    /// Every kind.
    pub const ALL: [Self; 5] = [
        Self::Vindicator,
        Self::Evoker,
        Self::Pillager,
        Self::Witch,
        Self::Ravager,
    ];

    /// The entity type name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Vindicator => "minecraft:vindicator",
            Self::Evoker => "minecraft:evoker",
            Self::Pillager => "minecraft:pillager",
            Self::Witch => "minecraft:witch",
            Self::Ravager => "minecraft:ravager",
        }
    }

    /// `RaiderType.spawnsPerWaveBeforeBonus`: the count per wave index (0 to 6, then the bonus
    /// wave).
    pub const fn spawns_per_wave(self) -> &'static [i32; 8] {
        match self {
            Self::Vindicator => &[0, 0, 2, 0, 1, 4, 2, 5],
            Self::Evoker => &[0, 0, 0, 0, 0, 1, 1, 2],
            Self::Pillager => &[0, 4, 3, 3, 4, 4, 4, 2],
            Self::Witch => &[0, 0, 0, 0, 3, 0, 0, 1],
            Self::Ravager => &[0, 0, 0, 1, 0, 1, 0, 2],
        }
    }

    /// The count at wave index `index`, clamped to the table (the source indexes the table
    /// directly; the clamp keeps a bad index total).
    pub fn count_at(self, index: i32) -> i32 {
        let table = self.spawns_per_wave();
        let index = usize::try_from(index).unwrap_or(0).min(table.len() - 1);
        table[index]
    }
}

/// One wave's entry: a raider kind and how many of it to spawn before the bonus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaveGroup {
    /// The kind.
    pub kind: RaiderKind,
    /// The count.
    pub count: i32,
}

/// The base groups of wave index `index` (no bonus), in [`RaiderKind::ALL`] order.
pub fn base_groups(index: i32) -> Vec<WaveGroup> {
    RaiderKind::ALL
        .iter()
        .map(|&kind| WaveGroup {
            kind,
            count: kind.count_at(index),
        })
        .collect()
}

#[cfg(test)]
mod tests;
