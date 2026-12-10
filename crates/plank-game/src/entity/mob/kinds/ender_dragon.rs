//! `EnderDragon` (M11c2 MP seam): the record of the dragon's own fields.
//!
//! The dragon's behaviour (movement, phases, crystals, death) is DE's. The MP seam adds the
//! species so the multipart hitboxes have a parent kind; the record keeps no saved keys yet
//! (its child hitboxes live in `MobState::parts` and are never saved).

use plank_nbt::Compound;

/// `EnderDragon`'s fields (DE fills them: the phase, the death timer, the sitting damage
/// received).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EnderDragonData;

impl EnderDragonData {
    /// Reads the dragon's keys of `nbt` (none yet).
    pub fn load(&mut self, _nbt: &Compound) {}

    /// Writes the dragon's keys into `out` (none yet).
    pub fn save(&self, _out: &mut Compound) {}
}

/// The NBT keys the dragon's codec owns (none yet: DE adds `DragonPhase`,
/// `DragonDeathTime` and `sitting_damage_received`).
pub const KEYS: &[&str] = &[];
