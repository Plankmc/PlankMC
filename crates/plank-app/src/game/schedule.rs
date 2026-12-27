//! The clock of the game loop: when the next tick is due, and how long the loop keeps
//! handling messages once it is.

use std::time::{Duration, Instant};

use super::TICK;

/// Paper's `misc.catchup-ticks` at its default: the ticks the loop may owe, the one that
/// starts included. What is owed beyond them is given up at once.
const CATCH_UP_TICKS: u128 = 5;

/// When the next tick is due (Paper's tick `Schedule`).
#[derive(Debug)]
pub(super) struct Schedule {
    /// The deadline of the last tick that started.
    last_deadline: Instant,
    /// The scheduled time of the next tick.
    pub(super) next_tick: Instant,
}

impl Schedule {
    /// A schedule whose first tick is due at `first_tick`, a `period` apart.
    pub(super) fn new(first_tick: Instant, period: Duration) -> Self {
        Self {
            last_deadline: first_tick.checked_sub(period).unwrap_or(first_tick),
            next_tick: first_tick,
        }
    }

    /// A tick that starts at `now`: schedules the one after it, a `period` later. The
    /// periods since the last deadline count in the new period after a `/tick rate`.
    pub(super) fn advance(&mut self, now: Instant, period: Duration) {
        let since = now.saturating_duration_since(self.last_deadline);
        let owed = (since.as_nanos() / period.as_nanos().max(1)).max(1);
        let given_up = u32::try_from(owed.saturating_sub(CATCH_UP_TICKS)).unwrap_or(u32::MAX);
        self.last_deadline += period.saturating_mul(given_up) + period;
        self.next_tick = self.last_deadline + period;
    }

    /// A sprinting tick that starts at `now` is due at once, and so is the next.
    pub(super) fn sprint(&mut self, now: Instant) {
        self.last_deadline = now;
        self.next_tick = now;
    }
}

/// Whether the loop, its tick overdue, takes one more message: it has `handled` that many
/// since the tick came due, over `spent`. At least one passes; then a tick period (never
/// less than a tick of the normal rate) and the number of network messages that can be
/// waiting bound them. Messages keep their order: the rest waits for the next round.
pub(super) fn takes_overdue_message(handled: usize, spent: Duration, period: Duration) -> bool {
    handled == 0 || (handled < crate::inbox::NETWORK_CREDITS && spent < period.max(TICK))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::NETWORK_CREDITS;

    const PERIOD: Duration = Duration::from_millis(50);

    fn ms(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    /// Ten minutes of loop rounds that each take 430 ms: at every tick the schedule owes
    /// less than five periods, the one that starts included.
    #[test]
    fn slow_rounds_never_leave_more_than_five_ticks_behind() {
        let start = Instant::now();
        let mut schedule = Schedule::new(start, PERIOD);
        for round in 0..1400 {
            let now = start + ms(430 * round);
            schedule.advance(now, PERIOD);
            let owed = now.saturating_duration_since(schedule.next_tick);
            assert!(owed <= PERIOD * 4, "round {round}: {owed:?} owed");
        }
    }

    /// Ten periods late: eleven are due, the five newest are kept.
    #[test]
    fn what_is_over_five_periods_is_given_up() {
        let start = Instant::now();
        let mut schedule = Schedule::new(start, PERIOD);
        schedule.advance(start + PERIOD * 10 + ms(20), PERIOD);
        assert_eq!(schedule.next_tick, start + PERIOD * 7);
    }

    #[test]
    fn a_tick_a_few_periods_late_is_made_up() {
        let start = Instant::now();
        let mut schedule = Schedule::new(start, PERIOD);
        schedule.advance(start + PERIOD * 3, PERIOD);
        assert_eq!(schedule.next_tick, start + PERIOD);
    }

    #[test]
    fn a_sprint_leaves_no_ticks_owed() {
        let start = Instant::now();
        let mut schedule = Schedule::new(start, PERIOD);
        let sprinted = start + ms(10_000);
        schedule.sprint(sprinted);
        assert_eq!(schedule.next_tick, sprinted);
        schedule.advance(sprinted + ms(3), PERIOD);
        // As Paper: the sprint's last tick is the deadline the next one counts from.
        assert_eq!(schedule.next_tick, sprinted + PERIOD * 2);
    }

    /// `/tick rate` changes the period: the periods are counted anew from the last
    /// deadline, with no more owed than before.
    #[test]
    fn a_changed_tick_rate_goes_on_from_the_last_deadline() {
        let start = Instant::now();
        for period in [ms(10), ms(1000)] {
            let mut schedule = Schedule::new(start, PERIOD);
            schedule.advance(start, PERIOD);
            schedule.advance(start + PERIOD, period);
            assert_eq!(schedule.next_tick, start + period * 2, "{period:?}");
        }
    }

    /// How many messages of `cost` each are taken once a tick is due.
    fn taken(cost: Duration) -> usize {
        let mut handled = 0;
        while handled <= NETWORK_CREDITS
            && takes_overdue_message(handled, cost * u32::try_from(handled).unwrap(), PERIOD)
        {
            handled += 1;
        }
        handled
    }

    #[test]
    fn dear_messages_do_not_hold_the_due_tick_back() {
        assert_eq!(taken(ms(20)), 3);
    }

    #[test]
    fn a_due_tick_lets_at_least_one_message_through() {
        assert_eq!(taken(ms(100_000)), 1);
        assert!(takes_overdue_message(0, ms(100_000), PERIOD));
    }

    #[test]
    fn cheap_messages_are_bounded_by_their_number() {
        assert_eq!(taken(Duration::ZERO), NETWORK_CREDITS);
    }

    /// A keep-alive answer behind a full queue of packets of 100 us each, with ticks of
    /// half a second: handled long before the 30 seconds it has.
    #[test]
    fn a_keep_alive_answer_behind_a_full_queue_comes_through_in_time() {
        let (cost, tick) = (Duration::from_micros(100), ms(500));
        let (mut waiting, mut wall) = (NETWORK_CREDITS + 1, Duration::ZERO);
        while waiting > 0 {
            let mut spent = Duration::ZERO;
            let mut handled = 0;
            while waiting > 0 && takes_overdue_message(handled, spent, PERIOD) {
                handled += 1;
                waiting -= 1;
                spent += cost;
            }
            wall += spent + tick;
        }
        assert!(wall < Duration::from_secs(10), "{wall:?}");
    }
}
