//! Paper's default packet limiter (`packet-limiter.all-packets`): at most 500 packets per
//! 7 seconds per player connection, then a kick with
//! `<red><lang:disconnect.exceeded_packet_rate>`. The `place_recipe` override (a drop) is the
//! recipe throttler ([`super::recipes`]).

/// `packet-limiter.all-packets.max-packet-rate`, in packets.
pub const MAX_PACKET_RATE: u32 = 500;
/// `packet-limiter.all-packets.interval`, in milliseconds (7 seconds).
pub const INTERVAL_MS: u64 = 7000;

/// One connection's packet counter: a window opens at the first packet and lasts
/// [`INTERVAL_MS`]; the packets after [`MAX_PACKET_RATE`] in it are refused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PacketLimiter {
    window_start: Option<u64>,
    packets: u32,
}

impl PacketLimiter {
    /// Counts a packet that arrived at `now_ms`; `false` when the connection is over its rate
    /// (the caller kicks it).
    pub fn allow(&mut self, now_ms: u64) -> bool {
        match self.window_start {
            Some(start) if now_ms.saturating_sub(start) < INTERVAL_MS => {
                self.packets = self.packets.saturating_add(1);
                self.packets <= MAX_PACKET_RATE
            }
            _ => {
                self.window_start = Some(now_ms);
                self.packets = 1;
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_hundred_packets_per_seven_seconds() {
        let mut limiter = PacketLimiter::default();
        // The first packet opens the window; 499 more pass.
        for i in 0..MAX_PACKET_RATE {
            assert!(limiter.allow(1000 + u64::from(i)), "packet {i}");
        }
        assert!(!limiter.allow(1500));
        // A new window starts 7 seconds after the first packet.
        assert!(limiter.allow(8000));
        assert!(limiter.allow(8001));
    }
}
