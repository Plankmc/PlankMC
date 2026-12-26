//! CT's cat tests: the record codec, the synched values, taming, collar, sitting, the oracle
//! lines and the phantom scare.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::*;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::mob::tests::{a_line, digest};
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::TargetReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;
/// The committed M11d mob data digest.
const MOBDATA_D: &str = include_str!("../../../ai/testdata/mobdata_d.digest");

fn harness() -> Harness {
    Harness::new("minecraft:cat", Vec3::new(0.5, 64.0, 0.5))
}

fn give(h: &mut Harness, item: &str) {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = plank_items::ItemId::from_name(item).unwrap();
    h.world.set_players(vec![facts]);
}

fn mob(h: &mut Harness) -> &mut crate::entity::mob::Mob {
    match &mut h.world.context().entities.get_mut(h.id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn cat_data(h: &mut Harness) -> CatData {
    match &mob(h).species {
        Species::Cat(data) => data.clone(),
        _ => unreachable!(),
    }
}

fn edit(h: &mut Harness, f: impl FnOnce(&mut CatData)) {
    if let Species::Cat(data) = &mut mob(h).species {
        f(data);
    }
}

#[test]
fn m11d_ct_cat_nbt_round_trips_the_vanilla_keys() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let nbt = Compound::new()
        .with("Owner", Tag::IntArray(vec![1, 2, 3, 4]))
        .with("Sitting", true)
        .with("variant", "minecraft:british_shorthair")
        .with("sound_variant", "minecraft:royal")
        .with("CollarColor", Tag::Byte(5));
    let mut data = CatData::default();
    data.load(&nbt);
    assert_eq!(
        data.tame.owner,
        Some(u128::from(1u32) << 96 | 2 << 64 | 3 << 32 | 4)
    );
    assert!(data.tame.tame);
    assert!(data.tame.sitting);
    assert!(data.in_sitting_pose, "the pose follows the ordered flag");
    assert_eq!(data.variant, "minecraft:british_shorthair");
    assert_eq!(data.sound_variant, "minecraft:royal");
    assert_eq!(data.collar_color, 5);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out, nbt);
}

#[test]
fn m11d_ct_cat_nbt_keeps_unknown_variants_and_defaults() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let nbt = Compound::new()
        .with("variant", "minecraft:no_such_cat")
        .with("sound_variant", "minecraft:no_such_sound");
    let mut data = CatData::default();
    data.load(&nbt);
    assert_eq!(data.variant, DEFAULT_VARIANT);
    assert_eq!(data.sound_variant, DEFAULT_SOUND_VARIANT);
    assert_eq!(data.collar_color, DEFAULT_COLLAR_COLOR);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.string("variant"), Some(DEFAULT_VARIANT));
    assert_eq!(
        out.boolean("Sitting"),
        Some(false),
        "Sitting is always written"
    );
    assert_eq!(out.get("Owner"), None);
}

#[test]
fn m11d_ct_cat_syncs_its_metadata() {
    let h = harness();
    let type_id = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .type_id;
    let mut data = CatData::default();
    let mut synched = crate::entity::data::SynchedData::default();
    sync_data(type_id, &data, &mut synched);
    assert_eq!(synched.get(index(type_id, "DATA_FLAGS_ID").unwrap()), None);
    assert_eq!(
        synched.get(index(type_id, "DATA_OWNERUUID_ID").unwrap()),
        None
    );
    assert_eq!(
        synched.get(index(type_id, "DATA_VARIANT_ID").unwrap()),
        None
    );
    assert_eq!(
        synched.get(index(type_id, "DATA_SOUND_VARIANT_ID").unwrap()),
        None
    );
    assert_eq!(
        synched.get(index(type_id, "DATA_COLLAR_COLOR").unwrap()),
        None,
        "red is the definition"
    );

    data.tame.owner = Some(7);
    data.tame.tame = true;
    data.in_sitting_pose = true;
    data.variant = "minecraft:white";
    data.sound_variant = "minecraft:royal";
    data.collar_color = 3;
    data.lying = true;
    sync_data(type_id, &data, &mut synched);
    assert_eq!(
        synched.get(index(type_id, "DATA_FLAGS_ID").unwrap()),
        Some(&DataValue::Byte(5))
    );
    let mut owner = vec![1u8];
    owner.extend_from_slice(&7u128.to_be_bytes());
    assert_eq!(
        synched.get(index(type_id, "DATA_OWNERUUID_ID").unwrap()),
        Some(&DataValue::Encoded(owner))
    );
    assert_eq!(
        synched.get(index(type_id, "DATA_VARIANT_ID").unwrap()),
        Some(&DataValue::Encoded(vec![10])),
        "white is the eleventh entry"
    );
    assert_eq!(
        synched.get(index(type_id, "DATA_SOUND_VARIANT_ID").unwrap()),
        Some(&DataValue::Encoded(vec![1]))
    );
    assert_eq!(
        synched.get(index(type_id, "DATA_COLLAR_COLOR").unwrap()),
        Some(&DataValue::Int(3))
    );
    assert_eq!(
        synched.get(index(type_id, "IS_LYING").unwrap()),
        Some(&DataValue::Boolean(true))
    );
}

