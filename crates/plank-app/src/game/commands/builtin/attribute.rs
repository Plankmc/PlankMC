//! `/attribute <target> <attribute> base|modifier ...` (level 2; vanilla `AttributeCommand`, M10
//! design D21, D43).
//!
//! W0 stub: not registered yet, so the command tree stays as before M10 (the differential
//! command suite compares every registered root with Paper's). AT (W1) registers the node
//! here; `builtin::register_all` already calls this in vanilla's order.

use crate::game::commands::CommandRegistry;

pub(super) fn register(registry: &mut CommandRegistry) {
    let _ = registry;
}
