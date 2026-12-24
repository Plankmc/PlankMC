//! What a container vehicle does when it goes, and fire on boats and carts.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_data::blocks::default_state;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::hurt;
use crate::entity::nbt::{Decoded, decode};
use crate::entity::{EntityKind, RemovalReason, add_fresh_entity, remove_entity};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;
use crate::world::memory::MemoryWorld;

const CARTS: [&str; 3] = [
    "minecraft:chest_minecart",
    "minecraft:hopper_minecart",
    "minecraft:oak_chest_boat",
];

fn world() -> MemoryWorld {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut world = MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    world
}

fn stored(world: &mut MemoryWorld, name: &str, pos: Vec3, extra: &Compound) -> i32 {
    let mut saved = Compound::new().with("id", name).with(
        "Pos",
        Tag::List(vec![
            Tag::Double(pos.x),
            Tag::Double(pos.y),
            Tag::Double(pos.z),
        ]),
    );
    for (key, value) in extra.iter() {
        saved.insert(key, value.clone());
    }
    let Decoded::Record(mut record) = decode(&saved) else {
        panic!("{name} decodes into a record");
    };
    record.base.id = world.context().entity_ids.next();
    add_fresh_entity(world, *record)
}

/// Seven diamonds in slot 0 and two sticks in slot 3.
fn filled() -> Compound {
    let slot = |slot: i8, id: &str, count: i32| {
        Tag::Compound(
            Compound::new()
                .with("Slot", slot)
                .with("id", id)
                .with("count", count),
        )
    };
    Compound::new().with(
        "Items",
        Tag::List(vec![
            slot(0, "minecraft:diamond", 7),
            slot(3, "minecraft:stick", 2),
        ]),
    )
}

/// The items scattered so far (a destroyed vehicle's own item is an entity, not one of these).
fn scattered(world: &MemoryWorld) -> i32 {
    world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match event {
            WorldEvent::SpawnItem { stack, .. } => Some(stack.count()),
            _ => None,
        })
        .sum()
}

#[derive(Debug, Clone, Copy)]
enum Way {
    CreativeHit,
    CreativeTwice,
    Destroyed,
    DestroyedTwice,
    Kill,
    Discard,
    Void,
    Unload,
    LevelChange,
}

fn take(world: &mut MemoryWorld, id: i32, way: Way) {
    let source = DamageSource::of("minecraft:player_attack");
    match way {
        Way::CreativeHit => {
            hurt(world, id, &source, 1.0, true);
        }
        Way::CreativeTwice => {
            hurt(world, id, &source, 1.0, true);
            hurt(world, id, &source, 1.0, true);
        }
        Way::Destroyed => {
            hurt(world, id, &source, 10.0, false);
        }
        Way::DestroyedTwice => {
            hurt(world, id, &source, 10.0, false);
            hurt(world, id, &source, 10.0, false);
        }
        Way::Kill => {
            remove_entity(world, id, RemovalReason::Killed);
        }
        Way::Discard => {
            remove_entity(world, id, RemovalReason::Discarded);
        }
        Way::Void => {
            world.context().entities.get_mut(id).unwrap().base.pos.y = -200.0;
            world.context().entities.moved(id);
            world.step(2);
        }
        Way::Unload => {
            remove_entity(world, id, RemovalReason::UnloadedToChunk);
        }
        Way::LevelChange => {
            remove_entity(world, id, RemovalReason::ChangedDimension);
        }
    }
}

#[test]
fn every_destroying_removal_scatters_the_contents_once() {
    for name in CARTS {
        for (way, gone_for_good) in [
            (Way::CreativeHit, true),
            (Way::CreativeTwice, true),
            (Way::Destroyed, true),
            (Way::DestroyedTwice, true),
            (Way::Kill, true),
            (Way::Discard, true),
            (Way::Void, true),
            (Way::Unload, false),
            (Way::LevelChange, false),
        ] {
            for entity_drops in [true, false] {
                let mut world = world();
                world.context().rules.entity_drops = entity_drops;
                let id = stored(&mut world, name, Vec3::new(0.5, 64.0, 0.5), &filled());
                take(&mut world, id, way);
                assert!(
                    world.context_ref().entities.get(id).is_none(),
                    "{name} {way:?}"
                );
                let expected = if gone_for_good { 9 } else { 0 };
                assert_eq!(
                    scattered(&world),
                    expected,
                    "{name} {way:?} entity_drops {entity_drops}"
                );
            }
        }
    }
}

