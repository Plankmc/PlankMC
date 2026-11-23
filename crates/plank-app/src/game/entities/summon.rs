//! `/summon`'s spawn (M10 design D43): the kind codec or a static record from the type and
//! the optional NBT, refused for non-summonable types, added to the store and paired at once.
//!
//! W0 stub: nothing is summoned. EA (W1) fills it.

#![allow(
    clippy::unused_self,
    reason = "M10 W0 stubs: the bodies EA fills use the state"
)]

use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::ServerState;

/// Why a summon failed (`commands.summon.failed`, `.uuid`, `.invalidPosition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "M10 W0 seam: EA (W1) produces the other refusals")]
pub(crate) enum SummonError {
    /// The type cannot be summoned (or is not simulated yet).
    Failed,
    /// The UUID is taken.
    DuplicateUuid,
    /// The position is outside the world.
    InvalidPosition,
}

impl ServerState {
    /// Summons an entity of type `type_name` at `pos` with `nbt`; its entity id.
    #[allow(dead_code, reason = "M10 W0 seam: /summon (EA, W1) calls it")]
    pub(crate) fn summon_entity(
        &mut self,
        type_name: &str,
        pos: Vec3,
        nbt: Option<&Compound>,
    ) -> Result<i32, SummonError> {
        let _ = (type_name, pos, nbt);
        Err(SummonError::Failed)
    }
}
