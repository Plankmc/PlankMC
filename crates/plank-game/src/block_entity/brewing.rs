//! Brewing stands (M9b design D23, D28; structs and codecs package BE, the tick package BR):
//! the live state (`BrewTime`, `Fuel`, `total_brew_time`, `total_fuel`, `speed_multiplier`)
//! and the ticker of GR §1.12.
//!
//! W0 stubs.

use plank_nbt::Compound;
use plank_types::BlockPos;

use crate::world::BlockWorld;

/// A brewing stand's own live keys (the store's variant, its keys and codec: package BE or the owner, D23). W0 stub:
/// no fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BrewingLive {}

impl BrewingLive {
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

/// The ticker of brewing stands. W0 stub: nothing.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}
