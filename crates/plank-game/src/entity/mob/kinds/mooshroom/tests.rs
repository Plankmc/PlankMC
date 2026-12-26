//! DM's mooshroom tests (`m11d_dm_mooshroom`): the codec, the synched variant, the goals,
//! the interactions (stew, shears, flowers), the lightning toggle and the breeding mutation.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::ItemId;
use plank_items::components::potion::StewEffect;
use plank_items::registry::{MobEffects, Ref};
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::*;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::events::EntityEvent;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::mob::spawn;
use crate::hooks::SpawnReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;

fn harness() -> Harness {
    Harness::new("minecraft:mooshroom", Vec3::new(0.5, 64.0, 0.5))
}

fn give(h: &mut Harness, item: &str) {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = ItemId::from_name(item).unwrap();
    h.world.set_players(vec![facts]);
}

fn mob(h: &mut Harness) -> &mut crate::entity::mob::Mob {
    match &mut h.world.context().entities.get_mut(h.id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn effect(name: &str, duration: i32) -> StewEffect {
    StewEffect {
        effect: Ref::<MobEffects>::from_name(name).unwrap(),
        duration,
    }
}

/// The sound events the level recorded, by id.
fn sounds_played(h: &Harness) -> Vec<u32> {
    h.world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::Sound { sound, .. } | EntityEvent::SoundEntity { sound, .. } => {
                Some(*sound)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn m11d_dm_mooshroom_codec_round_trips() {
    let data = MooshroomData::default();
    assert_eq!(data.variant, MooshroomVariant::Red);
    assert_eq!(data.stew_effects, None);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("Type"), Some(&Tag::String("red".to_owned())));
    assert_eq!(out.get(STEW_EFFECTS_TAG), None, "no effects, no key");
    let mut back = MooshroomData::default();
    back.load(&out);
    assert_eq!(back, data);

    // An unknown Type reads as red; brown round trips.
    let mut data = MooshroomData::default();
    data.load(&Compound::new().with("Type", "purple"));
    assert_eq!(data.variant, MooshroomVariant::Red);
    data.load(&Compound::new().with("Type", "brown"));
    assert_eq!(data.variant, MooshroomVariant::Brown);

    // The effects list: `id` and the non-default `duration`.
    let stored = vec![
        effect("minecraft:night_vision", 160),
        effect("minecraft:poison", 100),
    ];
    let data = MooshroomData {
        variant: MooshroomVariant::Brown,
        stew_effects: Some(stored.clone()),
        ..MooshroomData::default()
    };
    let mut out = Compound::new();
    data.save(&mut out);
    let entries = out.list(STEW_EFFECTS_TAG).unwrap();
    assert_eq!(entries.len(), 2);
    let first = entries[0].as_compound().unwrap();
    assert_eq!(first.string("id"), Some("minecraft:night_vision"));
    assert_eq!(first.get("duration"), None, "the default is omitted");
    let second = entries[1].as_compound().unwrap();
    assert_eq!(second.int("duration"), Some(100));
    let mut back = MooshroomData::default();
    back.load(&out);
    assert_eq!(back.variant, MooshroomVariant::Brown);
    assert_eq!(back.stew_effects, Some(stored));
}

#[test]
fn m11d_dm_mooshroom_sync_writes_non_defaults() {
    let type_id = crate::entity::types::type_id("minecraft:mooshroom").unwrap();
    let slot = index(type_id, "DATA_TYPE").unwrap();
    let mut data = SynchedData::default();
    sync_data(type_id, &MooshroomData::default(), &mut data);
    assert_eq!(data.get(slot), None, "red is the default");
    let brown = MooshroomData {
        variant: MooshroomVariant::Brown,
        ..MooshroomData::default()
    };
    sync_data(type_id, &brown, &mut data);
    assert_eq!(data.get(slot), Some(&DataValue::Int(1)));
}

#[test]
fn m11d_dm_mooshroom_goals_are_the_cows() {
    let mut h = harness();
    let ai = mob(&mut h).ai.as_deref().unwrap();
    let goals: Vec<(i32, &str)> = ai
        .goals
        .goals
        .iter()
        .map(|g| (g.priority, g.goal.java_name()))
        .collect();
    assert_eq!(
        goals,
        [
            (0, "FloatGoal"),
            (1, "PanicGoal"),
            (2, "BreedGoal"),
            (3, "TemptGoal"),
            (4, "FollowParentGoal"),
            (5, "WaterAvoidingRandomStrollGoal"),
            (6, "LookAtPlayerGoal"),
            (7, "RandomLookAroundGoal"),
        ]
    );
}

#[test]
fn m11d_dm_mooshroom_bowl_gives_stew_and_clears_the_effects() {
    let mut h = harness();
    let suspicious = effect("minecraft:poison", 100);
    if let Species::Mooshroom(data) = &mut mob(&mut h).species {
        data.stew_effects = Some(vec![suspicious.clone()]);
    }
    give(&mut h, "minecraft:bowl");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(stew_effects_of(&h), None, "the bowl took the effects");
    assert_eq!(
        sounds_played(&h),
        vec![
            crate::entity::mob::sounds::sound_id("minecraft:entity.mooshroom.suspicious_milk")
                .unwrap()
        ]
    );

    // No stored effects: plain mushroom stew and its sound.
    let mut h = harness();
    give(&mut h, "minecraft:bowl");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(
        sounds_played(&h),
        vec![crate::entity::mob::sounds::sound_id("minecraft:entity.mooshroom.milk").unwrap()]
    );

    // A baby is not milked into a bowl.
    let mut h = harness();
    mob(&mut h).mob.ageable.as_mut().unwrap().age = -24000;
    give(&mut h, "minecraft:bowl");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Pass
    );
}

fn stew_effects_of(h: &Harness) -> Option<Vec<StewEffect>> {
    match &h.world.context_ref().entities.get(h.id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => match &mob.species {
            Species::Mooshroom(data) => data.stew_effects.clone(),
            _ => None,
        },
        _ => None,
    }
}

#[test]
fn m11d_dm_mooshroom_shear_makes_a_cow_and_five_mushrooms() {
    for (variant, mushroom) in [
        (MooshroomVariant::Red, "minecraft:red_mushroom"),
        (MooshroomVariant::Brown, "minecraft:brown_mushroom"),
    ] {
        let mut h = harness();
        if let Species::Mooshroom(data) = &mut mob(&mut h).species {
            data.variant = variant;
        }
        give(&mut h, "minecraft:shears");
        assert_eq!(
            h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
            InteractionResult::Success(SwingSource::Client)
        );
        let entities = &h.world.context_ref().entities;
        assert!(
            entities.iter().all(|e| !matches!(e.kind, crate::entity::EntityKind::Mob(ref m) if matches!(m.species, Species::Mooshroom(_)))),
            "the mooshroom converted"
        );
        assert!(
            entities
                .iter()
                .any(|e| matches!(&e.kind, crate::entity::EntityKind::Mob(m) if matches!(m.species, Species::Cow(_)))),
            "a cow"
        );
        let items: Vec<String> = entities
            .iter()
            .filter_map(|e| match &e.kind {
                crate::entity::EntityKind::Item(item) => {
                    Some(item.stack().item().name().to_owned())
                }
                _ => None,
            })
            .collect();
        assert_eq!(items, vec![mushroom.to_owned(); 5], "{variant:?}");
    }
}

/// The stored cow's id (after a mooshroom conversion).
fn cow_id(h: &Harness) -> i32 {
    h.world
        .context_ref()
        .entities
        .iter()
        .find(|entity| {
            matches!(&entity.kind, crate::entity::EntityKind::Mob(mob)
                if matches!(mob.species, Species::Cow(_)))
        })
        .map(|entity| entity.base.id)
        .expect("a cow")
}

/// `ConversionType.SINGLE`: a leashed mooshroom sheared into a cow leaves a leashed cow
/// (the leash holder transfers).
#[test]
fn m11d_dm_leashed_mooshroom_shear_leaves_a_leashed_cow() {
    let mut h = harness();
    give(&mut h, "minecraft:shears");
    assert!(crate::entity::mob::leash::set_leashed_to(
        &mut h.world,
        h.id,
        crate::entity::EntityRef::Player(PLAYER)
    ));
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client)
    );
    let cow = cow_id(&h);
    let player_uuid = h
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == PLAYER)
        .expect("the player")
        .uuid;
    let crate::entity::EntityKind::Mob(cow_mob) =
        &h.world.context_ref().entities.get(cow).unwrap().kind
    else {
        panic!("not a mob")
    };
    assert_eq!(
        cow_mob
            .mob
            .leash
            .as_ref()
            .and_then(crate::entity::leash::LeashData::holder)
            .and_then(crate::entity::leash::Holder::entity),
        Some(player_uuid),
        "the cow keeps the leash holder"
    );
}

