//! What the ray pass of one explosion remembers: the answer for each block state it met, and
//! the positions it has listed.

use plank_types::{BlockPos, Vec3};
use rustc_hash::FxHashSet;

use super::{ExplosionParams, floor, is_destroyable};
use crate::world::BlockWorld;

/// What a block state means to one explosion, wherever it is.
#[derive(Debug, Clone, Copy)]
pub(super) struct Judgement {
    /// [`ExplosionDamage::resistance`](super::ExplosionDamage::resistance).
    pub(super) resistance: Option<f32>,
    /// A position holding it is listed the first time it is reached under power: the
    /// calculator lets it explode, Paper calls it destroyable under the world's settings
    /// ([`is_destroyable_in`](super::is_destroyable_in)) and it is not air (air is listed by a
    /// fire explosion).
    pub(super) listable: bool,
}

/// Entries of [`States`]: the states an explosion meets are few.
const SLOTS: usize = 32;

/// [`Judgement`] by state, for one explosion: states do not change during the ray pass.
pub(super) struct States<'a> {
    params: &'a ExplosionParams,
    /// `allow-permanent-block-break-exploits`: every block is destroyable.
    destroys_every_block: bool,
    slots: [Option<(u16, Judgement)>; SLOTS],
}

impl<'a> States<'a> {
    pub(super) fn new(world: &dyn BlockWorld, params: &'a ExplosionParams) -> Self {
        let unsupported = world.context_ref().environment.unsupported;
        Self {
            params,
            destroys_every_block: unsupported.allow_permanent_block_break_exploits,
            slots: [None; SLOTS],
        }
    }

    #[inline]
    pub(super) fn of(&mut self, state: u16) -> Judgement {
        let slot = &mut self.slots[usize::from(state) % SLOTS];
        match *slot {
            Some((of, judgement)) if of == state => judgement,
            _ => {
                let params = self.params;
                let judgement = Judgement {
                    resistance: params.damage.resistance(state),
                    listable: params.damage.should_block_explode(state)
                        && (self.destroys_every_block || is_destroyable(state))
                        && (params.fire || !plank_data::blocks::is_air(state)),
                };
                *slot = Some((state, judgement));
                judgement
            }
        }
    }
}

/// The largest reach of the bitmap, in blocks from the centre's: radius 17.
const MAX_REACH: u8 = 31;

/// The positions already listed: a bitmap of the cube the rays can reach, a set for a
/// position outside it (an explosion too large for the bitmap).
pub(super) struct Judged {
    /// The lowest corner of the cube.
    min: [i32; 3],
    /// Its edge.
    side: u32,
    bits: Vec<u64>,
    rest: FxHashSet<BlockPos>,
}

impl Judged {
    pub(super) fn around(center: Vec3, radius: f32) -> Self {
        // The strongest ray takes `radius × 1.3 / 0.225` steps of 0.3 at the most.
        let reach = f64::from(radius) * 1.74 + 2.0;
        let reach = (0..MAX_REACH)
            .find(|&blocks| f64::from(blocks) >= reach)
            .unwrap_or(MAX_REACH);
        let reach = i32::from(reach);
        let side = 2 * reach.unsigned_abs() + 1;
        let cells = side * side * side;
        Self {
            min: [center.x, center.y, center.z].map(|c| floor(c).saturating_sub(reach)),
            side,
            bits: vec![0; cells.div_ceil(64) as usize],
            rest: FxHashSet::default(),
        }
    }

    /// Adds `pos`; `false` when it was there.
    #[inline]
    pub(super) fn insert(&mut self, pos: BlockPos) -> bool {
        // A position below the corner wraps to an offset above the edge.
        #[allow(clippy::cast_sign_loss, reason = "compared as unsigned on purpose")]
        let [x, y, z] = [
            pos.x.wrapping_sub(self.min[0]) as u32,
            pos.y.wrapping_sub(self.min[1]) as u32,
            pos.z.wrapping_sub(self.min[2]) as u32,
        ];
        if x >= self.side || y >= self.side || z >= self.side {
            return self.rest.insert(pos);
        }
        let cell = (y * self.side + z) * self.side + x;
        let word = &mut self.bits[cell as usize / 64];
        let bit = 1_u64 << (cell % 64);
        let new = *word & bit == 0;
        *word |= bit;
        new
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bitmap and its overflow answer as one set would, inside and outside the cube.
    #[test]
    fn answers_as_a_set_does() {
        for radius in [0.1_f32, 4.0, 17.0, 40.0, f32::INFINITY, f32::NAN] {
            let center = Vec3::new(-7.3, 64.9, 1_000.0);
            let mut judged = Judged::around(center, radius);
            let mut set = FxHashSet::default();
            for step in 0..200_000_i32 {
                let at = |salt: i32| (step.wrapping_mul(salt) >> 3) % 90 - 45;
                let pos = BlockPos::new(at(7919) - 8, at(104_729) + 64, at(1_299_709) + 1_000);
                assert_eq!(judged.insert(pos), set.insert(pos), "{radius} {pos:?}");
            }
        }
    }
}