/// A seed whose first `nextInt(3)` is `wanted`.
fn seed_for(wanted: bool) -> i64 {
    (0..1000)
        .find(|seed| (JavaRandom::new(*seed).next_int(3) == 0) == wanted)
        .unwrap()
}

#[test]
fn m11d_ct_cat_taming_is_one_in_three() {
    let mut h = harness();
    give(&mut h, "minecraft:cod");
    h.world.context().entity_random = JavaRandom::new(seed_for(true));
    let result = h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    let data = cat_data(&mut h);
    assert!(data.tame.tame);
    assert_eq!(data.tame.owner, Some(u128::from(PLAYER.cast_unsigned())));
    assert!(data.tame.sitting, "a newly tamed cat is ordered to sit");
    assert!(mob(&mut h).mob.persistence_required);
    assert!(
        h.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(
                event,
                crate::entity::events::EntityEvent::EntityEvent { id, event: 7 } if *id == h.id
            ))
    );

    let mut h = harness();
    give(&mut h, "minecraft:cod");
    h.world.context().entity_random = JavaRandom::new(seed_for(false));
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Server)
    );
    assert!(
        !cat_data(&mut h).tame.tame,
        "the failed roll leaves it wild"
    );
}

#[test]
fn m11d_ct_cat_collar_and_sitting_of_an_owned_cat() {
    let mut h = harness();
    edit(&mut h, |data| {
        data.tame.owner = Some(u128::from(PLAYER.cast_unsigned()));
        data.tame.tame = true;
    });
    give(&mut h, "minecraft:lime_dye");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client)
    );
    assert_eq!(cat_data(&mut h).collar_color, 5, "lime");
    assert!(dye_sounds(&h.world).is_empty(), "26.3 has no dye sound");

    // An empty hand then toggles the ordered sit.
    h.world.set_players(vec![PlayerFacts::standing(
        PLAYER,
        Vec3::new(2.5, 64.0, 0.5),
    )]);
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client)
    );
    assert!(cat_data(&mut h).tame.sitting);
    assert!(!cat_data(&mut h).in_sitting_pose, "a click sets no pose");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client)
    );
    assert!(!cat_data(&mut h).tame.sitting);

    // A full-health owned cat on its breeding cooldown, clicked with cod: the toggle
    // answers without using the item, so the hand keeps the cod.
    edit(&mut h, |data| {
        data.tame.owner = Some(u128::from(PLAYER.cast_unsigned()));
        data.tame.tame = true;
    });
    if let Some(ageable) = &mut mob(&mut h).mob.ageable {
        ageable.age = 6000;
    }
    give(&mut h, "minecraft:cod");
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Client),
        "the toggle does not use the cod"
    );
    assert!(cat_data(&mut h).tame.sitting, "the sit toggle ran");
}

/// A leashed cat looks for a place for its morning gift around the holder, not itself.
#[test]
fn the_morning_gift_of_a_leashed_cat_starts_at_the_holder() {
    let mut h = Harness::new("minecraft:cat", Vec3::new(0.5, 64.0, 0.5));
    let floor = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    for x in -8..40 {
        for z in -8..9 {
            h.world.put(plank_types::BlockPos::new(x, 61, z), floor);
        }
    }
    let holder = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(30.5, 64.0, 0.5));
    let id = h.id;
    assert!(crate::entity::mob::leash::set_leashed_to(
        &mut h.world,
        id,
        crate::entity::EntityRef::Stored(holder),
    ));
    h.mob(give_morning_gift);
    let x = h.world.context_ref().entities.get(id).unwrap().base.pos.x;
    assert!((x - 30.5).abs() <= 6.0, "{x}");
}