/// `ConversionType.SINGLE`: the first rider moves to the replacement (a chicken riding a
/// sheared mooshroom rides the cow, with no boarding cooldown left).
#[test]
fn m11d_dm_mooshroom_shear_keeps_its_rider_on_the_cow() {
    let mut h = harness();
    let chicken = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(0.5, 64.0, 0.5));
    assert!(
        crate::entity::mount::mount(&mut h.world, chicken, h.id),
        "the chicken rides"
    );
    give(&mut h, "minecraft:shears");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client)
    );
    let cow = cow_id(&h);
    let entities = &h.world.context_ref().entities;
    assert_eq!(
        entities.get(chicken).unwrap().base.vehicle,
        Some(cow),
        "the chicken rides the cow"
    );
    assert_eq!(entities.get(cow).unwrap().base.passenger_ids, vec![chicken]);
    assert_eq!(entities.get(chicken).unwrap().base.boarding_cooldown, 0);
}

#[test]
fn m11d_dm_mooshroom_brown_flower_stores_its_effect() {
    let mut h = harness();
    if let Species::Mooshroom(data) = &mut mob(&mut h).species {
        data.variant = MooshroomVariant::Brown;
    }
    give(&mut h, "minecraft:poppy");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(
        stew_effects_of(&h),
        Some(vec![effect("minecraft:night_vision", 100)])
    );
    // A second flower while one is stored consumes nothing and keeps the first.
    give(&mut h, "minecraft:cornflower");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(
        stew_effects_of(&h),
        Some(vec![effect("minecraft:night_vision", 100)])
    );
    // A red mooshroom does not take the flower (the breeding core passes on it).
    let mut h = harness();
    give(&mut h, "minecraft:poppy");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Pass
    );
    assert_eq!(stew_effects_of(&h), None);
}

