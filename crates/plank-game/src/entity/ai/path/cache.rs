//! `PathTypeCache` (M11a design §3.5 PF): 4096 direct-mapped slots of the raw path type,
//! invalidated by block updates.
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: PF fills the bodies and drops this allow"
)]

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `PathTypeCache`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathTypeCache {}

/// `PathTypeCache.invalidate(pos)` of the level's cache (called by
/// `navigation::on_block_updated`).
pub fn invalidate(world: &mut dyn BlockWorld, pos: BlockPos) {}
