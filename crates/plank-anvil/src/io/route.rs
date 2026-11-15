//! Which chunk worker owns a chunk (§3.4 routing).
//!
//! Every chunk of a region goes to the same worker, so each [`crate::region::RegionFile`] has
//! exactly one owner and needs no lock (G4), and a load of a chunk always queues behind the
//! saves of that chunk (read-your-writes, G1). The hash spreads neighbouring regions over the
//! workers, so a player walking in one direction keeps them all busy.

use plank_ports::ChunkKey;

use crate::region::region_of;

/// The index of the chunk worker that owns `key`, among `workers` workers (at least 1).
pub(crate) fn worker_for(key: ChunkKey, workers: usize) -> usize {
    let (rx, rz) = region_of(key.pos);
    let hash = rx.cast_unsigned().wrapping_mul(0x9E37_79B1)
        ^ rz.cast_unsigned().wrapping_mul(0x85EB_CA77)
        ^ u32::from(key.level.0);
    // A `u32` always fits in `usize` on the platforms Plank supports (32 and 64 bits).
    usize::try_from(hash).unwrap_or(usize::MAX) % workers.max(1)
}

#[cfg(test)]
mod tests {
    use plank_ports::LevelId;
    use plank_types::ChunkPos;

    use super::*;

    #[test]
    fn a_region_always_goes_to_one_worker() {
        for workers in 1..=4 {
            let first = worker_for(ChunkKey::overworld(ChunkPos::new(32, -32)), workers);
            for x in 32..64 {
                for z in -32..0 {
                    let key = ChunkKey::overworld(ChunkPos::new(x, z));
                    assert_eq!(worker_for(key, workers), first);
                }
            }
        }
    }

    #[test]
    fn regions_spread_over_workers() {
        let mut used = [false; 3];
        for rx in -4..4 {
            for rz in -4..4 {
                let key = ChunkKey::overworld(ChunkPos::new(rx * 32, rz * 32));
                let worker = worker_for(key, 3);
                assert!(worker < 3);
                used[worker] = true;
            }
        }
        assert_eq!(used, [true; 3]);
    }

    #[test]
    fn zero_workers_is_treated_as_one() {
        let key = ChunkKey::new(LevelId(7), ChunkPos::new(-100, 5));
        assert_eq!(worker_for(key, 0), 0);
    }
}
