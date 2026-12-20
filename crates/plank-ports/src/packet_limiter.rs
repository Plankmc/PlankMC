//! A sliding-window packet rate limiter with Paper's counting (`IntervalledCounter` in
//! Paper's `Connection`): every packet's arrival time is kept, times older than the
//! interval fall out of the window, and a packet is refused once the count inside the
//! window reaches `max_rate * interval` (Paper compares `count / interval_seconds`
//! against the configured rate). Shared by the network readers (all packets, in play and
//! in configuration) and the game's `place_recipe` override, so both count the same way.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// `packet-limiter.all-packets.interval` (7 seconds).
pub const ALL_PACKETS_INTERVAL: Duration = Duration::from_secs(7);
/// `packet-limiter.all-packets.max-packet-rate`, in packets per second.
pub const ALL_PACKETS_MAX_RATE: f64 = 500.0;

/// One connection's sliding-window packet counter.
#[derive(Debug, Clone)]
pub struct PacketLimiter {
    interval: Duration,
    max_rate: f64,
    /// Arrival times still inside the window, oldest first.
    times: VecDeque<Instant>,
}

impl PacketLimiter {
    /// A limiter over a sliding `interval` window refusing packets at or over
    /// `max_rate` packets per second inside it.
    pub fn new(interval: Duration, max_rate: f64) -> Self {
        debug_assert!(
            !interval.is_zero() && max_rate > 0.0,
            "a packet limiter needs a positive interval and rate"
        );
        Self {
            interval,
            max_rate,
            times: VecDeque::new(),
        }
    }

    /// Paper's default all-packets limiter (500 per second over a sliding 7 seconds).
    pub fn all_packets() -> Self {
        Self::new(ALL_PACKETS_INTERVAL, ALL_PACKETS_MAX_RATE)
    }

    /// Counts a packet that arrived at `now` (refused packets count too, as in Paper)
    /// and returns whether it may proceed: `false` once the count inside the sliding
    /// window reaches `max_rate * interval`.
    pub fn allow(&mut self, now: Instant) -> bool {
        while self
            .times
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > self.interval)
        {
            self.times.pop_front();
        }
        self.times.push_back(now);
        self.rate() < self.max_rate
    }

    /// The current rate inside the window (packets per second), as of the last counted
    /// packet.
    pub fn rate(&self) -> f64 {
        let count = u32::try_from(self.times.len()).unwrap_or(u32::MAX);
        f64::from(count) / self.interval.as_secs_f64()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kicks_at_the_3500th_packet_in_a_sliding_seven_seconds() {
        // Paper's defaults: 500.0/s over 7 s, so the count reaches the rate at 3500
        // packets inside any sliding 7 s window; that packet is refused.
        let mut limiter = PacketLimiter::all_packets();
        let start = Instant::now();
        for i in 0..3499 {
            assert!(limiter.allow(start), "packet {i} under the rate");
        }
        assert!((limiter.rate() - 3499.0 / 7.0).abs() < 1e-9);
        assert!(!limiter.allow(start), "the 3500th packet in the window");
        // Exactly one interval later the oldest times are still in the window (Paper
        // prunes times older than the interval, not at it)...
        assert!(!limiter.allow(start + Duration::from_secs(7)));
        // ...and just past it they fall out and packets pass again.
        assert!(limiter.allow(start + Duration::from_secs(7) + Duration::from_millis(1)));
    }

    #[test]
    fn old_packets_fall_out_of_the_window() {
        // Paper's place_recipe override shape: 5.0/s over 4 s drops from the 20th
        // packet inside the sliding window.
        let mut limiter = PacketLimiter::new(Duration::from_secs(4), 5.0);
        let start = Instant::now();
        for i in 0..19 {
            assert!(limiter.allow(start), "packet {i} under the rate");
        }
        assert!(!limiter.allow(start), "the 20th packet in the window");
        assert!(!limiter.allow(start + Duration::from_millis(1)));
        // Once the window has slid past the burst only the newest packet remains.
        assert!(limiter.allow(start + Duration::from_secs(4) + Duration::from_millis(2)));
    }

    #[test]
    fn a_steady_under_rate_stream_never_trips() {
        // 400 packets spread over 7 seconds (about 57/s) all pass, and keep passing as
        // the window slides.
        let mut limiter = PacketLimiter::all_packets();
        let start = Instant::now();
        for second in 0..14 {
            for _ in 0..200 {
                let now = start + Duration::from_millis(second * 500);
                assert!(limiter.allow(now), "second {second}");
            }
        }
    }
}
