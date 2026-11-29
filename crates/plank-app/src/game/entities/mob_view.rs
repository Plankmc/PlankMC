//! The tracker view of a mob (M11a design §5 TK): the pairing with the real head yaw,
//! non-default data, attributes and equipment.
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
    reason = "SK stub: TK fills the bodies and drops this allow"
)]

use plank_game::entity::Entity;
use plank_game::entity::mob::Mob;

use super::super::tracking::EntityView;

/// The tracker view of the mob `entity`, `None` for the generic view.
pub(super) fn view(entity: &Entity, mob: &Mob, range: i32) -> Option<EntityView> {
    None
}
