//! Join-loop detection: a player who keeps reconnecting and dropping right away.
//!
//! A client that crashes, a broken resource pack or a proxy in a reconnect loop shows up as the
//! same player joining and leaving within a couple of seconds again and again. The server log
//! then holds only the normal join/quit lines, which are not actionable in a bug report. This
//! guard counts those fast leaves per player and, on the third in a row, reports them loudly
//! together with the last packets that were sent to the player (a small ring buffer kept by
//! [`Player`](super::player::Player)), so the report says what the client was last told.
//!
//! The counters are heuristic only: they never kick or throttle anyone.

use std::collections::HashMap;

use uuid::Uuid;

/// A disconnect this soon after the join counts as "right away".
pub(super) const FAST_LEAVE_MS: i64 = 2_000;
/// This many fast leaves in a row are a join loop.
pub(super) const LOOP_THRESHOLD: u8 = 3;
/// A player's streak is forgotten after this long without another fast leave.
const FORGET_MS: i64 = 10 * 60 * 1_000;
/// The player entries kept at most; the oldest are pruned first.
const MAX_ENTRIES: usize = 1_024;
/// How many packets the ring of one player keeps.
pub(super) const RECENT_PACKETS: usize = 8;

/// What the ring remembers about one packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SentPacket {
    /// The packet id (the first varint of the frame).
    pub(super) id: i32,
    /// The packet's name when the sender knew it statically.
    pub(super) name: Option<&'static str>,
}

/// The last packets sent to one player, oldest first once described.
#[derive(Debug)]
pub(super) struct PacketRing {
    entries: [Option<SentPacket>; RECENT_PACKETS],
    next: usize,
    len: usize,
}

impl Default for PacketRing {
    fn default() -> Self {
        Self {
            entries: [None; RECENT_PACKETS],
            next: 0,
            len: 0,
        }
    }
}

impl PacketRing {
    /// Records a packet whose type is known statically.
    pub(super) fn record_named(&mut self, id: i32, name: &'static str) {
        self.push(SentPacket {
            id,
            name: Some(name),
        });
    }

    /// Records an already encoded packet, reading its id from the frame.
    pub(super) fn record_bytes(&mut self, packet: &[u8]) {
        self.push(SentPacket {
            id: packet_id(packet),
            name: None,
        });
    }

    fn push(&mut self, packet: SentPacket) {
        self.entries[self.next] = Some(packet);
        self.next = (self.next + 1) % RECENT_PACKETS;
        self.len = (self.len + 1).min(RECENT_PACKETS);
    }

