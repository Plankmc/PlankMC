//! Compressed frames shared by every connection.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use bytes::Bytes;

/// The zlib body of a packet is a pure function of its bytes and of the compression threshold,
/// and the threshold is a server setting, so every client receiving the same packet would
/// compress it again. This cache keeps the most recently framed packets: a connection copies
/// the frame instead of compressing it again. A hit is decided by a full byte comparison, so a
/// hash collision only misses (never returns another packet's frame).
#[derive(Debug, Default)]
pub struct FrameCache {
    entries: HashMap<u64, CachedFrame>,
    clock: u64,
    bytes: usize,
}

#[derive(Debug)]
struct CachedFrame {
    threshold: usize,
    packet: Bytes,
    frame: Bytes,
    used: u64,
}

/// Packet and frame bytes kept at once.
const FRAME_CACHE_BUDGET: usize = 32 << 20;

impl FrameCache {
    /// The framed bytes of `packet` at `threshold`, when an identical packet was framed
    /// before.
    pub fn get(&mut self, packet: &[u8], threshold: usize) -> Option<Bytes> {
        self.clock += 1;
        let entry = self.entries.get_mut(&hash(packet, threshold))?;
        if entry.threshold != threshold || entry.packet.as_ref() != packet {
            return None;
        }
        entry.used = self.clock;
        Some(entry.frame.clone())
    }

    /// Keeps `frame` (the whole frame, length prefix included) for `packet`.
    pub fn insert(&mut self, packet: Bytes, frame: Bytes, threshold: usize) {
        self.clock += 1;
        let added = packet.len() + frame.len();
        let key = hash(&packet, threshold);
        let entry = CachedFrame {
            threshold,
            packet,
            frame,
            used: self.clock,
        };
        if let Some(old) = self.entries.insert(key, entry) {
            self.bytes -= old.packet.len() + old.frame.len();
        }
        self.bytes += added;
        self.evict();
    }

    fn evict(&mut self) {
        while self.bytes > FRAME_CACHE_BUDGET {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            if let Some(entry) = self.entries.remove(&oldest) {
                self.bytes -= entry.packet.len() + entry.frame.len();
            }
        }
    }
}

/// Locks the shared cache, ignoring a poisoned lock (the cache is plain data).
pub fn lock(frames: &Mutex<FrameCache>) -> MutexGuard<'_, FrameCache> {
    match frames.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// A word-at-a-time FNV-1a over the packet, salted with the threshold and the length.
fn hash(packet: &[u8], threshold: usize) -> u64 {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = 0xcbf2_9ce4_8422_2325_u64
        ^ u64::try_from(threshold)
            .unwrap_or(u64::MAX)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut words = packet.chunks_exact(8);
    for word in &mut words {
        let word = u64::from_le_bytes(word.try_into().unwrap_or_default());
        hash = (hash ^ word).wrapping_mul(PRIME);
    }
    for &byte in words.remainder() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(PRIME);
    }
    hash ^ u64::try_from(packet.len())
        .unwrap_or(u64::MAX)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_protocol::frame::FrameEncoder;

    #[test]
    fn a_kept_frame_is_the_encoder_output() {
        let mut encoder = FrameEncoder::new();
        encoder.set_compression(Some(256));
        for len in [0usize, 1, 255, 256, 1000, 65_536] {
            let packet: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let mut wire = Vec::new();
            encoder.encode(&packet, &mut wire).unwrap();
            let mut cache = FrameCache::default();
            cache.insert(Bytes::from(packet.clone()), Bytes::from(wire.clone()), 256);
            assert_eq!(
                cache.get(&packet, 256),
                Some(Bytes::from(wire)),
                "cached frame differs from the encoder's at {len} bytes"
            );
        }
    }

    #[test]
    fn another_packet_or_threshold_does_not_hit() {
        let mut cache = FrameCache::default();
        let packet = Bytes::from_static(b"a packet that was framed once");
        let frame = Bytes::from_static(b"its frame");
        cache.insert(packet.clone(), frame.clone(), 256);
        assert_eq!(cache.get(&packet, 256), Some(frame));
        let different = Bytes::from_static(b"a packet that was framed twice");
        assert_eq!(cache.get(&different, 256), None);
        assert_eq!(cache.get(&packet, 128), None, "another threshold hit");
    }

    #[test]
    fn a_hash_collision_only_misses() {
        let mut cache = FrameCache::default();
        let first = Bytes::from_static(b"the first packet");
        let second = Bytes::from_static(b"the second packet");
        let frame = Bytes::from_static(b"first frame");
        // Force the collision the hash could produce: `second` is looked up under `first`'s
        // entry.
        let key = hash(&second, 256);
        cache.entries.insert(
            key,
            CachedFrame {
                threshold: 256,
                packet: first.clone(),
                frame: frame.clone(),
                used: 0,
            },
        );
        assert_eq!(
            cache.get(&second, 256),
            None,
            "a collision returned another packet's frame"
        );
        // The colliding entry is untouched: it still holds the first packet's frame.
        assert_eq!(cache.entries[&key].frame, frame);
    }

    #[test]
    fn the_cache_stays_within_its_budget() {
        let mut cache = FrameCache::default();
        for i in 0..64u8 {
            cache.insert(
                Bytes::from(vec![i; 1 << 20]),
                Bytes::from(vec![i; 1 << 20]),
                256,
            );
        }
        assert!(cache.bytes <= FRAME_CACHE_BUDGET);
        assert!(cache.entries.len() <= FRAME_CACHE_BUDGET >> 20);
    }
}