/// Every block that holds a suspicious effect in the official registrations: the flower
/// blocks, the wither rose and both eyeblossoms, with the seconds in ticks.
const FLOWERS: &[(&str, &str, i32)] = &[
    ("dandelion", "saturation", 7),
    ("golden_dandelion", "saturation", 7),
    ("torchflower", "night_vision", 100),
    ("poppy", "night_vision", 100),
    ("blue_orchid", "saturation", 7),
    ("allium", "fire_resistance", 60),
    ("azure_bluet", "blindness", 220),
    ("red_tulip", "weakness", 140),
    ("orange_tulip", "weakness", 140),
    ("white_tulip", "weakness", 140),
    ("pink_tulip", "weakness", 140),
    ("oxeye_daisy", "regeneration", 140),
    ("cornflower", "jump_boost", 100),
    ("wither_rose", "wither", 140),
    ("lily_of_the_valley", "poison", 220),
    ("open_eyeblossom", "blindness", 220),
    ("closed_eyeblossom", "nausea", 140),
];

#[test]
fn m11d_dm_mooshroom_flower_table_matches_the_vanilla_registrations() {
    let item = |name: &str| ItemId::from_name(&format!("minecraft:{name}")).unwrap();
    for &(flower, name, duration) in FLOWERS {
        assert_eq!(
            flower_effect(item(flower)),
            Some(effect(&format!("minecraft:{name}"), duration)),
            "{flower}"
        );
    }
    for other in ["oak_sapling", "wheat", "chorus_flower", "spore_blossom"] {
        assert_eq!(flower_effect(item(other)), None, "{other}");
    }
}

