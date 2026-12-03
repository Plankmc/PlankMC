//! `minecraft:tropical_fish` (FI): a schooling fish with a packed variant.
//!
//! **Variant** (`Variant`, synched as `DATA_ID_TYPE_VARIANT`): the pattern's packed id
//! (`base shape | index << 8`) in the low 16 bits, the base colour's dye id in bits 16 to 23
//! and the pattern colour's above; the default 0 is a white kob.
//!
//! **`finalizeSpawn`** runs the schooling fish's first (the mob's draws, the school), then
//! draws from the level random `L`: a group that already chose a common variant gives it to
//! the fish; otherwise `nextFloat() < 0.9` picks one of the 22 common variants (`nextInt(22)`)
//! and makes it the group's, else the fish is rare: no school (its group ends with it) and
//! `nextInt(12)` pattern, `nextInt(16)` base colour and `nextInt(16)` pattern colour.
//!
//! A bucket keeps the variant as `tropical_fish/pattern`, `base_color` and `pattern_color`.

use plank_items::ItemStack;
use plank_items::components::{ComponentType, ComponentValue};

use super::super::Mob;
use super::super::sounds::{MobSoundSet, sound_id};
use crate::entity::ai::MobAi;
use crate::loot::random::RandomSource;

/// `Pattern.values()`' packed ids, in declaration order (kob, sunstreak, snooper, dasher,
/// brinely, spotty; flopper, stripey, glitter, blockfish, betty, clayfish).
pub const PATTERNS: [i32; 12] = [0, 256, 512, 768, 1024, 1280, 1, 257, 513, 769, 1025, 1281];

/// Dye colour ids used by the common variants.
mod dye {
    pub const WHITE: i32 = 0;
    pub const ORANGE: i32 = 1;
    pub const LIGHT_BLUE: i32 = 3;
    pub const YELLOW: i32 = 4;
    pub const LIME: i32 = 5;
    pub const PINK: i32 = 6;
    pub const GRAY: i32 = 7;
    pub const CYAN: i32 = 9;
    pub const PURPLE: i32 = 10;
    pub const BLUE: i32 = 11;
    pub const RED: i32 = 14;
}

/// `packVariant(pattern, base, pattern colour)`.
pub const fn pack(pattern: i32, base: i32, pattern_color: i32) -> i32 {
    (pattern & 0xFFFF) | ((base & 0xFF) << 16) | ((pattern_color & 0xFF) << 24)
}

/// `COMMON_VARIANTS`, packed, in list order.
pub const COMMON_VARIANTS: [i32; 22] = {
    use dye::{BLUE, CYAN, GRAY, LIGHT_BLUE, LIME, ORANGE, PINK, PURPLE, RED, WHITE, YELLOW};
    let [
        kob,
        sunstreak,
        snooper,
        dasher,
        brinely,
        spotty,
        flopper,
        stripey,
        glitter,
        blockfish,
        betty,
        clayfish,
    ] = PATTERNS;
    [
        pack(stripey, ORANGE, GRAY),
        pack(flopper, GRAY, GRAY),
        pack(flopper, GRAY, BLUE),
        pack(clayfish, WHITE, GRAY),
        pack(sunstreak, BLUE, GRAY),
        pack(kob, ORANGE, WHITE),
        pack(spotty, PINK, LIGHT_BLUE),
        pack(blockfish, PURPLE, YELLOW),
        pack(clayfish, WHITE, RED),
        pack(spotty, WHITE, YELLOW),
        pack(glitter, WHITE, GRAY),
        pack(clayfish, WHITE, ORANGE),
        pack(dasher, CYAN, PINK),
        pack(brinely, LIME, LIGHT_BLUE),
        pack(betty, RED, WHITE),
        pack(snooper, GRAY, RED),
        pack(blockfish, RED, WHITE),
        pack(flopper, WHITE, YELLOW),
        pack(kob, RED, WHITE),
        pack(sunstreak, GRAY, WHITE),
        pack(dasher, CYAN, YELLOW),
        pack(flopper, YELLOW, YELLOW),
    ]
};

/// `registerGoals` of the tropical fish: the schooling fish's.
pub fn register_goals(ai: &mut MobAi) {
    super::fish::register_goals(ai, true);
}

/// The variant draw of `finalizeSpawn` from `l` for a group without a chosen variant:
/// `(variant, common)`; a common variant becomes the group's.
pub fn draw_variant(l: &mut dyn RandomSource) -> (i32, bool) {
    if l.next_float() < 0.9 {
        let index = usize::try_from(l.next_int_bounded(22)).unwrap_or(0);
        return (COMMON_VARIANTS[index], true);
    }
    let pattern = PATTERNS[usize::try_from(l.next_int_bounded(12)).unwrap_or(0)];
    let base = l.next_int_bounded(16);
    let pattern_color = l.next_int_bounded(16);
    (pack(pattern, base, pattern_color), false)
}

/// The pattern's packed id of `variant` (`Pattern.byId`, kob for an unknown id).
fn pattern_of(variant: i32) -> i32 {
    let id = variant & 0xFFFF;
    if PATTERNS.contains(&id) { id } else { 0 }
}

/// `saveToBucketTag`'s components: the pattern, the base colour and the pattern colour.
pub fn write_components(variant: i32, stack: &mut ItemStack) {
    let pattern = PATTERNS
        .iter()
        .position(|id| *id == pattern_of(variant))
        .unwrap_or(0);
    stack.set(
        ComponentType::TROPICAL_FISH_PATTERN,
        ComponentValue::Enum(u8::try_from(pattern).unwrap_or(0)),
    );
    // `DyeColor.byId`: an id out of 0..16 is white.
    let colour = |shift: i32| {
        let id = (variant >> shift) & 0xFF;
        u8::try_from(if id < 16 { id } else { 0 }).unwrap_or(0)
    };
    stack.set(
        ComponentType::TROPICAL_FISH_BASE_COLOR,
        ComponentValue::Enum(colour(16)),
    );
    stack.set(
        ComponentType::TROPICAL_FISH_PATTERN_COLOR,
        ComponentValue::Enum(colour(24)),
    );
}

/// `applyImplicitComponents` of a bucket's pattern and colours onto `variant`.
pub fn read_components(variant: &mut i32, stack: &ItemStack) {
    let mut pattern = pattern_of(*variant);
    let mut base = (*variant >> 16) & 0xFF;
    let mut pattern_color = (*variant >> 24) & 0xFF;
    if let Some(ComponentValue::Enum(index)) = stack.get(ComponentType::TROPICAL_FISH_PATTERN) {
        pattern = PATTERNS.get(usize::from(*index)).copied().unwrap_or(0);
    }
    if let Some(ComponentValue::Enum(colour)) = stack.get(ComponentType::TROPICAL_FISH_BASE_COLOR) {
        base = i32::from(*colour);
    }
    if let Some(ComponentValue::Enum(colour)) =
        stack.get(ComponentType::TROPICAL_FISH_PATTERN_COLOR)
    {
        pattern_color = i32::from(*colour);
    }
    *variant = pack(pattern, base, pattern_color);
}

/// The tropical fish's sounds (no step sound).
pub fn sounds(_mob: &Mob, _type_id: i32) -> MobSoundSet {
    MobSoundSet {
        ambient: sound_id("minecraft:entity.tropical_fish.ambient"),
        hurt: sound_id("minecraft:entity.tropical_fish.hurt"),
        death: sound_id("minecraft:entity.tropical_fish.death"),
        step: None,
    }
}
