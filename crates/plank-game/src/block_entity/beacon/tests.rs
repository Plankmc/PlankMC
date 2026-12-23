//! Beacons over an in-memory world: the pyramid, the beam and the powers.

use super::*;
use crate::world::memory::MemoryWorld;

fn effect(name: &str) -> u32 {
    effect_id(name)
}

#[test]
fn beam_colours_and_average() {
    assert_eq!(
        beam_color(state::default_of("minecraft:beacon").unwrap()),
        Some(0xF9_FFFE)
    );
    assert_eq!(
        beam_color(state::default_of("minecraft:red_stained_glass").unwrap()),
        Some(0xB0_2E26)
    );
    assert_eq!(
        beam_color(state::default_of("minecraft:lime_stained_glass_pane").unwrap()),
        Some(0x80_C71F)
    );
    assert_eq!(
        beam_color(state::default_of("minecraft:stone").unwrap()),
        None
    );
    // Integer division per channel.
    assert_eq!(argb_average(0x00_00_00, 0x03_03_03), 0x01_01_01);
    assert_eq!(argb_average(0xFF_00_00, 0x00_FF_00), 0x7F_7F_00);
}

#[test]
fn required_levels_and_validation() {
    let speed = Some(effect("minecraft:speed"));
    let haste = Some(effect("minecraft:haste"));
    let strength = Some(effect("minecraft:strength"));
    assert_eq!(required_levels(speed), 1);
    assert_eq!(required_levels(strength), 3);
    assert_eq!(required_levels(None), 0);
    assert_eq!(
        required_levels(Some(effect("minecraft:invisibility"))),
        i32::MAX
    );
    // Two effects need four levels; a different secondary must be a level-4 effect.
    assert!(!validate_effects(speed, haste, 3));
    assert!(!validate_effects(speed, haste, 4));
    assert!(validate_effects(speed, speed, 4));
    assert!(validate_effects(
        speed,
        Some(effect("minecraft:regeneration")),
        4
    ));
    // Regeneration alone needs four levels and cannot be a primary.
    assert!(!validate_effects(
        Some(effect("minecraft:regeneration")),
        None,
        4
    ));
    // A secondary needs four levels; strength needs three.
    assert!(!validate_effects(strength, None, 2));
    assert!(validate_effects(speed, None, 1));
}

#[test]
fn pyramid_levels_from_the_base_tag() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(4, 70, 4);
    world.put(pos, state::default_of("minecraft:beacon").unwrap());
    for (block, level) in [
        ("minecraft:iron_block", 1),
        ("minecraft:gold_block", 2),
        ("minecraft:diamond_block", 3),
        ("minecraft:emerald_block", 4),
    ] {
        let state = state::default_of(block).unwrap();
        for x in pos.x - level..=pos.x + level {
            for z in pos.z - level..=pos.z + level {
                world.put(BlockPos::new(x, pos.y - level, z), state);
            }
        }
        assert_eq!(update_base(world.as_dyn(), pos), level, "{block}");
    }
    // A gap breaks the pyramid at that layer.
    world.put(
        BlockPos::new(pos.x, pos.y - 2, pos.z),
        state::default_of("minecraft:stone").unwrap(),
    );
    assert_eq!(update_base(world.as_dyn(), pos), 1);
}

#[test]
fn ticker_activates_with_a_pyramid_and_gives_powers() {
    use plank_types::Vec3;
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    world.set_block_default(
        pos,
        state::default_of("minecraft:beacon").unwrap(),
        crate::world::flags::UpdateFlags::ALL,
    );
    let iron = state::default_of("minecraft:iron_block").unwrap();
    for x in pos.x - 1..=pos.x + 1 {
        for z in pos.z - 1..=pos.z + 1 {
            world.put(BlockPos::new(x, pos.y - 1, z), iron);
        }
    }
    world.add_player(crate::world::PlayerFacts::standing(
        1,
        Vec3::new(8.5, 64.0, 8.5),
    ));
    // The first tick scans the beam; the 80-tick check then finds the pyramid.
    ticker(&mut world, pos);
    if let Some(entity) = world.block_entity_mut(pos) {
        entity.nbt.insert(PRIMARY_EFFECT, "minecraft:speed");
    }
    world.set_game_time(80);
    ticker(&mut world, pos);
    assert_eq!(levels(&world, pos), 1);
    let effects: Vec<(i32, u32)> = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::PlayerEffect { target, effect } => Some((*target, effect.effect)),
            _ => None,
        })
        .collect();
    assert_eq!(effects, [(1, effect_id("minecraft:speed"))]);
    // The ambient sound played with the effects and the activate sound when the beacon lit.
    let sounds: Vec<String> = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::Sound { sound, .. } => Some(
                plank_data::registry::static_registry("minecraft:sound_event")
                    .and_then(|registry| registry.entry(*sound))
                    .unwrap_or("")
                    .to_owned(),
            ),
            _ => None,
        })
        .collect();
    assert!(sounds.contains(&"minecraft:block.beacon.ambient".to_owned()));
    assert!(sounds.contains(&"minecraft:block.beacon.activate".to_owned()));
}

