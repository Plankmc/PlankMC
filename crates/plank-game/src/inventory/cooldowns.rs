//! Item cooldowns (M10 design D29): groups from the `use_cooldown` component or the item id,
//! ticked in the player tick, `cooldown(group, ticks)` at start and `cooldown(group, 0)` at
//! expiry; `use_item` refused (PASS) while active.
//!
//! S15: chorus fruit and the ender pearl start a 20-tick cooldown; the `cooldown … 0` packet
//! follows 20 ticks later; a use during the cooldown is refused silently. Food, golden apples,
//! honey, milk and stew have none. The packets are the application's: [`ItemCooldowns::add`]
//! is followed by `cooldown(group, ticks)`, each group [`ItemCooldowns::tick`] returns by
//! `cooldown(group, 0)`.

use std::collections::BTreeMap;

use plank_items::{ComponentType, ComponentValue, ItemStack};

/// `ItemCooldowns`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemCooldowns {
    /// Active cooldowns by group: (start tick, end tick).
    pub cooldowns: BTreeMap<String, (i32, i32)>,
    /// `tickCount`.
    pub tick_count: i32,
}

impl ItemCooldowns {
    /// `isOnCooldown(group)`: the cooldown has not ended yet.
    pub fn is_on_cooldown(&self, group: &str) -> bool {
        self.cooldowns
            .get(group)
            .is_some_and(|(_, end)| *end > self.tick_count)
    }

    /// `isOnCooldown(stack)`: the cooldown of the stack's group.
    pub fn is_stack_on_cooldown(&self, stack: &ItemStack) -> bool {
        self.is_on_cooldown(&group_of(stack))
    }

    /// `addCooldown(group, ticks)`: the `cooldown` packet follows.
    pub fn add(&mut self, group: &str, ticks: i32) {
        self.cooldowns.insert(
            group.to_owned(),
            (self.tick_count, self.tick_count.saturating_add(ticks)),
        );
    }

    /// One tick: the groups whose cooldown ended (each gets `cooldown(group, 0)`).
    pub fn tick(&mut self) -> Vec<String> {
        self.tick_count = self.tick_count.wrapping_add(1);
        let now = self.tick_count;
        let ended: Vec<String> = self
            .cooldowns
            .iter()
            .filter(|(_, (_, end))| *end <= now)
            .map(|(group, _)| group.clone())
            .collect();
        for group in &ended {
            self.cooldowns.remove(group);
        }
        ended
    }
}

/// `getCooldownGroup(stack)`: the `use_cooldown` component's group, else the item id.
pub fn group_of(stack: &ItemStack) -> String {
    if let Some(ComponentValue::UseCooldown(cooldown)) = stack.get(ComponentType::USE_COOLDOWN)
        && let Some(group) = &cooldown.cooldown_group
    {
        return group.to_string();
    }
    stack.item().name().to_owned()
}

/// `UseCooldown.apply`: the group and the ticks (`seconds × 20`, truncated) of the stack's
/// `use_cooldown`, `None` without one.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla truncates the seconds to ticks"
)]
pub fn use_cooldown(stack: &ItemStack) -> Option<(String, i32)> {
    let Some(ComponentValue::UseCooldown(cooldown)) = stack.get(ComponentType::USE_COOLDOWN) else {
        return None;
    };
    Some((group_of(stack), (cooldown.seconds * 20.0) as i32))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod tests {
    use plank_items::ItemId;

    use super::*;

    fn stack(name: &str) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), 1)
    }

    /// D29, S15: chorus fruit's 20-tick group; the use is refused until the expiry, which
    /// reports the group once (`cooldown chorus_fruit 0`); bread has no cooldown.
    #[test]
    fn cooldown_groups_and_expiry() {
        let chorus = stack("minecraft:chorus_fruit");
        assert_eq!(
            use_cooldown(&chorus),
            Some(("minecraft:chorus_fruit".to_owned(), 20))
        );
        assert_eq!(use_cooldown(&stack("minecraft:bread")), None);
        assert_eq!(
            use_cooldown(&stack("minecraft:ender_pearl")),
            Some(("minecraft:ender_pearl".to_owned(), 20))
        );

        let mut cooldowns = ItemCooldowns::default();
        cooldowns.add("minecraft:chorus_fruit", 20);
        let mut ended_at = Vec::new();
        for tick in 1..=25 {
            assert_eq!(
                cooldowns.is_stack_on_cooldown(&chorus),
                tick <= 20,
                "{tick}"
            );
            for group in cooldowns.tick() {
                ended_at.push((tick, group));
            }
        }
        assert_eq!(ended_at, [(20, "minecraft:chorus_fruit".to_owned())]);
        assert!(!cooldowns.is_on_cooldown("minecraft:chorus_fruit"));
    }
}
