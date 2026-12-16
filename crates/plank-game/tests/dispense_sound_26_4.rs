//! The sound of a dispensed projectile in 26.4.

#![allow(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use plank_data::GameVersion;
use plank_game::redstone::dispense_projectile::config;
use plank_items::{ItemId, ItemStack};

/// 26.4 removed the level events 1002, 1004 and 1051 (dispenser, firework and wind charge launch):
/// its server plays the projectile's sound itself (`ShootProjectileDispenseBehavior`), and a client
/// does nothing for an event it does not know.
#[test]
fn a_26_4_launch_does_not_use_the_removed_level_events() {
    let removed = [1002, 1004, 1051];
    let silent: Vec<String> = [
        "minecraft:arrow",
        "minecraft:snowball",
        "minecraft:firework_rocket",
        "minecraft:wind_charge",
    ]
    .into_iter()
    .filter_map(|name| {
        let stack = ItemStack::of(ItemId::from_name(name).unwrap(), 1);
        let event = plank_data::game_data::with_version(GameVersion::V26_4, || {
            config(&stack).unwrap().event
        });
        removed
            .contains(&event)
            .then(|| format!("{name}: level event {event}"))
    })
    .collect();
    assert!(silent.is_empty(), "{}", silent.join("; "));
}
