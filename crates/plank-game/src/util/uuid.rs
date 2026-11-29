//! Entity UUIDs (M11a design D1): `Mth.createInsecureUUID`, drawn from the level's entity
//! random before any other constructor draw.

use super::java_random::JavaRandom;

/// `Mth.createInsecureUUID(random)`: a version 4 UUID from two `nextLong` of `random`, with
/// the version and variant bits forced.
pub fn insecure_uuid(random: &mut JavaRandom) -> u128 {
    let most = random.next_long().cast_unsigned() & !0xF000 | 0x4000;
    let least = random.next_long().cast_unsigned() & !(0xC000 << 48) | (0x8000 << 48);
    (u128::from(most) << 64) | u128::from(least)
}
