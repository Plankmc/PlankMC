//! Crops, stems, nether wart and cocoa (design D11; package CR, GR §1.3): growth by random
//! tick with Paper's growth rolls (`next_float() < modifier / (100 · N)`), the raw light read
//! without darkening (at least 9), beetroot's skipped third, torchflower age 2 becoming the
//! flower, the pitcher crop's lower half, a mature stem placing its fruit on a random side and
//! becoming the attached stem facing it, nether wart, and cocoa with the level random.
//!
//! W0 stub: the random tick does nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of crops (every `CropBlock` class, pitcher crops included), stems, nether
/// wart and cocoa. W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}
