//! Spawner minecart tests (M11d MH): the cart's spawner keys drive the shared spawner tick and
//! are written back into the cart compound.

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::vehicle::minecart;
use crate::entity::vehicle::record::MinecartKind;
use crate::world::memory::MemoryWorld;
use crate::world::{PlayerFacts, events::WorldEvent};

/// A cart on a stone floor in the dark with a player next to it.
fn world_with_cart() -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -8..=8 {
        for z in -8..=8 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    world.fill_sky_light(0);
    world.add_player(PlayerFacts::standing(1000, Vec3::new(8.5, 64.0, 0.5)));
    world.context().environment.difficulty = 2;
    let cart = minecart::spawn(
        &mut world,
        MinecartKind::Spawner,
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::ZERO,
    )
    .expect("a spawner cart");
    (world, cart)
}

fn fixed_zombie() -> Compound {
    Compound::new().with(
        "entity",
        Compound::new()
            .with("id", "minecraft:zombie")
            .with("CustomName", "Guard")
            .with(
                "Pos",
                Tag::List(vec![Tag::Double(2.5), Tag::Double(64.0), Tag::Double(0.5)]),
            ),
    )
}

#[test]
fn it_ticks_the_cart_spawner_and_saves_the_state_back() {
    let (mut world, cart) = world_with_cart();
    if let Some(raw) = raw_mut(&mut world, cart) {
        raw.insert("Delay", Tag::Short(0));
        raw.insert("SpawnCount", Tag::Short(1));
        raw.insert("SpawnData", fixed_zombie());
    }
    tick(&mut world, cart);
    let mob = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.id != cart)
        .expect("the zombie spawned");
    assert_eq!(mob.base.pos, Vec3::new(2.5, 64.0, 0.5));
    assert_eq!(mob.base.custom_name, Some(Tag::String("Guard".into())));
    // The delay reset went back into the cart's own compound.
    let delay = raw(&world, cart).unwrap().short("Delay").unwrap();
    assert!((200..800).contains(&delay), "{delay}");
    // The level event at the cart's position and the mob's spawn animation.
    assert!(
        world
            .context_ref()
            .events
            .events()
            .iter()
            .any(|event| matches!(event, WorldEvent::LevelEvent { event: 2004, pos, .. } if *pos == BlockPos::new(0, 64, 0)))
    );
}

#[test]
fn no_player_in_range_means_no_tick() {
    let (mut world, cart) = world_with_cart();
    world.set_players(Vec::new());
    if let Some(raw) = raw_mut(&mut world, cart) {
        raw.insert("Delay", Tag::Short(0));
        raw.insert("SpawnCount", Tag::Short(1));
        raw.insert("SpawnData", fixed_zombie());
    }
    tick(&mut world, cart);
    assert_eq!(world.context_ref().entities.len(), 1);
    assert_eq!(raw(&world, cart).unwrap().short("Delay"), Some(0));
}
