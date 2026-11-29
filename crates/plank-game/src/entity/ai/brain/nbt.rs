//! The brain codec (M11a design §3.4 BR): `Brain:{memories:{...}}` in memory order.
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
    reason = "SK stub: BR fills the bodies and drops this allow"
)]

use plank_nbt::Compound;

use super::Brain;

/// The `Brain` compound of `brain` (`None`, a goal mob: `{memories:{}}`).
pub fn encode(brain: Option<&Brain>) -> Compound {
    Compound::new()
}

/// Reads the `Brain` compound `nbt` into `brain`; whether it was read.
pub fn decode(nbt: &Compound, brain: &mut Brain) -> bool {
    false
}