/// The `except` of every dye-use sound event queued in `world`.
fn dye_sounds(world: &crate::world::memory::MemoryWorld) -> Vec<Option<i32>> {
    let dye = crate::entity::mob::sounds::sound_id("minecraft:item.dye.use").unwrap();
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::Sound { sound, except, .. } if *sound == dye => {
                Some(*except)
            }
            _ => None,
        })
        .collect()
}

/// 26.4 plays `item.dye.use` when a collar is dyed, heard by everyone; 26.3 is silent.
#[test]
fn mv_b2_cat_collar_dye_plays_the_sound_in_26_4() {
    let mut h = harness();
    edit(&mut h, |data| {
        data.tame.owner = Some(u128::from(PLAYER.cast_unsigned()));
        data.tame.tame = true;
    });
    give(&mut h, "minecraft:lime_dye");
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        assert_eq!(
            h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
            InteractionResult::Success(SwingSource::Client)
        );
    });
    assert_eq!(dye_sounds(&h.world), vec![None]);
}

/// One breeding-feeding case: an owned cat at full health fed cod in love (adult) or ages
/// up (kitten), playing its sound variant's eat sound once at volume and pitch 1 with no
/// entity-random draws; a silent cat plays nothing.
fn breeding_eat_case(baby: bool, royal: bool, silent: bool, expected: Option<&str>) {
    use crate::entity::events::EntityEvent;
    use crate::util::java_random::JavaRandom as Seed;

    let mut h = harness();
    edit(&mut h, |data| {
        data.tame.owner = Some(u128::from(PLAYER.cast_unsigned()));
        data.tame.tame = true;
        if royal {
            data.sound_variant = "minecraft:royal";
        }
    });
    {
        let record = mob(&mut h);
        record.living.health = record.living.max_health();
        if baby {
            record.mob.ageable.as_mut().unwrap().age = -24000;
        }
    }
    if silent {
        h.world
            .context()
            .entities
            .get_mut(h.id)
            .unwrap()
            .base
            .silent = true;
    }
    give(&mut h, "minecraft:cod");
    h.world.context().entity_random = Seed::new(11);
    let result = h.mob(|cx| interact(cx, PLAYER, Hand::Main));
    assert_eq!(
        result,
        if baby {
            InteractionResult::Success(SwingSource::Client)
        } else {
            InteractionResult::Success(SwingSource::Server)
        },
        "baby={baby} royal={royal} silent={silent}"
    );
    if !baby && !silent {
        assert!(
            mob(&mut h)
                .mob
                .ageable
                .is_some_and(|ageable| ageable.in_love > 0),
            "an adult fed for breeding falls in love"
        );
    }
    let played: Vec<_> = h.world.context_ref().events.entities.events().to_vec();
    let sounds: Vec<(u32, f32, f32)> = played
        .iter()
        .filter_map(|event| match event {
            EntityEvent::Sound {
                sound,
                volume,
                pitch,
                ..
            } => Some((*sound, *volume, *pitch)),
            _ => None,
        })
        .collect();
    let expected_sounds: Vec<(u32, f32, f32)> = expected
        .iter()
        .map(|name| {
            (
                crate::entity::mob::sounds::sound_id(name).unwrap(),
                1.0,
                1.0,
            )
        })
        .collect();
    assert_eq!(
        sounds, expected_sounds,
        "baby={baby} royal={royal} silent={silent}: {played:?}"
    );
    let mut reference = Seed::new(11);
    assert_eq!(
        h.world.context().entity_random.next_long(),
        reference.next_long(),
        "the eat sound draws no entity random"
    );
}

/// Feeding an owned cat for breeding plays the cat's eat sound (its sound variant's, a
/// kitten's own) at volume and pitch 1.
#[test]
fn breeding_feeding_plays_the_eat_sound() {
    breeding_eat_case(false, false, false, Some("minecraft:entity.cat.eat"));
    breeding_eat_case(false, true, false, Some("minecraft:entity.cat_royal.eat"));
    breeding_eat_case(true, false, false, Some("minecraft:entity.baby_cat.eat"));
    breeding_eat_case(false, false, true, None);
}