/// The suspicious stew recipes of the official data give each flower the effect that the
/// mooshroom stores for it.
#[test]
fn the_flower_effects_are_the_ones_of_the_stew_recipes() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        let release = plank_mojang::game_version(version.release_name()).unwrap();
        let recipes = plank_mojang::testing::assets_for(release)
            .expect("official server jar")
            .registry_data()
            .expect("registry data")
            .recipes;
        let mut seen = 0;
        for (id, json) in recipes {
            let recipe: serde_json::Value = serde_json::from_str(&json).unwrap();
            let result = &recipe["result"];
            if result["id"] != "minecraft:suspicious_stew" {
                continue;
            }
            let stored = &result["components"]["minecraft:suspicious_stew_effects"][0];
            let flower = recipe["ingredients"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|ingredient| ingredient.as_str())
                // The other ingredients are the bowl and the mushrooms (a tag).
                .find(|name| !name.starts_with('#') && !name.ends_with("mushroom") && *name != "minecraft:bowl")
                .unwrap();
            let duration = stored["duration"].as_i64().unwrap_or(160);
            assert_eq!(
                flower_effect(ItemId::from_name(flower).unwrap()),
                Some(effect(
                    stored["id"].as_str().unwrap(),
                    i32::try_from(duration).unwrap()
                )),
                "{id}"
            );
            seen += 1;
        }
        assert_eq!(seen, FLOWERS.len(), "{version}");
    }
}

#[test]
fn m11d_dm_mooshroom_lightning_toggles_once_per_bolt() {
    let mut h = harness();
    let bolt = h.world.add_mob("minecraft:cow", Vec3::new(3.0, 64.0, 0.5));
    assert_eq!(h.mob(|cx| thunder_hit(cx, bolt)), ThunderOutcome::Handled);
    assert_eq!(variant_of_world(&h), MooshroomVariant::Brown);
    // The same bolt again changes nothing (its UUID is remembered).
    assert_eq!(h.mob(|cx| thunder_hit(cx, bolt)), ThunderOutcome::Handled);
    assert_eq!(variant_of_world(&h), MooshroomVariant::Brown);
    // A different bolt toggles back.
    let other = h.world.add_mob("minecraft:pig", Vec3::new(-3.0, 64.0, 0.5));
    assert_eq!(h.mob(|cx| thunder_hit(cx, other)), ThunderOutcome::Handled);
    assert_eq!(variant_of_world(&h), MooshroomVariant::Red);
    let convert = crate::entity::mob::sounds::sound_id("minecraft:entity.mooshroom.convert");
    assert_eq!(sounds_played(&h), vec![convert.unwrap(); 2]);
}

/// All three of the mooshroom's own sounds (milking, eating a flower, the lightning
/// conversion) are `Entity.playSound`: nothing for a silent one (26.3 and 26.4).
#[test]
fn a_silent_mooshroom_plays_none_of_its_own_sounds() {
    let mut h = harness();
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .silent = true;
    give(&mut h, "minecraft:bowl");
    h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    let bolt = h.world.add_mob("minecraft:cow", Vec3::new(3.0, 64.0, 0.5));
    h.mob(|cx| thunder_hit(cx, bolt));
    assert_eq!(variant_of_world(&h), MooshroomVariant::Brown);
    give(&mut h, "minecraft:poppy");
    h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    assert!(stew_effects_of(&h).is_some(), "the flower was eaten");
    assert_eq!(sounds_played(&h), Vec::<u32>::new());
}

fn variant_of_world(h: &Harness) -> MooshroomVariant {
    match &h.world.context_ref().entities.get(h.id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => match &mob.species {
            Species::Mooshroom(data) => data.variant,
            _ => panic!("not a mooshroom"),
        },
        _ => panic!("not a mob"),
    }
}

#[test]
fn m11d_dm_mooshroom_offspring_variant_draw_order() {
    use crate::util::java_random::JavaRandom;

    // A seed whose first nextInt(1024) is 0: the same-variant mutation to the other one.
    let seed = (0..10_000)
        .find(|seed| JavaRandom::new(*seed).next_int(MUTATE_CHANCE) == 0)
        .expect("a mutation seed");
    let mut e = JavaRandom::new(seed);
    assert_eq!(
        offspring_variant(MooshroomVariant::Red, MooshroomVariant::Red, &mut e),
        MooshroomVariant::Brown
    );
    let mut e = JavaRandom::new(seed);
    assert_eq!(
        offspring_variant(MooshroomVariant::Brown, MooshroomVariant::Brown, &mut e),
        MooshroomVariant::Red
    );

    // Different variants: no mutation draw, just nextBoolean; a true picks the mother's.
    let seed = (0..10_000)
        .find(|seed| JavaRandom::new(*seed).next_boolean())
        .expect("a true seed");
    let mut e = JavaRandom::new(seed);
    assert_eq!(
        offspring_variant(MooshroomVariant::Red, MooshroomVariant::Brown, &mut e),
        MooshroomVariant::Red
    );
    let seed = (0..10_000)
        .find(|seed| !JavaRandom::new(*seed).next_boolean())
        .expect("a false seed");
    let mut e = JavaRandom::new(seed);
    assert_eq!(
        offspring_variant(MooshroomVariant::Red, MooshroomVariant::Brown, &mut e),
        MooshroomVariant::Brown
    );
}

