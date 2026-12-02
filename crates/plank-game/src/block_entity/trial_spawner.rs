//! Trial-spawner state seam (M11b design §4).

use plank_nbt::Compound;
use plank_types::BlockPos;

use crate::world::BlockWorld;

/// The saved state of a trial spawner.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrialSpawner {
    /// Keys not interpreted by the neutral seam.
    pub stored: Compound,
}

impl TrialSpawner {
    /// Decodes the saved state without discarding unknown keys.
    pub fn decode(nbt: &Compound) -> Self {
        Self {
            stored: nbt.clone(),
        }
    }

    /// Writes the state back.
    pub fn encode(&self, out: &mut Compound) {
        *out = self.stored.clone();
    }
}

/// Ticks a trial spawner. Package BT supplies the state machine.
pub fn ticker(_world: &mut dyn BlockWorld, _pos: BlockPos) {}