#[test]
fn effects_reach_players_in_range() {
    use plank_types::Vec3;
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 70, 8);
    world.put(pos, state::default_of("minecraft:beacon").unwrap());
    world.add_player(crate::world::PlayerFacts::standing(
        1,
        Vec3::new(8.5, 70.0, 8.5),
    ));
    world.add_player(crate::world::PlayerFacts::standing(
        2,
        Vec3::new(100.5, 70.0, 8.5),
    ));
    let speed = effect_id("minecraft:speed");
    apply_effects(&mut world, pos, 1, Some(speed), None, None);
    let events = world.context_ref().events.entities.events();
    assert_eq!(events.len(), 1);
    let EntityEvent::PlayerEffect { target, effect } = &events[0] else {
        panic!("{events:?}");
    };
    assert_eq!(*target, 1);
    assert_eq!(effect.effect, speed);
    assert_eq!(effect.duration, (9 + 2) * 20);
    assert_eq!(effect.amplifier, 0);
    assert!(effect.ambient && effect.visible);
}

/// The beacon asks with `Player`'s default predicate, which excludes spectators
/// (`EntitySelector.NO_SPECTATORS`, both versions).
#[test]
fn spectators_get_no_beacon_effects() {
    use plank_types::{GameMode, Vec3};
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 70, 8);
    world.put(pos, state::default_of("minecraft:beacon").unwrap());
    world.add_player(crate::world::PlayerFacts::standing(
        1,
        Vec3::new(8.5, 70.0, 8.5),
    ));
    let mut spectator = crate::world::PlayerFacts::standing(2, Vec3::new(8.5, 70.0, 8.5));
    spectator.game_mode = GameMode::Spectator;
    spectator.spectator = true;
    world.add_player(spectator);
    let speed = effect_id("minecraft:speed");
    apply_effects(&mut world, pos, 1, Some(speed), None, None);
    let targets: Vec<i32> = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::PlayerEffect { target, .. } => Some(*target),
            _ => None,
        })
        .collect();
    assert_eq!(targets, [1]);
}

fn removal_sounds(lit: bool) -> (usize, bool) {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(8, 64, 8);
    let flags = crate::world::flags::UpdateFlags::ALL;
    world.set_block_default(pos, state::default_of("minecraft:beacon").unwrap(), flags);
    if lit {
        let iron = state::default_of("minecraft:iron_block").unwrap();
        for x in pos.x - 1..=pos.x + 1 {
            for z in pos.z - 1..=pos.z + 1 {
                world.put(BlockPos::new(x, pos.y - 1, z), iron);
            }
        }
    }
    ticker(&mut world, pos);
    world.set_game_time(80);
    ticker(&mut world, pos);
    assert_eq!(levels(&world, pos), i32::from(lit));
    let before = world.context_ref().events.entities.events().len();
    world.set_block_default(pos, state::default_of("minecraft:air").unwrap(), flags);
    let deactivate = crate::blocks::sign::sound_id("minecraft:block.beacon.deactivate").unwrap();
    let sounds = world.context_ref().events.entities.events()[before..]
        .iter()
        .filter(|event| matches!(event, EntityEvent::Sound { sound, .. } if *sound == deactivate))
        .count();
    (sounds, world.context_ref().beacon_beams.contains_key(&pos))
}

/// `setRemoved`: a lit beacon with a beam sounds its deactivation (Paper asks for both), and
/// the removed beacon's beam goes with it.
#[test]
fn removing_a_lit_beacon_sounds_its_deactivation() {
    assert_eq!(removal_sounds(true), (1, false));
    assert_eq!(removal_sounds(false), (0, false));
}