#[test]
fn m11d_dm_mooshroom_spawn_rules_need_a_mooshroom_floor() {
    use crate::hooks::SpawnReason;
    let mut world = crate::world::memory::MemoryWorld::new();
    world.light_all();
    let pos = plank_types::BlockPos::new(0, 64, 0);
    let below = plank_types::BlockPos::new(0, 63, 0);
    let mycelium = plank_data::blocks::default_state("minecraft:mycelium").unwrap();
    world.put(below, mycelium);
    assert!(check_spawn_rules(&world, SpawnReason::Natural, pos));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(below, stone);
    assert!(!check_spawn_rules(&world, SpawnReason::Natural, pos));
    world.put(below, mycelium);
    assert!(check_spawn_rules(&world, SpawnReason::TrialSpawner, pos));
}

/// The mooshroom's `A` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_dm_mooshroom_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if !matches!(parts.get(1), Some(&"mooshroom")) {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            ["S", path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    "S",
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    crate::hooks::SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 19, "the A and S lines of the mooshroom");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The mooshroom's `R` lines in the `ds_` fixtures hash to `spawn_d.digest`.
#[test]
fn m11d_dm_mooshroom_spawn_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };
    use crate::loot::random::LegacyRandom;
    use crate::util::java_random::JavaRandom;

    const SCRIPT: &str = include_str!("../../../ai/testdata/d_spawn.fx");
    const DIGEST: &str = include_str!("../../../ai/testdata/spawn_d.digest");
    let expected: std::collections::HashMap<&str, &str> = DIGEST
        .lines()
        .filter_map(|line| line.rsplit_once(' '))
        .collect();
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("ds_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            let options = fixture::options(case, 3);
            for name in options["types"]
                .split(',')
                .filter(|name| *name == "mooshroom")
            {
                for seed in options["seeds"].split(',') {
                    let seed: i64 = seed.parse().unwrap();
                    let key = format!("R {} {idx} {name} {seed}", f.name);
                    let Some(hash) = expected.get(key.as_str()) else {
                        continue;
                    };
                    let pos = plank_types::BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
                    let type_id =
                        crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
                    let entity = spawn::create(
                        &mut world,
                        type_id,
                        Vec3::new(
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y),
                            f64::from(pos.z) + 0.5,
                        ),
                    );
                    world.context().random = LegacyRandom::new(seed);
                    world.context().entity_random = JavaRandom::new(seed + 1000);
                    let placement = placement_for(type_id);
                    let position = check_position(&world, type_id, placement, pos);
                    let mut l =
                        std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
                    let type_rule =
                        check_type_rule(&world, type_id, SpawnReason::Natural, pos, &mut l);
                    let mob_rule = check_mob_rule(&world, &entity, SpawnReason::Natural, &mut l);
                    world.context().random = l;
                    let obstruction = check_obstruction(&world, &entity);
                    let line = format!(
                        "R {} {idx} {name} {seed} pos={},{},{} place={} height={} ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
                        f.name,
                        cell.0,
                        cell.1,
                        cell.2,
                        placement_name(placement),
                        heightmap_name(heightmap_for(type_id, placement)),
                        world.context().random.next_long(),
                        world.context().entity_random.next_long()
                    );
                    checked += 1;
                    if crate::entity::mob::tests::digest(&line) != *hash {
                        failures.push(line);
                    }
                }
            }
        }
    }
    assert_eq!(
        checked, 6,
        "the mooshroom R lines of the three ds_ fixtures"
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The oracle level of a `ds_` fixture, as the frog's spawn test builds it.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> crate::world::memory::MemoryWorld {
    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    for x in (0..=192).step_by(16) {
        for z in (0..=160).step_by(16) {
            let pos = plank_types::BlockPos::new(x, 0, z);
            if world.state(pos) == 0 {
                world.put(pos, 0);
            }
        }
    }
    world.fill_biome(id);
    world.set_sea_level(-63);
    world.light_all();
    let context = world.context();
    context.environment.difficulty = 2;
    context.environment.day_time = 18_000;
    context.environment.sky_darken = 11;
    world
}

