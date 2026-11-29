//! The mob disk codec (M11a design §5 MB): vanilla's key order with Paper's keys kept, the
//! `AgeableMob`, `Animal` and species keys, and `Brain` through the brain codec.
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
    reason = "SK stub: MB fills the bodies and drops this allow"
)]

use plank_nbt::Compound;

use super::Mob;
use crate::entity::{Entity, EntityBase};

/// Decodes the stored mob `stored` of type `name` (`type_id`) into a record, `None` when it
/// is not a simulated mob (it then stays a static entity, as before M11a).
pub fn decode(stored: &Compound, name: &str, type_id: i32) -> Option<Box<Entity>> {
    None
}

/// Writes the mob's keys (`addAdditionalSaveData`) after the common keys of `base`.
pub fn encode(out: &mut Compound, base: &EntityBase, mob: &Mob) {}
