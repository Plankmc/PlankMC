//! Paper's per-player limits on block interaction packets.
//!
//! * [`check_sequence`]: `ackBlockChangesUpTo` with Paper's kick for a negative sequence
//!   ("Expected packet sequence nr >= 0"); every digging, `use_item_on` and `use_item` packet
//!   goes through it.
//! * [`PlaceLimiter`]: Spigot's `checkLimit` for `use_item_on` and `use_item`
//!   (`spam-limiter.incoming-packet-threshold`, 300 ms): within one window, packets after the
//!   ninth are dropped **before** the acknowledgement. Used by the placement handlers (W4-L).

use plank_ports::ConnectionId;

use super::super::block_world::BlockChanges;

/// `spam-limiter.incoming-packet-threshold` default, in milliseconds.
#[allow(dead_code, reason = "used by the placement handlers (M7 W4-L)")]
pub(crate) const INCOMING_PACKET_THRESHOLD_MS: u64 = 300;

/// Packets accepted in one window beyond the first (`limitedPackets++ >= 8` refuses).
const WINDOW_ALLOWANCE: u32 = 8;

/// Records `sequence` for the player's next acknowledgement; `false` when it is negative (the
/// caller kicks the player).
pub(crate) fn check_sequence(
    changes: &mut BlockChanges,
    connection: ConnectionId,
    sequence: i32,
) -> bool {
    changes.ack(connection, sequence)
}

/// Spigot's `checkLimit` state for one player.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(dead_code, reason = "used by the placement handlers (M7 W4-L)")]
pub(crate) struct PlaceLimiter {
    limited_packets: u32,
    last_limited_packet: Option<u64>,
}

#[allow(dead_code, reason = "used by the placement handlers (M7 W4-L)")]
impl PlaceLimiter {
    /// Whether a packet that arrived at `timestamp_ms` may be handled. A new window starts
    /// when the last one is `threshold_ms` old; inside a window the count grows with every
    /// packet and the tenth and later are refused.
    pub fn check(&mut self, timestamp_ms: u64, threshold_ms: u64) -> bool {
        match self.last_limited_packet {
            Some(last) if timestamp_ms.saturating_sub(last) < threshold_ms => {
                let count = self.limited_packets;
                self.limited_packets = count.saturating_add(1);
                count < WINDOW_ALLOWANCE
            }
            _ => {
                self.last_limited_packet = Some(timestamp_ms);
                self.limited_packets = 0;
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_sequences_are_refused() {
        let mut changes = BlockChanges::default();
        assert!(check_sequence(&mut changes, 1, 0));
        assert!(!check_sequence(&mut changes, 1, -1));
    }

    #[test]
    fn ninth_packet_in_a_window_passes_tenth_is_dropped() {
        let mut limiter = PlaceLimiter::default();
        let threshold = INCOMING_PACKET_THRESHOLD_MS;
        // The first packet opens the window; eight more pass.
        for i in 0..9 {
            assert!(limiter.check(1000 + i, threshold), "packet {i}");
        }
        assert!(!limiter.check(1010, threshold));
        assert!(!limiter.check(1299, threshold));
        // 300 ms after the window opened, a new one starts.
        assert!(limiter.check(1300, threshold));
        assert!(limiter.check(1301, threshold));
    }
}