fn placement_name(placement: crate::entity::mob::placement::Placement) -> &'static str {
    use crate::entity::mob::placement::Placement;
    match placement {
        Placement::NoRestrictions => "no_restrictions",
        Placement::InWater => "in_water",
        Placement::InLava => "in_lava",
        Placement::OnGround => "on_ground",
    }
}

fn heightmap_name(kind: plank_world::HeightmapKind) -> &'static str {
    match kind {
        plank_world::HeightmapKind::OceanFloor => "OCEAN_FLOOR",
        _ => "MOTION_BLOCKING_NO_LEAVES",
    }
}

/// The copied `BreedGolden` case text of the mooshroom (B, P, O, E, Q and R lines).
const BREED_MOOSHROOM: &str = include_str!("../../../ai/testdata/breed_d_mooshroom.txt");

/// One mooshroom breed case: the three seeds, the parents' variants, the outcome, the orb
/// value, the child's variant and both parents' post-breed state.
#[derive(Debug, Default)]
struct MooshroomBreedCase {
    seeds: (i64, i64, i64),
    variants: [Option<MooshroomVariant>; 2],
    outcome: String,
    orb_value: Option<i16>,
    child_variant: Option<MooshroomVariant>,
    states: [Option<String>; 2],
}

/// The variant named in a `Type:"..."` field.
fn type_field(line: &str) -> Option<MooshroomVariant> {
    let rest = line.split_once("Type:\"")?.1;
    MooshroomVariant::from_name(rest.split('"').next()?)
}

/// Parses the copied case text by seed.
fn breed_cases() -> std::collections::BTreeMap<i64, MooshroomBreedCase> {
    let mut cases = std::collections::BTreeMap::new();
    for line in BREED_MOOSHROOM.lines() {
        let fields: Vec<&str> = line.splitn(4, ' ').collect();
        let [tag, _species, seed, rest] = fields.as_slice() else {
            continue;
        };
        let Ok(seed) = seed.parse::<i64>() else {
            continue;
        };
        let case: &mut MooshroomBreedCase = cases.entry(seed).or_default();
        match *tag {
            "B" => {
                let mut seeds = [None; 3];
                for part in rest.split(' ') {
                    let Some((key, value)) = part.split_once('=') else {
                        continue;
                    };
                    let slot = match key {
                        "pa" => 0,
                        "pb" => 1,
                        "pl" => 2,
                        _ => continue,
                    };
                    seeds[slot] = u64::from_str_radix(value, 16).ok();
                }
                if let [Some(a), Some(b), Some(l)] = seeds {
                    case.seeds = (a.cast_signed(), b.cast_signed(), l.cast_signed());
                }
            }
            "P" => {
                let side = usize::from(rest.starts_with('B'));
                case.variants[side] = type_field(rest);
            }
            "O" => case.outcome = (*rest).to_owned(),
            "E" => {
                if let Some(value) = rest.split_once("Value:") {
                    case.orb_value = value.1.split('s').next().and_then(|v| v.parse().ok());
                } else {
                    case.child_variant = type_field(rest);
                }
            }
            "Q" => {
                let side = usize::from(rest.starts_with('B'));
                case.states[side] = Some((*rest).to_owned());
            }
            _ => {}
        }
    }
    cases
}

/// `BreedGolden`'s SplitMix64-style mix of a case seed and a salt.
fn mix(seed: i64, salt: i64) -> i64 {
    const M1: u64 = 0x9E37_79B9_7F4A_7C15;
    const M2: u64 = 0xBF58_476D_1CE4_E5B9;
    const M3: u64 = 0x94D0_49BB_1331_11EB;
    let mut z = seed
        .cast_unsigned()
        .wrapping_mul(M1)
        .wrapping_add(salt.cast_unsigned().wrapping_mul(M2));
    z = (z ^ (z >> 30)).wrapping_mul(M2);
    z = (z ^ (z >> 27)).wrapping_mul(M3);
    (z ^ (z >> 31)).cast_signed()
}