#[test]
fn a_pending_loot_table_is_rolled_before_the_scatter() {
    let loot = Compound::new()
        .with("LootTable", "minecraft:chests/simple_dungeon")
        .with("LootTableSeed", 7_i64);
    for name in CARTS {
        let mut world = world();
        let id = stored(&mut world, name, Vec3::new(0.5, 64.0, 0.5), &loot);
        take(&mut world, id, Way::CreativeHit);
        assert!(scattered(&world) > 0, "{name}");
    }
}

/// The on-fire bit of the shared flags.
fn flames(base: &crate::entity::EntityBase) -> bool {
    matches!(
        base.data.get(0),
        Some(crate::entity::data::DataValue::Byte(flags)) if flags & 1 != 0
    )
}

fn fire(world: &MemoryWorld, id: i32) -> (i32, bool, bool) {
    let entity = world.context_ref().entities.get(id).unwrap();
    let EntityKind::Vehicle(vehicle) = &entity.kind else {
        panic!("not a vehicle");
    };
    (
        entity.base.remaining_fire_ticks,
        flames(&entity.base),
        vehicle.wobbled,
    )
}

/// `AbstractBoat.tick` runs the base tick: the fire counts down, hurts and ends. A minecart
/// runs none: its fire stays and shows no flames.
#[test]
fn a_boat_burns_out_and_a_cart_keeps_its_fire() {
    let burning = Compound::new().with("Fire", 100_i16);
    let mut world = world();
    let stone = default_state("minecraft:stone").unwrap();
    world.put(BlockPos::new(0, 63, 0), stone);
    world.put(BlockPos::new(4, 63, 0), stone);
    let boat = stored(
        &mut world,
        "minecraft:oak_boat",
        Vec3::new(0.5, 64.0, 0.5),
        &burning,
    );
    let cart = stored(
        &mut world,
        "minecraft:minecart",
        Vec3::new(4.5, 64.0, 0.5),
        &burning,
    );
    world.step(2);
    let (ticks, flames, changing) = fire(&world, boat);
    assert_eq!((ticks, flames, changing), (98, true, true));
    assert_eq!(fire(&world, cart), (100, false, false));
    world.step(150);
    assert_eq!(fire(&world, boat), (0, false, false));
}

#[test]
fn water_puts_a_boat_out() {
    let mut world = world();
    let water = default_state("minecraft:water").unwrap();
    for x in -2..=2 {
        for z in -2..=2 {
            world.put(BlockPos::new(x, 64, z), water);
        }
    }
    let burning = Compound::new().with("Fire", 100_i16);
    let boat = stored(
        &mut world,
        "minecraft:oak_boat",
        Vec3::new(0.5, 64.5, 0.5),
        &burning,
    );
    world.step(5);
    let (ticks, flames, _) = fire(&world, boat);
    assert!(ticks <= 0 && !flames, "{ticks}");
}

/// A stand is a living entity: its own resistances hold a push back.
#[test]
fn a_stands_resistance_holds_an_explosion_push_back() {
    let attribute =
        |name: &str| Tag::Compound(Compound::new().with("id", name).with("base", 1.0_f64));
    let resistant = Compound::new().with(
        "attributes",
        Tag::List(vec![attribute("minecraft:explosion_knockback_resistance")]),
    );
    for (extra, pushed) in [(Compound::new(), true), (resistant, false)] {
        let mut world = world();
        let stand = stored(
            &mut world,
            "minecraft:armor_stand",
            Vec3::new(2.5, 64.0, 0.5),
            &extra,
        );
        let center = Vec3::new(1.5, 64.0, 0.5);
        crate::entity::projectile::wind_charge::burst(&mut world, center, None);
        let motion = world.context_ref().entities.get(stand).unwrap().base.motion;
        assert_eq!(motion.x > 0.0, pushed);
    }
}
