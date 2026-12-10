//! The bell on the application side (M11e SK-W): the ringing bells of a level. BL fills it.

use std::collections::BTreeMap;

use plank_game::village::bell::BellResonance;
use plank_types::BlockPos;

/// The per-level bells' ringing state, keyed by position. Neutral until BL ticks them.
#[derive(Debug, Default)]
pub(crate) struct Bells {
    ringing: BTreeMap<BlockPos, BellResonance>,
}

impl Bells {
    /// The ringing bells.
    pub(crate) fn ringing(&self) -> &BTreeMap<BlockPos, BellResonance> {
        &self.ringing
    }
}
