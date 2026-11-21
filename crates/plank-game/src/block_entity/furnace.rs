//! Furnaces, smokers and blast furnaces (M9b design D23, D26; structs and codecs package BE,
//! the tick package FU): the live state (`cooking_time_spent`, `cooking_total_time`,
//! `lit_time_remaining`, `lit_total_time`, `RecipesUsed`, Paper's `Paper.CookSpeedMultiplier`)
//! and the ticker of GR §1.12.
//!
//! W0 stubs.

use plank_nbt::Compound;
use plank_types::BlockPos;

use crate::world::BlockWorld;

/// A furnace's own live keys (the store's variant, its keys and codec: package BE or the owner, D23). W0 stub:
/// no fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FurnaceLive {}

impl FurnaceLive {
    /// Decodes the keys this kind owns from a block entity's NBT. W0 stub: the default.
    pub fn decode(nbt: &Compound) -> Self {
        let _ = nbt;
        Self::default()
    }

    /// Writes the keys this kind owns into `nbt`. W0 stub: nothing.
    pub fn encode(&self, nbt: &mut Compound) {
        let _ = nbt;
    }
}

/// The ticker of furnaces, smokers and blast furnaces. W0 stub: nothing.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}
