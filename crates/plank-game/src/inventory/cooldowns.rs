//! Item cooldowns (M10 design D29): groups from the `use_cooldown` component or the item id,
//! ticked in the player tick, `cooldown(group, ticks)` at start and `cooldown(group, 0)` at
//! expiry; `use_item` refused (PASS) while active.
//!
//! W0 stub: no cooldown is ever active. FO (W3) fills it.

use std::collections::BTreeMap;

/// `ItemCooldowns`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemCooldowns {
    /// Active cooldowns by group: (start tick, end tick).
    pub cooldowns: BTreeMap<String, (i32, i32)>,
    /// `tickCount`.
    pub tick_count: i32,
}

impl ItemCooldowns {
    /// `isOnCooldown(group)`.
    pub fn is_on_cooldown(&self, group: &str) -> bool {
        let _ = group;
        false
    }

    /// `addCooldown(group, ticks)`: the `cooldown` packet follows.
    pub fn add(&mut self, group: &str, ticks: i32) {
        let _ = (group, ticks);
    }

    /// One tick: the groups whose cooldown ended (each gets `cooldown(group, 0)`).
    pub fn tick(&mut self) -> Vec<String> {
        Vec::new()
    }
}
