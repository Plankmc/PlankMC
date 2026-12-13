//! Tick history for `/plank tps` (Paper's `tickTimes*` windows): per tick, the wall time from
//! the start of the previous tick to the start of this one and the time the tick itself took.
//! TPS over a window is the ticks in it divided by the time they spanned; MSPT is the
//! average, least and greatest tick duration.

use std::collections::VecDeque;
use std::time::Duration;

/// The longest window the history answers (the 15 minute TPS).
const MAX_SPAN: Duration = Duration::from_mins(15);

/// One tick.
#[derive(Debug, Clone, Copy)]
struct Frame {
    /// Nanoseconds since the previous tick started.
    interval: u64,
    /// Nanoseconds the tick took.
    busy: u64,
}

/// MSPT over a window, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Mspt {
    pub average: f64,
    pub least: f64,
    pub greatest: f64,
}

/// What `/plank tps` shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TickReport {
    /// TPS over the last 1, 5 and 15 minutes.
    pub tps: [f64; 3],
    /// MSPT over the last 5 seconds, 10 seconds and 1 minute (`None` before any tick).
    pub mspt: [Option<Mspt>; 3],
}

/// The rolling tick history.
#[derive(Debug, Default)]
pub(crate) struct TickHistory {
    frames: VecDeque<Frame>,
    span: u64,
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

impl TickHistory {
    /// Records a tick: `interval` since the previous tick started, `busy` its own duration.
    pub fn record(&mut self, interval: Duration, busy: Duration) {
        let frame = Frame {
            interval: nanos(interval),
            busy: nanos(busy),
        };
        self.span = self.span.saturating_add(frame.interval);
        self.frames.push_back(frame);
        while self.span > nanos(MAX_SPAN) && self.frames.len() > 1 {
            if let Some(old) = self.frames.pop_front() {
                self.span -= old.interval;
            }
        }
    }

    /// The newest frames spanning at least `window` (all of them when the history is shorter).
    fn recent(&self, window: Duration) -> impl Iterator<Item = Frame> + '_ {
        let target = nanos(window);
        let mut covered = 0u64;
        self.frames.iter().rev().copied().take_while(move |frame| {
            let more = covered < target;
            covered = covered.saturating_add(frame.interval);
            more
        })
    }

    /// TPS over `window`; `default_tps` (the tick rate) before any tick.
    #[allow(clippy::cast_precision_loss)] // counts and nanoseconds far below 2^52
    pub fn tps(&self, window: Duration, default_tps: f64) -> f64 {
        let (count, total) = self
            .recent(window)
            .fold((0u64, 0u64), |(c, t), f| (c + 1, t.saturating_add(f.interval)));
        if count == 0 || total == 0 {
            return default_tps;
        }
        count as f64 * 1.0e9 / total as f64
    }

    /// MSPT over `window`.
    #[allow(clippy::cast_precision_loss)] // see `tps`
    pub fn mspt(&self, window: Duration) -> Option<Mspt> {
        let mut count = 0u64;
        let (mut sum, mut least, mut greatest) = (0u64, u64::MAX, 0u64);
        for frame in self.recent(window) {
            count += 1;
            sum = sum.saturating_add(frame.busy);
            least = least.min(frame.busy);
            greatest = greatest.max(frame.busy);
        }
        (count > 0).then(|| Mspt {
            average: sum as f64 / count as f64 / 1.0e6,
            least: least as f64 / 1.0e6,
            greatest: greatest as f64 / 1.0e6,
        })
    }

    /// The report of `/plank tps`.
    pub fn report(&self, default_tps: f64) -> TickReport {
        let minute = Duration::from_mins(1);
        TickReport {
            tps: [
                self.tps(minute, default_tps),
                self.tps(minute * 5, default_tps),
                self.tps(minute * 15, default_tps),
            ],
            mspt: [
                self.mspt(Duration::from_secs(5)),
                self.mspt(Duration::from_secs(10)),
                self.mspt(minute),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn empty_history_reports_the_tick_rate() {
        let history = TickHistory::default();
        assert!((history.tps(Duration::from_mins(1), 20.0) - 20.0).abs() < 1e-9);
        assert_eq!(history.mspt(Duration::from_secs(5)), None);
    }

    #[test]
    fn tps_is_ticks_over_elapsed_time() {
        let mut history = TickHistory::default();
        for _ in 0..200 {
            history.record(50 * MS, 10 * MS);
        }
        assert!((history.tps(Duration::from_secs(5), 20.0) - 20.0).abs() < 1e-6);
        for _ in 0..100 {
            history.record(100 * MS, 90 * MS);
        }
        // The last 5 seconds are all slow ticks: 10 TPS.
        assert!((history.tps(Duration::from_secs(5), 20.0) - 10.0).abs() < 0.3);
        let mspt = history.mspt(Duration::from_secs(5)).unwrap();
        assert!((mspt.average - 90.0).abs() < 1e-6);
        assert!((mspt.least - 90.0).abs() < 1e-6);
    }

    #[test]
    fn old_frames_are_dropped() {
        let mut history = TickHistory::default();
        for _ in 0..(20 * 60 * 20) {
            history.record(50 * MS, MS);
        }
        assert!(history.span <= nanos(MAX_SPAN));
    }
}
