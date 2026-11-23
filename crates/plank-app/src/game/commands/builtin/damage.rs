//! `/damage <target> <amount> [<damageType> [at <location> | by <entity> [from <cause>]]]` (level
//! 2; vanilla `DamageCommand`, M10 design D43).
//!
//! W0 stub: not registered yet, so the command tree stays as before M10 (the differential
//! command suite compares every registered root with Paper's). DR (W3) registers the node
//! here; `builtin::register_all` already calls this in vanilla's order.

use crate::game::commands::CommandRegistry;

pub(super) fn register(registry: &mut CommandRegistry) {
    let _ = registry;
}