#[test]
fn m11d_ct_cat_sound_variants() {
    let mut h = harness();
    let id = |name: &str| crate::entity::mob::sounds::sound_id(name);
    assert_eq!(
        sounds(mob(&mut h), 0).ambient,
        id("minecraft:entity.cat.stray_ambient")
    );
    edit(&mut h, |data| {
        data.tame.tame = true;
        data.sound_variant = "minecraft:royal";
    });
    assert_eq!(
        sounds(mob(&mut h), 0).ambient,
        id("minecraft:entity.cat_royal.ambient")
    );
    assert_eq!(
        sounds(mob(&mut h), 0).hurt,
        id("minecraft:entity.cat_royal.hurt")
    );
}

/// The `S` line of `path` in an oracle world with the full moon's brightness: the M11d
/// oracle ran a fresh level at day 18000, where the cat variant pick sees all eleven
/// priority-0 entries (the moon selector of `all_black` included).
fn s_line_moon(path: &str, difficulty: (&str, i32), seed: i64) -> String {
    use crate::entity::mob::tests::{
        canon_compound, hex_f32, oracle_mob, oracle_world, vanilla_save,
    };
    use crate::world::difficulty::DifficultyInstance;

    let mut world = oracle_world(difficulty.1);
    world.context().environment.moon_brightness = 1.0;
    let mut entity = oracle_mob(&mut world, path);
    world.context().random = crate::loot::random::LegacyRandom::new(seed);
    world.context().entity_random = JavaRandom::new(seed + 1000);
    let local = DifficultyInstance::at(&world, plank_types::BlockPos::new(64, 64, 64));
    crate::entity::mob::spawn::finalize_with(
        &mut world,
        &mut entity,
        crate::hooks::SpawnReason::Natural,
        &mut crate::entity::mob::spawn::SpawnGroupData::default(),
        local,
    );
    let lr = world.context().random.next_long();
    let mr = world.context().entity_random.next_long();
    format!(
        "S {path} {} {seed} eff={} lr={:x} mr={:x} nbt={}",
        difficulty.0,
        hex_f32(local.effective_difficulty()),
        lr,
        mr,
        canon_compound(&vanilla_save(&entity))
    )
}

#[test]
fn m11d_ct_cat_oracle_lines_match() {
    let entries: Vec<(&str, &str)> = MOBDATA_D
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.rsplit_once(' '))
        .filter(|(key, _)| {
            *key == "A cat"
                || key.starts_with("S cat ")
                || *key == "A ocelot"
                || key.starts_with("S ocelot ")
        })
        .collect();
    assert_eq!(entries.len(), 1 + 18 + 1 + 18, "one A and 18 S per kind");
    let mut failures = Vec::new();
    for (key, expected) in entries {
        let parts: Vec<&str> = key.split(' ').collect();
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            ["S", path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                s_line_moon(path, (difficulty, level), seed.parse().unwrap())
            }
            _ => continue,
        };
        if digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The pose metadata of the harness's cat.
fn pose(h: &mut Harness) -> Option<DataValue> {
    let type_id = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .type_id;
    let slot = index(type_id, "DATA_POSE").unwrap();
    h.world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .data
        .get(slot)
        .cloned()
}

/// Whether the harness's cat has the sprint shared flag.
fn sprinting(h: &mut Harness) -> bool {
    let type_id = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .type_id;
    let slot = index(type_id, "DATA_SHARED_FLAGS_ID").unwrap();
    matches!(
        h.world
            .context_ref()
            .entities
            .get(h.id)
            .unwrap()
            .base
            .data
            .get(slot),
        Some(DataValue::Byte(flags)) if *flags & 8 != 0
    )
}

#[test]
fn m11d_ct_cat_pose_and_sprint_follow_the_move_speed() {
    let mut h = harness();
    h.moves.set_wanted_position(0.0, 0.0, 0.0, 0.6);
    h.run(custom_server_ai_step);
    assert_eq!(pose(&mut h), Some(DataValue::Int(POSE_CROUCHING)));
    assert!(!sprinting(&mut h));
    h.moves.set_wanted_position(0.0, 0.0, 0.0, 1.33);
    h.run(custom_server_ai_step);
    // Standing is the default: the slot holds nothing.
    assert_eq!(pose(&mut h), None);
    assert!(sprinting(&mut h));
    h.moves.set_wanted_position(0.0, 0.0, 0.0, 1.0);
    h.run(custom_server_ai_step);
    // Standing is the default: the slot holds nothing.
    assert_eq!(pose(&mut h), None);
    assert!(!sprinting(&mut h));
}

