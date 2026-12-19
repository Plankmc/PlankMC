//! The sound of a dispensed projectile in 26.4.

#![allow(clippy::unwrap_used, reason = "a failed unwrap fails the test")]

use plank_data::GameVersion;
use plank_data::game_data::with_version;
use plank_game::entity::events::EntityEvent;
use plank_game::redstone::dispense_projectile::{DEFAULT_SOUND, config, dispense};
use plank_game::world::BlockWorld;
use plank_game::world::Direction;
use plank_game::world::memory::MemoryWorld;
use plank_items::{ItemId, ItemStack};
use plank_types::BlockPos;

/// The 13 projectile items.
const ITEMS: [&str; 13] = [
    "minecraft:arrow",
    "minecraft:tipped_arrow",
    "minecraft:spectral_arrow",
    "minecraft:egg",
    "minecraft:blue_egg",
    "minecraft:brown_egg",
    "minecraft:snowball",
    "minecraft:experience_bottle",
    "minecraft:splash_potion",
    "minecraft:lingering_potion",
    "minecraft:firework_rocket",
    "minecraft:fire_charge",
    "minecraft:wind_charge",
];

/// 26.4 removed the level events 1002, 1004 and 1051 (dispenser, firework and wind charge
/// launch) and the fire charge's 1018: its server plays the projectile's sound itself
/// (`ShootProjectileDispenseBehavior`), and a client does nothing for an event it does not
/// know. Every projectile item still has a sound: its configured one, or the default launch.
#[test]
fn a_26_4_launch_does_not_use_the_removed_level_events() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let removed = [1002, 1004, 1018, 1051];
    let mut silent = Vec::new();
    for name in ITEMS {
        let stack = ItemStack::of(ItemId::from_name(name).unwrap(), 1);
        let config = with_version(GameVersion::V26_4, || config(&stack).unwrap());
        if config.event.is_some_and(|event| removed.contains(&event))
            || config.override_event.is_some()
        {
            silent.push(name);
        }
        let sound = config.sound.unwrap_or(DEFAULT_SOUND);
        assert!(!sound.sound.is_empty(), "{name}");
    }
    assert!(silent.is_empty(), "{}", silent.join("; "));
}

/// 26.4: a dispensed arrow leaves the dispenser silently at the level-event level and plays
/// `block.dispenser.launch` (volume 1, pitch 1.2) at the block's centre moved half a block
/// towards its facing, source BLOCKS, after the smoke.
#[test]
fn a_26_4_launch_plays_the_launch_sound() {
    plank_mojang::testing::install_registries().expect("official server jar");
    with_version(GameVersion::V26_4, || {
        let mut world = MemoryWorld::new();
        let (min_y, height) = (world.min_y(), world.height());
        world.context().entities.set_height(min_y, height);
        let pos = BlockPos::new(0, 64, 0);
        let mut stack = ItemStack::of(ItemId::from_name("minecraft:arrow").unwrap(), 1);
        assert!(dispense(&mut world, pos, Direction::East, &mut stack));
        let events = world.context().events.entities.take();
        assert!(
            events.iter().all(|event| !matches!(
                event,
                EntityEvent::LevelEvent { event, .. } if [1002, 1004, 1018, 1051].contains(event)
            )),
            "{events:?}"
        );
        let Some(EntityEvent::Sound {
            sound,
            source,
            pos,
            volume,
            pitch,
            except,
        }) = events.last()
        else {
            panic!("no sound: {events:?}");
        };
        let name = plank_data::registry::static_registry("minecraft:sound_event")
            .and_then(|registry| registry.entry(*sound))
            .unwrap();
        assert_eq!(name, "minecraft:block.dispenser.launch");
        assert_eq!(*source, plank_game::world::events::SoundSource::Blocks);
        assert_eq!(*pos, plank_types::Vec3::new(1.0, 64.5, 0.5));
        assert_eq!((*volume, *pitch), (1.0, 1.2));
        assert_eq!(*except, None);
        // The smoke came first.
        assert!(matches!(
            events[events.len() - 2],
            EntityEvent::LevelEvent { event: 2000, .. }
        ));
    });
}
