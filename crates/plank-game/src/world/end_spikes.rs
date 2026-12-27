//! The ten obsidian spikes of the end's central island: their layout is a pure function of the
//! world seed, shared by world generation (which builds them) and the dragon fight (which finds
//! and regenerates their crystals).

use plank_types::BlockPos;

use crate::util::java_random::JavaRandom;

/// One obsidian spike of the end's central island.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndSpike {
    /// Block X of the spike's axis.
    pub center_x: i32,
    /// Block Z of the spike's axis.
    pub center_z: i32,
    /// Radius of the obsidian disc.
    pub radius: i32,
    /// One above the top obsidian block: the crystal's bedrock sits at this Y.
    pub height: i32,
    /// Whether an iron-bar cage surrounds the crystal.
    pub guarded: bool,
}

impl EndSpike {
    /// Whether the spike's axis is in the chunk holding `pos`.
    pub const fn is_center_within_chunk(&self, pos: BlockPos) -> bool {
        pos.x >> 4 == self.center_x >> 4 && pos.z >> 4 == self.center_z >> 4
    }
}

/// The Y of the origin the spike feature is placed at (only its chunk matters).
pub const END_SPIKE_Y: i32 = 45;
/// The number of spikes.
const SPIKE_COUNT: i32 = 10;
/// The spikes' distance from the origin.
const SPIKE_DISTANCE: f64 = 42.0;

/// The 16-bit key the world seed picks for the spike layout.
pub fn spike_key(seed: i64) -> i64 {
    JavaRandom::new(seed).next_long() & 0xffff
}

/// The ten spikes of a world with `seed`.
pub fn end_spikes(seed: i64) -> Vec<EndSpike> {
    spikes_for_key(spike_key(seed))
}

/// The spikes for a layout key: sizes 0..10 shuffled by a legacy random seeded with the key,
/// laid out on a circle of radius 42.
#[allow(clippy::cast_possible_truncation)] // the floor of a small double
pub fn spikes_for_key(key: i64) -> Vec<EndSpike> {
    let mut sizes: Vec<i32> = (0..SPIKE_COUNT).collect();
    let mut random = JavaRandom::new(key);
    for i in (2..=SPIKE_COUNT).rev() {
        let swap_to = random.next_int(i);
        sizes.swap(
            usize::try_from(i - 1).unwrap_or(0),
            usize::try_from(swap_to).unwrap_or(0),
        );
    }
    (0..SPIKE_COUNT)
        .map(|i| {
            let angle = 2.0 * (-std::f64::consts::PI + std::f64::consts::PI / 10.0 * f64::from(i));
            let size = sizes[usize::try_from(i).unwrap_or(0)];
            EndSpike {
                center_x: (SPIKE_DISTANCE * angle.cos()).floor() as i32,
                center_z: (SPIKE_DISTANCE * angle.sin()).floor() as i32,
                radius: 2 + size / 3,
                height: 76 + size * 3,
                guarded: size == 1 || size == 2,
            }
        })
        .collect()
}
