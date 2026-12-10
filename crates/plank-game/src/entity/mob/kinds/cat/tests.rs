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
use crate::loot::random::RandomSource;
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

    // An empty hand then toggles the ordered sit.
    h.world.set_players(vec![PlayerFacts::standing(
        PLAYER,
        Vec3::new(2.5, 64.0, 0.5),
    )]);
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Server)
    );
    assert!(cat_data(&mut h).tame.sitting);
    assert!(cat_data(&mut h).in_sitting_pose);
    assert_eq!(
        h.mob(|cx| interact(cx, PLAYER, Hand::Main)),
        InteractionResult::Success(SwingSource::Server)
    );
    assert!(!cat_data(&mut h).tame.sitting);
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
    assert_eq!(pose(&mut h), Some(DataValue::Int(POSE_STANDING)));
    assert!(sprinting(&mut h));
    h.moves.set_wanted_position(0.0, 0.0, 0.0, 1.0);
    h.run(custom_server_ai_step);
    assert_eq!(pose(&mut h), Some(DataValue::Int(POSE_STANDING)));
    assert!(!sprinting(&mut h));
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