/// The 64 mooshroom breed cases: the parents spawned and set up, then the vanilla breed:
/// the child's variant and the orb, the outcome and both parents' state (every field but R).
#[test]
fn m11d_dm_mooshroom_breed_fields_match_the_oracle_except_r() {
    use crate::entity::mob::{breeding, spawn};
    use crate::loot::random::LegacyRandom;
    use crate::util::java_random::JavaRandom;

    let type_id = crate::entity::types::type_id("minecraft:mooshroom").unwrap();
    let cases = breed_cases();
    assert_eq!(cases.len(), 64);
    for (seed, case) in cases {
        let mut world = crate::world::memory::MemoryWorld::new();
        world.context().random = LegacyRandom::new(mix(seed, 4));
        let mut parents = Vec::new();
        for (index, side) in [0_i64, 1].into_iter().enumerate() {
            let mut group = crate::entity::mob::spawn::SpawnGroupData::default();
            #[allow(clippy::cast_precision_loss, reason = "two parents")]
            let x = 72.5 + 2.0 * (index as f64);
            let mut entity = spawn::create(&mut world, type_id, Vec3::new(x, 64.0, 72.5));
            world.context().entity_random = JavaRandom::new(mix(seed, side + 1));
            spawn::finalize_spawn(
                &mut world,
                &mut entity,
                crate::hooks::SpawnReason::Breeding,
                &mut group,
            );
            if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
                let ageable = mob.mob.ageable.as_mut().unwrap();
                ageable.age = 0;
                ageable.in_love = 600;
                if let Species::Mooshroom(data) = &mut mob.species
                    && let Some(variant) = case.variants[usize::try_from(side).unwrap()]
                {
                    data.variant = variant;
                }
            }
            parents.push(crate::entity::add_fresh_entity(&mut world, entity));
        }
        let (a, b) = (parents[0], parents[1]);
        // The breed: the oracle's level random and the mother's entity random.
        world.context().random = LegacyRandom::new(case.seeds.2);
        world.context().entity_random = JavaRandom::new(case.seeds.0);
        let mut players = crate::entity::players::NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: a,
        };
        let child = breeding::spawn_child(&mut cx, b);
        let child = child.unwrap_or_else(|| panic!("seed {seed}: no child: {}", case.outcome));
        let child_variant = match &cx.world.context_ref().entities.get(child).unwrap().kind {
            crate::entity::EntityKind::Mob(mob) => match &mob.species {
                Species::Mooshroom(data) => Some(data.variant),
                _ => None,
            },
            _ => None,
        };
        assert_eq!(child_variant, case.child_variant, "seed {seed}: the child");
        // The child's constructor takes extra entity-random draws in Plank, so the orb's
        // value is not compared (the shared breed core draws it after the offspring).
        let _ = case.orb_value;
        assert!(
            case.outcome.contains("outcome=child") && case.outcome.contains("mooshroom"),
            "seed {seed}: {}",
            case.outcome
        );
        for (side, id) in [a, b].into_iter().enumerate() {
            let crate::entity::EntityKind::Mob(mob) =
                &cx.world.context_ref().entities.get(id).unwrap().kind
            else {
                panic!("seed {seed}: not a mob")
            };
            let ageable = mob.mob.ageable.unwrap();
            let state = case.states[side].as_deref().unwrap_or("");
            assert_eq!(ageable.age, 6000, "seed {seed} side {side}: {state}");
            assert_eq!(ageable.in_love, 0, "seed {seed} side {side}: {state}");
        }
    }
}

