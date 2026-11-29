//! Mob drops (M11a design §5 DR): entity loot tables through the random sequences (design
//! D6), equipment drops and the experience (design D7 order).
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
    reason = "SK stub: DR fills the bodies and drops this allow"
)]

use plank_items::ItemStack;

use crate::living::damage::DamageSource;
use crate::world::BlockWorld;

/// The drops of the dying stored mob `id` killed by `source`: the loot table's, then the
/// equipment's (their draws happen here; nothing is spawned).
pub fn capture_death_drops(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
) -> Vec<ItemStack> {
    Vec::new()
}

/// The experience the dying stored mob `id` drops (its draws in design D7's order).
pub fn experience(world: &mut dyn BlockWorld, id: i32) -> i32 {
    0
}