#[test]
fn m11d_ct_cat_without_a_wanted_position_stands_and_stops_sprinting() {
    let mut h = harness();
    h.moves.set_wanted_position(0.0, 0.0, 0.0, 1.33);
    h.run(custom_server_ai_step);
    assert!(sprinting(&mut h), "the sprint case first");
    h.moves.set_wait();
    h.run(custom_server_ai_step);
    // Standing is the default: the slot holds nothing.
    assert_eq!(pose(&mut h), None);
    assert!(
        !sprinting(&mut h),
        "no wanted position: the standing default"
    );
}

#[test]
fn m11d_ct_cat_and_ocelot_despawn_after_2400_ticks() {
    use crate::entity::mob::kinds;
    use crate::entity::types::type_id;

    let cat = Species::for_type(type_id("minecraft:cat").unwrap());
    assert_eq!(kinds::remove_when_far_away(&cat, false, 2400), Some(false));
    assert_eq!(kinds::remove_when_far_away(&cat, false, 2401), Some(true));
    let mut tamed = cat.clone();
    if let Species::Cat(data) = &mut tamed {
        data.tame.tame = true;
    }
    assert_eq!(
        kinds::remove_when_far_away(&tamed, false, 99_999),
        Some(false)
    );

    let ocelot = Species::for_type(type_id("minecraft:ocelot").unwrap());
    assert_eq!(
        kinds::remove_when_far_away(&ocelot, false, 2401),
        Some(true)
    );
    let mut trusting = ocelot.clone();
    if let Species::Ocelot(data) = &mut trusting {
        data.trusting = true;
    }
    assert_eq!(
        kinds::remove_when_far_away(&trusting, false, 99_999),
        Some(false)
    );
}

/// The semantic half of `breed.digest`'s `cat:<seed>` cases: the kitten takes one parent's
/// variant, the mixed collar and the first parent's owner. The exact case text cannot match:
/// its `R` line fingerprints both parents' entity randoms after the breed, and Plank's child
/// construction draws the child's UUID and yaw from the shared `E` (design D5) where vanilla's
/// child constructor draws from its own `RandomSource`.
#[test]
fn m11d_ct_cat_breed_takes_a_parent_variant_the_mixed_collar_and_the_owner() {
    use crate::entity::mob::breeding;
    use crate::entity::players::NoPlayers;
    use crate::world::memory::MemoryWorld;

    let mut world = MemoryWorld::new();
    let a = world.add_mob("minecraft:cat", Vec3::new(0.5, 64.0, 0.5));
    let b = world.add_mob("minecraft:cat", Vec3::new(2.5, 64.0, 0.5));
    for (id, variant, collar, owner) in [
        (a, "minecraft:british_shorthair", 2u8, 7u128),
        (b, "minecraft:siamese", 3, 8),
    ] {
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            unreachable!()
        };
        let Species::Cat(data) = &mut mob.species else {
            unreachable!()
        };
        data.variant = variant;
        data.collar_color = collar;
        data.tame.owner = Some(owner);
        data.tame.tame = true;
        mob.mob.ageable.as_mut().unwrap().in_love = 600;
    }
    let mut expected = world.context().random.clone();
    let expected_collar = sheep::mixed_color(2, 3, &mut expected);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: a,
    };
    let child = breeding::spawn_child(&mut cx, b).unwrap();
    let child = cx.world.context_ref().entities.get(child).unwrap();
    let EntityKind::Mob(child) = &child.kind else {
        unreachable!()
    };
    let Species::Cat(data) = &child.species else {
        unreachable!()
    };
    assert!(data.variant == "minecraft:british_shorthair" || data.variant == "minecraft:siamese");
    assert_eq!(data.collar_color, expected_collar);
    assert_eq!(data.tame.owner, Some(7), "the first parent's owner");
    assert!(data.tame.tame);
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

