//! The time since rest (M11c1 PH, decision L4): vanilla's `Stats.TIME_SINCE_REST`, which the
//! phantom spawner reads. Plank keeps it in memory only: it counts one a tick, starts from
//! the `minecraft:time_since_rest` of Paper's statistics file when the player joins, and
//! restarts at 0 when the player dies (and when a player starts sleeping in a bed, once Plank
//! has beds: Paper resets it when sleeping starts, not when it ends). It is never written
//! back, so a restart restores the value Paper last wrote (known difference).

/// A player's time since rest, in ticks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PlayerRest {
    ticks: i32,
}

impl PlayerRest {
    /// The counter of a player who joins with `stored` ticks since rest (a negative or
    /// absent value counts as 0).
    pub(crate) fn seeded(stored: i32) -> Self {
        Self {
            ticks: stored.max(0),
        }
    }

    /// One tick of a player who is not sleeping (`awardStat(TIME_SINCE_REST)`).
    pub(crate) fn tick(&mut self) {
        self.ticks = self.ticks.saturating_add(1);
    }

    /// `resetStat(TIME_SINCE_REST)`.
    pub(crate) fn reset(&mut self) {
        self.ticks = 0;
    }

    /// The statistic's value.
    pub(crate) fn ticks(self) -> i32 {
        self.ticks
    }
}

#[cfg(test)]
mod tests {
    use super::PlayerRest;

    #[test]
    fn counts_each_tick_and_starts_from_the_stored_value() {
        let mut rest = PlayerRest::seeded(71_999);
        rest.tick();
        assert_eq!(rest.ticks(), 72_000);
        assert_eq!(PlayerRest::seeded(-5).ticks(), 0);
        assert_eq!(PlayerRest::default().ticks(), 0);
    }

    #[test]
    fn a_reset_restarts_the_count_and_the_count_saturates() {
        let mut rest = PlayerRest::seeded(500);
        rest.reset();
        assert_eq!(rest.ticks(), 0);
        let mut rest = PlayerRest::seeded(i32::MAX);
        rest.tick();
        assert_eq!(rest.ticks(), i32::MAX);
    }
}