    /// The remembered packets, oldest first, as `Name (#id)` or `#id`.
    pub(super) fn describe(&self) -> String {
        if self.len == 0 {
            return "none".to_owned();
        }
        let start = (self.next + RECENT_PACKETS - self.len) % RECENT_PACKETS;
        (0..self.len)
            .filter_map(|i| self.entries[(start + i) % RECENT_PACKETS])
            .map(|packet| match packet.name {
                Some(name) => format!("{name} (#{})", packet.id),
                None => format!("#{}", packet.id),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The id of an encoded packet frame, or `-1` when it has none.
fn packet_id(packet: &[u8]) -> i32 {
    let mut value = 0u32;
    for (index, byte) in packet.iter().take(5).enumerate() {
        value |= u32::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return i32::try_from(value).unwrap_or(i32::MAX);
        }
    }
    -1
}

/// One player's fast-leave streak.
#[derive(Debug, Default)]
struct Streak {
    count: u8,
    last_ms: i64,
}

/// Counts fast leaves per player.
#[derive(Debug, Default)]
pub(super) struct JoinLoopGuard {
    streaks: HashMap<Uuid, Streak>,
}

impl JoinLoopGuard {
    /// Records that `uuid` left at `left_ms`, having joined at `joined_ms`. Returns the streak
    /// length (at least [`LOOP_THRESHOLD`]) when this leave completes a join loop.
    pub(super) fn left(&mut self, uuid: Uuid, joined_ms: i64, left_ms: i64) -> Option<u8> {
        if left_ms.saturating_sub(joined_ms) > FAST_LEAVE_MS {
            // A real session: the next fast leave starts a new streak.
            self.streaks.insert(
                uuid,
                Streak {
                    count: 0,
                    last_ms: left_ms,
                },
            );
            return None;
        }
        let streak = self.streaks.entry(uuid).or_default();
        if left_ms.saturating_sub(streak.last_ms) > FORGET_MS {
            streak.count = 0;
        }
        streak.last_ms = left_ms;
        streak.count = streak.count.saturating_add(1);
        if streak.count < LOOP_THRESHOLD {
            return None;
        }
        let count = streak.count;
        // Report once per loop: the next fast leave starts counting again.
        streak.count = 0;
        self.prune(left_ms);
        Some(count)
    }

    /// Drops entries that have been quiet for [`FORGET_MS`] once the map grows past its cap.
    fn prune(&mut self, now_ms: i64) {
        if self.streaks.len() <= MAX_ENTRIES {
            return;
        }
        self.streaks
            .retain(|_, streak| now_ms.saturating_sub(streak.last_ms) <= FORGET_MS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uuid(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    #[test]
    fn three_fast_leaves_in_a_row_are_a_loop() {
        let mut guard = JoinLoopGuard::default();
        assert_eq!(guard.left(uuid(1), 1_000, 2_000), None);
        assert_eq!(guard.left(uuid(1), 3_000, 3_500), None);
        assert_eq!(guard.left(uuid(1), 5_000, 5_400), Some(3));
        // Reported once; the next one starts a new streak.
        assert_eq!(guard.left(uuid(1), 6_000, 6_100), None);
        // Another player has their own streak.
        assert_eq!(guard.left(uuid(2), 1_000, 1_500), None);
    }

    #[test]
    fn a_real_session_resets_the_streak() {
        let mut guard = JoinLoopGuard::default();
        assert_eq!(guard.left(uuid(1), 1_000, 1_500), None);
        assert_eq!(guard.left(uuid(1), 2_000, 2_500), None);
        // Stayed for a minute: not a loop.
        assert_eq!(guard.left(uuid(1), 3_000, 63_000), None);
        assert_eq!(guard.left(uuid(1), 64_000, 64_500), None);
        assert_eq!(guard.left(uuid(1), 65_000, 65_500), None);
        assert_eq!(guard.left(uuid(1), 66_000, 66_500), Some(3));
    }

    #[test]
    fn a_long_gap_forgets_the_streak() {
        let mut guard = JoinLoopGuard::default();
        assert_eq!(guard.left(uuid(1), 0, 100), None);
        assert_eq!(guard.left(uuid(1), 200, 300), None);
        // More than the forget window later.
        assert_eq!(
            guard.left(uuid(1), FORGET_MS + 1_000, FORGET_MS + 1_100),
            None
        );
        assert_eq!(
            guard.left(uuid(1), FORGET_MS + 2_000, FORGET_MS + 2_100),
            None
        );
        assert_eq!(
            guard.left(uuid(1), FORGET_MS + 3_000, FORGET_MS + 3_100),
            Some(3)
        );
    }

    #[test]
    fn the_ring_keeps_the_last_packets_oldest_first() {
        let mut ring = PacketRing::default();
        assert_eq!(ring.describe(), "none");
        ring.record_named(1, "Login");
        ring.record_bytes(&[0x2a, 0x01]);
        for id in 0..10 {
            ring.record_named(id, "Frame");
        }
        let described = ring.describe();
        let parts: Vec<&str> = described.split(", ").collect();
        assert_eq!(parts.len(), RECENT_PACKETS);
        // The last eight "Frame" packets, ids 2..9.
        assert_eq!(parts[0], "Frame (#2)");
        assert_eq!(parts[7], "Frame (#9)");
    }

    #[test]
    fn packet_ids_are_read_from_the_varint() {
        assert_eq!(packet_id(&[0x00]), 0);
        assert_eq!(packet_id(&[0x2a]), 42);
        assert_eq!(packet_id(&[0xac, 0x02]), 300);
        assert_eq!(packet_id(&[]), -1);
        assert_eq!(packet_id(&[0x80, 0x80, 0x80, 0x80, 0x80]), -1);
    }
}