/// `(seed, the child's variant index, its collar, the first parent tame, the level random's
/// next long)`: the oracle's fields of `breed.digest`'s `cat:<seed>` cases except the `R`
/// line's `ar`/`br` (they shift by design: the child constructor draws from the shared `E`,
/// design D5, while the official jar's child uses its own random; the experience orb's
/// `Value` is drawn after those same shifted draws, so it shifts too). `lr` is checked: only
/// the collar mix draws from the level random.
#[allow(
    clippy::unreadable_literal,
    reason = "the oracle's hex fingerprints, kept as the oracle prints them"
)]
const CAT_BREED: [(i64, usize, u8, bool, u64); 64] = [
    (0, 6, 0, true, 0xb1df63375e46e37a),
    (1, 1, 14, false, 0x8298c9f013e56eea),
    (2, 2, 3, true, 0x9317925f9e7295d3),
    (3, 3, 14, false, 0x5b0fe4705c57d105),
    (4, 4, 4, true, 0x6654b5a67223e092),
    (5, 5, 14, false, 0xdfc450320f69f79a),
    (6, 6, 7, true, 0x130e4f44b4e5f4ad),
    (7, 2, 14, false, 0x7c245cfeb7f32e80),
    (8, 3, 9, true, 0xf7dd41a3dc4ff1d6),
    (9, 4, 14, false, 0x4541c0675db9d731),
    (10, 10, 11, true, 0x55f3767f0b40e2ff),
    (11, 6, 14, false, 0x00e1fbe7da01b239),
    (12, 1, 12, true, 0x7b006303664b6525),
    (13, 2, 14, false, 0x533ca8757fc357c7),
    (14, 9, 14, true, 0x31d222a4cf673cfa),
    (15, 10, 14, false, 0xd09cb07486dd6479),
    (16, 5, 1, true, 0xff4fc629e3feb632),
    (17, 1, 14, false, 0x7cc854e295b45ec4),
    (18, 7, 3, true, 0x79dc7cc7fd5ed670),
    (19, 3, 14, false, 0x6e7fd760230306ab),
    (20, 4, 4, true, 0x8033d6cd476611a4),
    (21, 10, 14, false, 0xf87c36b6e8bdb84d),
    (22, 0, 7, true, 0x54d7f754c2290864),
    (23, 1, 14, false, 0xa30daeb290b18bf8),
    (24, 8, 8, true, 0x6823bffe7244d4ba),
    (25, 9, 14, false, 0x0d6a5b9b2a880f39),
    (26, 10, 11, true, 0x48b4688ba3f17699),
    (27, 0, 14, false, 0x912ff124ac75000c),
    (28, 1, 13, true, 0x70870573fa86c125),
    (29, 2, 14, false, 0xf8795771f642240d),
    (30, 8, 14, true, 0x53e09212b5ad25b4),
    (31, 9, 14, false, 0x6386fca617d62698),
    (32, 5, 0, true, 0x254edf95a66d1495),
    (33, 0, 14, false, 0xa0b9baf3e932c323),
    (34, 7, 3, true, 0xd48719cf53e693d3),
    (35, 8, 14, false, 0xd8f03ec01ef34a03),
    (36, 3, 4, true, 0x4a86689d4f17b1d9),
    (37, 4, 14, false, 0x0d6002e16986ae11),
    (38, 0, 6, true, 0x970f739c79cd6d35),
    (39, 1, 14, false, 0x90899b4fcb13a362),
    (40, 7, 9, true, 0x6fc0c326df68aa47),
    (41, 3, 14, false, 0x7c672bae7f85f62d),
    (42, 9, 10, true, 0x00919fe731990157),
    (43, 10, 14, false, 0x5b781d5fd3651a34),
    (44, 6, 12, true, 0xabed86315d4edbe2),
    (45, 1, 14, false, 0x01b6bbf7f3637940),
    (46, 8, 15, true, 0x09fe9925ffb19691),
    (47, 0, 14, false, 0x4d18547e837bb41d),
    (48, 1, 1, true, 0x6870c3b99945de5a),
    (49, 5, 14, false, 0xfb908e5d6facd854),
    (50, 3, 3, true, 0x65ee9f03109c1199),
    (51, 7, 14, false, 0xfebe387a5910d214),
    (52, 8, 5, true, 0x36ca0438b010f161),
    (53, 9, 14, false, 0x81c6796bf98975da),
    (54, 10, 7, true, 0x7dad9b502dbf941e),
    (55, 0, 14, false, 0x5265ec38a508bcfa),
    (56, 9, 9, true, 0x8750c10c40a9099d),
    (57, 2, 14, false, 0xd50a8f354e90681c),
    (58, 3, 10, true, 0x1831d687a8675b76),
    (59, 4, 14, false, 0x09f00abe38b4e613),
    (60, 2, 13, true, 0x41abacabacc931cd),
    (61, 3, 14, false, 0xdedb85029e9ccdba),
    (62, 4, 15, true, 0x1f44711c6b1382c4),
    (63, 8, 14, false, 0x325b3cc95e58af6d),
];

