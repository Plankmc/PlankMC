//! Vanilla's `TickThrottler` with `CraftBukkit`'s `isIncrementAndUnderThreshold` (M6 D9): each
//! event adds a step, each tick takes one away, and a sender at or above the threshold is
//! spamming.
//!
//! Commands use a step of 20 and a threshold of 20 × `command-spam-threshold-seconds`
//! (default 10, so 200: ten commands in a burst, then one per second); Paper's tab-completion
//! limiter uses a step of 1 and a threshold of 500.

/// Vanilla's default `command-spam-threshold-seconds`.
pub const COMMAND_SPAM_THRESHOLD_SECONDS: i32 = 10;
/// Vanilla's default `chat-spam-threshold-seconds`.
pub const CHAT_SPAM_THRESHOLD_SECONDS: i32 = 10;
/// Paper's `spam-limiter.tab-spam-increment`.
pub const TAB_SPAM_INCREMENT: i32 = 1;
/// Paper's `spam-limiter.tab-spam-limit`.
pub const TAB_SPAM_LIMIT: i32 = 500;

/// A counter that rises per event and decays per tick (`TickThrottler`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickThrottler {
    step: i32,
    threshold: i32,
    count: i32,
}

impl TickThrottler {
    /// A throttler adding `step` per event; `threshold <= 0` disables it.
    pub const fn new(step: i32, threshold: i32) -> Self {
        Self {
            step,
            threshold,
            count: 0,
        }
    }

    /// The command spam throttler (`TickThrottler(20, 20 * threshold seconds)`), where
    /// `threshold_seconds` is `command-spam-threshold-seconds`.
    pub const fn commands(threshold_seconds: i32) -> Self {
        Self::new(20, 20i32.wrapping_mul(threshold_seconds))
    }

    /// The chat spam throttler (`TickThrottler(20, 20 * threshold seconds)`), where
    /// `threshold_seconds` is `chat-spam-threshold-seconds`.
    pub const fn chat(threshold_seconds: i32) -> Self {
        Self::new(20, 20i32.wrapping_mul(threshold_seconds))
    }

    /// Paper's tab-completion spam throttler.
    pub const fn tab_completion() -> Self {
        Self::new(TAB_SPAM_INCREMENT, TAB_SPAM_LIMIT)
    }

    /// One tick: the count decays by one.
    pub fn tick(&mut self) {
        if self.count > 0 {
            self.count -= 1;
        }
    }

    /// Counts one event and reports whether the sender is still under the threshold
    /// (`isIncrementAndUnderThreshold`; a disabled throttler counts nothing).
    pub fn increment_and_under_threshold(&mut self) -> bool {
        if self.threshold <= 0 {
            return true;
        }
        self.count = self.count.saturating_add(self.step);
        self.count < self.threshold
    }

    /// The current count.
    pub const fn count(&self) -> i32 {
        self.count
    }

    /// Replaces the threshold.
    pub fn set_threshold(&mut self, threshold: i32) {
        self.threshold = threshold;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_commands_in_a_burst_then_one_per_second() {
        let mut throttler = TickThrottler::commands(COMMAND_SPAM_THRESHOLD_SECONDS);
        for _ in 0..9 {
            assert!(throttler.increment_and_under_threshold());
        }
        // The tenth reaches 200, the threshold.
        assert!(!throttler.increment_and_under_threshold());

        let mut throttler = TickThrottler::commands(COMMAND_SPAM_THRESHOLD_SECONDS);
        for _ in 0..9 {
            assert!(throttler.increment_and_under_threshold());
        }
        for _ in 0..20 {
            throttler.tick();
        }
        assert!(throttler.increment_and_under_threshold());
        assert_eq!(throttler.count(), 180);
    }

    #[test]
    fn chat_throttle_kicks_after_ten_messages() {
        let mut throttler = TickThrottler::chat(CHAT_SPAM_THRESHOLD_SECONDS);
        for _ in 0..9 {
            assert!(throttler.increment_and_under_threshold());
        }
        assert!(!throttler.increment_and_under_threshold());
    }

    /// The threshold is 20 × the configured seconds, so the kick point moves with the
    /// setting; zero and negative seconds disable the throttler (`TickThrottler`).
    #[test]
    fn configured_threshold_seconds_scale_the_kick_point() {
        let mut five = TickThrottler::chat(5);
        for _ in 0..4 {
            assert!(five.increment_and_under_threshold());
        }
        assert!(!five.increment_and_under_threshold());

        let mut thirty = TickThrottler::commands(30);
        for _ in 0..29 {
            assert!(thirty.increment_and_under_threshold());
        }
        assert!(!thirty.increment_and_under_threshold());

        for seconds in [0, -3] {
            let mut off = TickThrottler::chat(seconds);
            for _ in 0..100 {
                assert!(off.increment_and_under_threshold());
            }
        }
    }

    #[test]
    fn ticks_never_go_below_zero_and_zero_threshold_disables() {
        let mut throttler = TickThrottler::tab_completion();
        throttler.tick();
        assert_eq!(throttler.count(), 0);
        for _ in 0..499 {
            assert!(throttler.increment_and_under_threshold());
        }
        assert!(!throttler.increment_and_under_threshold());

        let mut off = TickThrottler::new(20, 0);
        for _ in 0..100 {
            assert!(off.increment_and_under_threshold());
        }
        assert_eq!(off.count(), 0);
    }
}