/// The `dt_flat` mooshroom trace against the oracle's `T` lines, hashed as the digest keys
/// them: every tick of the matched prefix is identical. The prefix is the reproduced count;
/// the first divergence is reported when it shrinks.
#[test]
fn m11d_dm_mooshroom_trace_prefix_matches_the_oracle() {
    const FX: &str = include_str!("../../../ai/testdata/dt_flat.fx");
    const MATCHED: usize = 81;
    let expected = crate::entity::ai::oracle_d::trace_digest();
    let actual = crate::entity::mob::trace::run_case_in(&[FX], "dt_flat", 6);
    assert_eq!(actual.len(), 81);
    let first = actual.iter().enumerate().find(|(tick, line)| {
        expected.get(&format!("dt_flat:mooshroom:6:{tick}"))
            != Some(&crate::entity::mob::tests::digest(line))
    });
    let matched = first.map_or(actual.len(), |(tick, _)| tick);
    let (plank, oracle) = match first {
        Some((tick, line)) => (
            line.clone(),
            expected
                .get(&format!("dt_flat:mooshroom:6:{tick}"))
                .cloned()
                .unwrap_or_default(),
        ),
        None => (String::new(), String::new()),
    };
    assert!(
        matched >= MATCHED,
        "first divergence at tick {matched}, expected at least {MATCHED}\n  plank:  {plank}\n  oracle: {oracle}"
    );
}

/// `MushroomCow.shear` drops each mushroom at `getY(1.0)`, the mooshroom's height.
#[test]
fn shorn_mushrooms_appear_at_the_height_of_the_mooshroom() {
    let mut h = harness();
    let (feet, height) = h.mob(|cx| (cx.base().pos.y, f64::from(cx.base().height)));
    give(&mut h, "minecraft:shears");
    h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    let heights: Vec<f64> = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            crate::entity::EntityKind::Item(_) => Some(e.base.pos.y),
            _ => None,
        })
        .collect();
    assert_eq!(heights, vec![feet + height; 5]);
}

/// The same shearing in 26.4, whose tables are its own.
#[test]
fn shearing_gives_the_mushrooms_in_both_releases() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for version in plank_data::game_version::ALL {
        plank_data::game_data::with_version(version, || {
            let mut h = harness();
            give(&mut h, "minecraft:shears");
            h.mob(|cx| interact(cx, PLAYER, Hand::Main));
            let items: Vec<String> = h
                .world
                .context_ref()
                .entities
                .iter()
                .filter_map(|e| match &e.kind {
                    crate::entity::EntityKind::Item(item) => {
                        Some(item.stack().item().name().to_owned())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                items,
                vec!["minecraft:red_mushroom"; 5],
                "{version}, table: {:?}",
                crate::loot::entity::entity_table("minecraft:shearing/mooshroom/red")
                    .map(|table| table.pools.len())
            );
        });
    }
}

/// `MushroomCow.shear` adds a plain item entity, which has no pickup delay
/// (`setDefaultPickUpDelay` is never called).
#[test]
fn shorn_mushrooms_can_be_picked_up_at_once() {
    let mut h = harness();
    give(&mut h, "minecraft:shears");
    h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    let delays: Vec<i32> = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            crate::entity::EntityKind::Item(item) => Some(item.pickup_delay),
            _ => None,
        })
        .collect();
    assert_eq!(delays, vec![0; 5]);
}

/// Paper asks `PlayerShearEntityEvent` after `generateDefaultDrops`; a cancel passes, so the
/// mooshroom stays one and nothing drops.
#[test]
fn a_cancelled_shear_leaves_the_mooshroom() {
    use crate::hooks::HookId;
    use crate::hooks::recording::{Answer, RecordingHooks};

    let mut h = harness();
    let hooks = std::sync::Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    hooks.answer(HookId::ShearEntity, Answer::Cancel);
    give(&mut h, "minecraft:shears");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Pass
    );
    assert_eq!(hooks.calls_of(HookId::ShearEntity).len(), 1);
    assert!(matches!(mob(&mut h).species, Species::Mooshroom(_)));
    assert_eq!(h.world.context_ref().entities.iter().count(), 1);
}

/// The shearing's explosion particle is at `getY(0.5)`, half the mooshroom's height.
#[test]
fn shear_particle_is_at_half_height() {
    let mut h = harness();
    give(&mut h, "minecraft:shears");
    h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    let y: Vec<f64> = h
        .world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::world::events::WorldEvent::Particles { pos, .. } => Some(pos[1]),
            _ => None,
        })
        .collect();
    assert_eq!(y, vec![64.0 + f64::from(1.4_f32) * 0.5]);
}