/// The oracle's child fields for all 64 cat breed seeds: the variant from `E.nextBoolean`,
/// the mixed collar from `L` (only for a tame first parent) and the owner it passes on.
#[test]
fn m11d_ct_cat_breed_fields_match_the_oracle() {
    use crate::entity::mob::breeding;
    use crate::entity::players::NoPlayers;
    use crate::world::memory::MemoryWorld;
    plank_mojang::testing::install_registries().expect("official server jar");

    let registry = plank_data::registry::synced_registry("minecraft:cat_variant").unwrap();
    for (seed, variant, collar, tame, expected_lr) in CAT_BREED {
        let mut world = MemoryWorld::new();
        let a = world.add_mob("minecraft:cat", Vec3::new(72.5, 64.0, 72.5));
        let b = world.add_mob("minecraft:cat", Vec3::new(74.5, 64.0, 72.5));
        for (id, first) in [(a, true), (b, false)] {
            let k = usize::try_from((seed + if first { 0 } else { 17 }).rem_euclid(64)).unwrap();
            let entity = world.context().entities.get_mut(id).unwrap();
            let EntityKind::Mob(mob) = &mut entity.kind else {
                unreachable!()
            };
            let Species::Cat(data) = &mut mob.species else {
                unreachable!()
            };
            data.variant = registry
                .entry(u32::try_from(k % registry.len()).unwrap())
                .unwrap();
            if tame {
                let owner = (0x43_4154_0000u128 + u128::try_from(seed).unwrap()) << 64
                    | if first { 0xC1 } else { 0xD2 };
                data.tame.owner = Some(owner);
                data.tame.tame = true;
                data.collar_color = u8::try_from(k % 16).unwrap();
            }
            mob.mob.ageable.as_mut().unwrap().in_love = 600;
        }
        world.context().random = LegacyRandom::new(mix(seed, 3));
        world.context().entity_random = JavaRandom::new(mix(seed, 1));
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: a,
        };
        let child = breeding::spawn_child(&mut cx, b).unwrap();
        let child = cx.world.context_ref().entities.get(child).unwrap();
        let EntityKind::Mob(child) = &child.kind else {
            unreachable!()
        };
        let Species::Cat(data) = &child.species else {
            unreachable!()
        };
        assert_eq!(
            data.variant,
            registry.entry(u32::try_from(variant).unwrap()).unwrap(),
            "seed {seed}"
        );
        assert_eq!(data.collar_color, collar, "seed {seed}");
        if tame {
            let owner = (0x43_4154_0000u128 + u128::try_from(seed).unwrap()) << 64 | 0xC1;
            assert_eq!(data.tame.owner, Some(owner), "seed {seed}");
            assert!(data.tame.tame, "seed {seed}");
        } else {
            assert_eq!(data.tame.owner, None, "seed {seed}");
        }
        let lr = cx
            .world
            .context_ref()
            .random
            .clone()
            .next_long()
            .cast_unsigned();
        assert_eq!(lr, expected_lr, "seed {seed}: the level random");
    }
}

#[test]
fn m11d_ct_phantom_is_scared_by_a_cat() {
    use super::super::phantom::{self, AttackPhase, PhantomGoal};

    let mut h = Harness::new("minecraft:phantom", Vec3::new(0.5, 64.0, 0.5));
    let cat = h.world.add_mob("minecraft:cat", Vec3::new(5.5, 64.0, 0.5));
    {
        let entity = h.world.context().entities.get_mut(h.id).unwrap();
        entity.base.tick_count = 21;
        let EntityKind::Mob(mob) = &mut entity.kind else {
            unreachable!()
        };
        if let Some(data) = phantom::data_mut(&mut mob.species) {
            data.phase = AttackPhase::Swoop;
        }
    }
    let mut goal = PhantomGoal::SweepAttack {
        is_scared_of_cat: false,
        cat_search_tick: 0,
    };
    let scared = h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(cat)), TargetReason::ClosestEntity);
        goal.can_continue(cx)
    });
    assert!(!scared, "a nearby cat ends the sweep");
    let hiss = crate::entity::mob::sounds::sound_id("minecraft:entity.cat.hiss").unwrap();
    assert!(
        h.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(
                event,
                crate::entity::events::EntityEvent::Sound { sound, .. } if *sound == hiss
            )),
        "the cat hissed"
    );
}

