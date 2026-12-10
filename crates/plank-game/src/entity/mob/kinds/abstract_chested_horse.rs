//! The `AbstractChestedHorse` base (M11d SK-M seam, tranche A): the chest data of a donkey,
//! mule or llama.
//!
//! HC owns this file (`AbstractChestedHorse` is its kind); LL embeds [`ChestData`]. At the
//! seam it is empty: the chest flag, the inventory and their codec land with HC/LL.
use plank_nbt::Compound;

/// `AbstractChestedHorse`'s fields: the chest flag and its inventory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChestData {}

impl ChestData {
    /// `AbstractChestedHorse.readAdditionalSaveData`'s part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `AbstractChestedHorse.addAdditionalSaveData`'s part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}
