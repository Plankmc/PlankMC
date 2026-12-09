//! The `AbstractHorse` base (M11d SK-M seam, tranche A): the data every horse-family kind
//! embeds and the chest data of the chested ones.
//!
//! HA implements the horse behaviour in [`super::horse`]; HC and LL embed [`HorseData`]
//! and [`ChestData`]. At the seam both are empty: their fields, load and save are filled in
//! when the owning package lands.
use plank_nbt::Compound;

/// `AbstractHorse`'s own fields (the tamed flags, temper, eating state, owner, jump bar and
/// inventory). The SK-M seam keeps it empty; HA owns it from now on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HorseData {}

impl HorseData {
    /// `readAdditionalSaveData`'s `AbstractHorse` part (none yet).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s `AbstractHorse` part (none yet).
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// The chest and its inventory of a donkey, mule or llama. The SK-M seam keeps it empty;
/// it moves onto the shared mob inventory when that lands.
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