/// The prey each target goal of the mob finds over many interval draws.
fn hunted(h: &mut Harness) -> Vec<Option<crate::entity::EntityRef>> {
    use crate::entity::ai::goal::GoalKind;

    let entity = h.world.context().entities.get_mut(h.id).unwrap();
    let crate::entity::EntityKind::Mob(record) = &mut entity.kind else {
        panic!("a mob");
    };
    let ai = record.ai.take().unwrap();
    ai.targets
        .goals
        .iter()
        .map(|entry| {
            let mut goal = entry.goal.clone();
            if !(0..200).any(|_| h.run(|cx| goal.can_use(cx))) {
                return None;
            }
            match goal {
                GoalKind::NonTameRandomTarget(goal) => goal.inner.target,
                GoalKind::NearestAttackableTarget(goal) => goal.target,
                _ => None,
            }
        })
        .collect()
}

/// A level with the hunter and one `prey` three blocks away, a baby when `baby`, in water
/// when `wet`; returns the harness and the prey.
fn with_prey(prey: &str, baby: bool, wet: bool) -> (Harness, crate::entity::EntityRef) {
    let mut h = harness();
    let id = h.world.add_mob(prey, Vec3::new(3.5, 64.0, 0.5));
    if baby {
        crate::entity::mob::breeding::set_age(&mut h.world, id, -24_000);
    }
    h.world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .physics
        .in_water = wet;
    (h, crate::entity::EntityRef::Stored(id))
}

/// `Cat.registerGoals`: an untamed cat hunts rabbits and baby turtles on land; a tamed one
/// hunts nothing.
#[test]
fn an_untamed_cat_hunts_rabbits_and_baby_turtles_on_land() {
    let (mut h, rabbit) = with_prey("minecraft:rabbit", false, false);
    assert_eq!(hunted(&mut h), [Some(rabbit), None]);
    let (mut h, turtle) = with_prey("minecraft:turtle", true, false);
    assert_eq!(hunted(&mut h), [None, Some(turtle)]);
    for (baby, wet) in [(false, false), (true, true)] {
        let (mut h, _) = with_prey("minecraft:turtle", baby, wet);
        assert_eq!(hunted(&mut h), [None, None], "{baby} {wet}");
    }
    for (prey, baby) in [("minecraft:rabbit", false), ("minecraft:turtle", true)] {
        let (mut h, _) = with_prey(prey, baby, false);
        edit(&mut h, |cat| cat.tame.tame = true);
        assert_eq!(hunted(&mut h), [None, None], "tamed {prey}");
    }
}

/// `NonTameRandomTargetGoal.canContinueToUse` runs the search's conditions again, the
/// selector and the line of sight included: a cat drops a rabbit that got behind a wall and
/// a turtle that took to the water.
#[test]
fn a_hunting_cat_drops_prey_it_would_no_longer_pick() {
    use crate::entity::ai::goal::GoalKind;

    for (prey, baby, at) in [
        ("minecraft:rabbit", false, 0),
        ("minecraft:turtle", true, 1),
    ] {
        let (mut h, target) = with_prey(prey, baby, false);
        let goal = mob(&mut h).ai.as_ref().unwrap().targets.goals[at]
            .goal
            .clone();
        let GoalKind::NonTameRandomTarget(mut goal) = goal else {
            panic!("a hunting goal");
        };
        assert!((0..200).any(|_| h.run(|cx| goal.can_use(cx))), "{prey}");
        h.run(|cx| goal.start(cx));
        h.sensing.clear();
        assert!(h.run(|cx| goal.can_continue(cx)), "{prey}");
        if baby {
            let id = target.id();
            let entity = h.world.context().entities.get_mut(id).unwrap();
            entity.base.physics.in_water = true;
        } else {
            let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
            h.world.put(plank_types::BlockPos::new(2, 64, 0), stone);
        }
        h.sensing.clear();
        assert!(!h.run(|cx| goal.can_continue(cx)), "{prey}");
    }
}
