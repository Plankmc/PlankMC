//! FR's focused frog tests (`m11d_fr`): the variant codec, the synched variant, the spawn
//! pick by biome, the spawn rule, the sounds and the food tag.

use plank_items::ItemId;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::*;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn frog_type() -> i32 {
    crate::entity::types::type_id("minecraft:frog").unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

#[test]
fn m11d_fr_frog_codec_round_trips_and_normalizes() {
    let data = FrogData::default();
    assert_eq!(data.variant, "minecraft:temperate");
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(
        out.get("variant"),
        Some(&Tag::String("minecraft:temperate".to_owned()))
    );
    let mut back = FrogData::default();
    back.load(&out);
    assert_eq!(back, data);

    // A bare name gets the namespace; an unknown one keeps the current variant.
    let mut data = FrogData::default();
    data.load(&Compound::new().with("variant", "cold"));
    assert_eq!(data.variant, "minecraft:cold");
    data.load(&Compound::new().with("variant", "minecraft:not_a_frog"));
    assert_eq!(data.variant, "minecraft:cold");
    // A missing key keeps it too.
    data.load(&Compound::new());
    assert_eq!(data.variant, "minecraft:cold");
}

#[test]
fn m11d_fr_frog_sync_writes_non_defaults() {
    let type_id = frog_type();
    let mut data = SynchedData::default();
    sync_data(type_id, &FrogData::default(), &mut data);
    assert!(data.values().is_empty(), "the default stays unset");

    // Registry order: cold 0, temperate 1, warm 2.
    for (variant, id) in [("minecraft:cold", vec![0]), ("minecraft:warm", vec![2])] {
        let mut data = SynchedData::default();
        sync_data(type_id, &FrogData { variant }, &mut data);
        let slot = index(type_id, "DATA_VARIANT_ID").unwrap();
        assert_eq!(data.get(slot), Some(&DataValue::Encoded(id)), "{variant}");
    }
}

#[test]
fn m11d_fr_frog_finalize_picks_the_biome_variant_then_mob_part() {
    for (biome, expected) in [
        ("minecraft:desert", "minecraft:warm"),
        ("minecraft:snowy_plains", "minecraft:cold"),
        ("minecraft:plains", "minecraft:temperate"),
    ] {
        let mut world = MemoryWorld::new();
        world.fill_biome(crate::environment::climate::biome_id(biome).unwrap());
        world.put(
            plank_types::BlockPos::new(8, 63, 8),
            plank_data::blocks::default_state("minecraft:stone").unwrap(),
        );
        world.seed_randoms(7, 1234, 9);
        let mut frog = spawn::create(&mut world, frog_type(), AT);
        let mut group = SpawnGroupData::default();
        let mut expected_random = world.context_ref().random.clone();
        // The variant pick draws even over one survivor.
        expected_random.next_int_bounded(1);
        // The ageable part draws no baby roll for the group's first member, then Mob's part.
        expected_random.triangle(0.0, 0.114_850_000_000_000_01);
        expected_random.next_float();
        spawn::finalize_spawn(&mut world, &mut frog, SpawnReason::Natural, &mut group);
        let crate::entity::EntityKind::Mob(mob) = &frog.kind else {
            panic!("not a mob")
        };
        let Species::Frog(data) = &mob.species else {
            panic!("not a frog")
        };
        assert_eq!(data.variant, expected, "{biome}");
        assert_eq!(
            world.context().random.next_int_bounded(1000),
            expected_random.next_int_bounded(1000),
            "{biome}: the level random is exactly where the draws leave it"
        );
    }
}

#[test]
fn m11d_fr_frog_spawn_rules_need_a_frog_floor() {
    let mut world = MemoryWorld::new();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), grass);
    assert!(check_spawn_rules(
        &world,
        SpawnReason::Natural,
        plank_types::BlockPos::new(0, 64, 0)
    ));
    // Mud is in the tag too.
    let mud = plank_data::blocks::default_state("minecraft:mud").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), mud);
    assert!(check_spawn_rules(
        &world,
        SpawnReason::Natural,
        plank_types::BlockPos::new(0, 64, 0)
    ));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), stone);
    assert!(!check_spawn_rules(
        &world,
        SpawnReason::Natural,
        plank_types::BlockPos::new(0, 64, 0)
    ));
}

#[test]
fn m11d_fr_frog_sounds_and_food() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:frog", AT);
    let crate::entity::EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind
    else {
        panic!("not a mob")
    };
    let set = sounds(mob.as_ref());
    assert_eq!(set.ambient, sound_id("minecraft:entity.frog.ambient"));
    assert_eq!(set.hurt, sound_id("minecraft:entity.frog.hurt"));
    assert_eq!(set.death, sound_id("minecraft:entity.frog.death"));
    assert_eq!(set.step, None);

    assert!(is_food(item("minecraft:slime_ball")));
    assert!(!is_food(item("minecraft:spider_eye")));
}

/// The sound ids of the entity sound events so far.
fn sounds_played(world: &MemoryWorld) -> Vec<u32> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::Sound { sound, .. } => Some(*sound),
            _ => None,
        })
        .collect()
}

#[test]
fn m11d_fr_frog_breeding_lays_frogspawn_on_water_near_land() {
    let mut world = MemoryWorld::new();
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(plank_types::BlockPos::new(8, 63, 8), water);
    world.put(plank_types::BlockPos::new(7, 64, 8), stone);
    let id = world.add_mob("minecraft:frog", AT);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        lay_frogspawn(&mut cx, 0, None);
    }
    let frogspawn = plank_data::blocks::default_state("minecraft:frogspawn").unwrap();
    assert_eq!(world.state(plank_types::BlockPos::new(8, 64, 8)), frogspawn);
    assert_eq!(
        sounds_played(&world),
        vec![sound_id("minecraft:entity.frog.lay_spawn").unwrap()]
    );

    // A child (a kind that bred one) lays nothing.
    let mut world = MemoryWorld::new();
    world.put(plank_types::BlockPos::new(8, 63, 8), water);
    world.put(plank_types::BlockPos::new(7, 64, 8), stone);
    let id = world.add_mob("minecraft:frog", AT);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        lay_frogspawn(&mut cx, 0, Some(99));
    }
    assert!(plank_data::blocks::is_air(
        world.state(plank_types::BlockPos::new(8, 64, 8))
    ));
    assert!(sounds_played(&world).is_empty());

    // No water near land: nothing is laid.
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:frog", AT);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        lay_frogspawn(&mut cx, 0, None);
    }
    assert!(sounds_played(&world).is_empty());
}

#[test]
fn m11d_fr_froglight_follows_the_variant() {
    assert_eq!(froglight("minecraft:cold"), "minecraft:verdant_froglight");
    assert_eq!(
        froglight("minecraft:warm"),
        "minecraft:pearlescent_froglight"
    );
    assert_eq!(
        froglight("minecraft:temperate"),
        "minecraft:ochre_froglight"
    );
}
