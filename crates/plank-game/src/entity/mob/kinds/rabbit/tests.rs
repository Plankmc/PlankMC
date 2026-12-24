//! RB's focused tests (`m11d_rb`): the rabbit codec, synched variant, biome variants, the
//! hop controls, the rabbit goals, breeding, the killer bunny, spawn rules and the oracle
//! digest lines.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::ItemId;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::goal::target::EntityClass;
use crate::entity::data::DataValue;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn rabbit_type() -> i32 {
    crate::entity::types::type_id("minecraft:rabbit").unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

fn world_with() -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:rabbit", AT);
    (world, id)
}

fn mob_of(world: &MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn rabbit_of(world: &MemoryWorld, id: i32) -> RabbitData {
    match &mob_of(world, id).species {
        Species::Rabbit(data) => data.clone(),
        _ => panic!("not a rabbit"),
    }
}

fn edit_rabbit(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut RabbitData)) {
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    let Species::Rabbit(data) = &mut mob.species else {
        panic!("not a rabbit")
    };
    f(data);
}

#[test]
fn m11d_rb_codec_round_trips_the_defaults() {
    let data = RabbitData::default();
    let mut nbt = Compound::new();
    data.save(&mut nbt);
    assert_eq!(nbt.int("RabbitType"), Some(0));
    assert_eq!(nbt.int("MoreCarrotTicks"), Some(0));
    let mut loaded = RabbitData::default();
    loaded.load(&nbt);
    assert_eq!(loaded, data);
    assert_eq!(loaded.variant, RabbitVariant::Brown);
}

#[test]
fn m11d_rb_codec_reads_the_variant_and_carrot_ticks() {
    let mut nbt = Compound::new();
    nbt.insert("RabbitType", Tag::Int(99));
    nbt.insert("MoreCarrotTicks", Tag::Int(17));
    let mut data = RabbitData::default();
    data.load(&nbt);
    assert_eq!(data.variant, RabbitVariant::Evil);
    assert_eq!(data.more_carrot_ticks, 17);
    // An unknown id falls back to the brown default.
    let mut nbt = Compound::new();
    nbt.insert("RabbitType", Tag::Int(7));
    let mut data = RabbitData::default();
    data.load(&nbt);
    assert_eq!(data.variant, RabbitVariant::Brown);
}

#[test]
fn m11d_rb_variant_ids_are_sparse_and_default_to_brown() {
    let ids = [0, 1, 2, 3, 4, 5, 99];
    assert_eq!(RabbitVariant::ALL.map(RabbitVariant::id).to_vec(), ids);
    for (index, id) in ids.iter().enumerate() {
        assert_eq!(RabbitVariant::by_id(*id), RabbitVariant::ALL[index]);
        assert_eq!(RabbitVariant::by_id(*id).index(), index);
    }
    assert_eq!(RabbitVariant::by_id(6), RabbitVariant::Brown);
    assert_eq!(RabbitVariant::by_id(-1), RabbitVariant::Brown);
}

#[test]
fn m11d_rb_sync_writes_the_non_default_variant() {
    let type_id = rabbit_type();
    let slot = index(type_id, "DATA_TYPE_ID").unwrap();
    let mut synched = SynchedData::default();
    sync_data(
        type_id,
        &RabbitData {
            variant: RabbitVariant::Evil,
            ..RabbitData::default()
        },
        &mut synched,
    );
    assert_eq!(synched.get(slot), Some(&DataValue::Int(99)));
    let mut synched = SynchedData::default();
    synched.set(slot, DataValue::Int(99));
    sync_data(type_id, &RabbitData::default(), &mut synched);
    assert_eq!(synched.get(slot), None, "the brown default is unset");
}

#[test]
fn m11d_rb_finalize_draws_the_biome_variant_then_the_mob_part() {
    let mut world = MemoryWorld::new();
    // Plains: the general branch.
    world.fill_biome(crate::environment::climate::biome_id("minecraft:plains").unwrap());
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(BlockPos::new(8, 63, 8), stone);
    world.seed_randoms(7, 1234, 9);
    let mut rabbit = spawn::create(&mut world, rabbit_type(), AT);
    let mut group = SpawnGroupData::default();
    let mut expected = world.context_ref().random.clone();
    let draw = expected.next_int_bounded(100);
    let variant = if draw < 50 {
        RabbitVariant::Brown
    } else if draw < 90 {
        RabbitVariant::Salt
    } else {
        RabbitVariant::Black
    };
    // The ageable part draws no baby roll on the first member, then Mob's part.
    expected.triangle(0.0, 0.114_850_000_000_000_01);
    expected.next_float();
    spawn::finalize_spawn(&mut world, &mut rabbit, SpawnReason::Natural, &mut group);
    let EntityKind::Mob(mob) = &rabbit.kind else {
        panic!("not a mob")
    };
    let Species::Rabbit(data) = &mob.species else {
        panic!("not a rabbit")
    };
    assert_eq!(data.variant, variant);
    assert!(
        group.ageable.is_some_and(|group| group.baby_chance == 1.0),
        "the rabbit group data has the 1.0 baby chance"
    );
    assert_eq!(
        world.context().random.next_int_bounded(1000),
        expected.next_int_bounded(1000),
        "the level random is exactly where the draws leave it"
    );
}

/// A level random seeded with `seed`.
fn seeded(seed: i64) -> LegacyRandom {
    LegacyRandom::new(seed)
}

#[test]
fn m11d_rb_biome_variants_follow_the_tags() {
    // The white tag: 80/20 white or splotched.
    assert_eq!(
        RabbitVariant::random(&mut seeded(0), true, false),
        RabbitVariant::White
    );
    // The gold tag ignores the draw's value.
    assert_eq!(
        RabbitVariant::random(&mut seeded(0), false, true),
        RabbitVariant::Gold
    );
    // The general branch: below 50 brown, below 90 salt, else black.
    for seed in 0..40 {
        let mut l = seeded(seed);
        let draw = l.next_int_bounded(100);
        let variant = RabbitVariant::random(&mut seeded(seed), false, false);
        let expected = if draw < 50 {
            RabbitVariant::Brown
        } else if draw < 90 {
            RabbitVariant::Salt
        } else {
            RabbitVariant::Black
        };
        assert_eq!(variant, expected, "seed {seed}");
    }
}

#[test]
fn m11d_rb_spawn_rules_need_a_rabbit_floor_and_light() {
    let mut world = MemoryWorld::new();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let at = BlockPos::new(8, 64, 8);
    world.put(BlockPos::new(8, 63, 8), grass);
    world.set_sky_light(at, 15);
    assert!(check_spawn_rules(&world, at));
    // Stone is not a rabbit floor.
    world.put(BlockPos::new(8, 63, 8), stone);
    assert!(!check_spawn_rules(&world, at));
    // A dark position does not spawn.
    world.put(BlockPos::new(8, 63, 8), grass);
    world.set_sky_light(at, 3);
    assert!(!check_spawn_rules(&world, at));
}

#[test]
fn m11d_rb_is_food_is_the_rabbit_food_tag() {
    plank_mojang::testing::install_registries().expect("official server jar");
    assert!(is_food(item("minecraft:carrot")));
    assert!(is_food(item("minecraft:golden_carrot")));
    assert!(is_food(item("minecraft:dandelion")));
    assert!(!is_food(item("minecraft:apple")));
    assert!(crate::entity::mob::kinds::is_food(
        rabbit_type(),
        item("minecraft:carrot")
    ));
}

#[test]
fn m11d_rb_an_avoided_mob_makes_a_rabbit_flee_but_not_the_killer_bunny() {
    use crate::entity::ai::test_support::Harness;
    let mut h = Harness::new("minecraft:rabbit", AT);
    // A floor for the away-position search and a wolf four blocks away.
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in 2..=16 {
        for z in 2..=16 {
            h.world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let wolf = h
        .world
        .add_mob("minecraft:wolf", Vec3::new(12.5, 64.0, 8.5));
    let mut goal = RabbitAvoidEntityGoal::new(EntityClass::Wolf, 10.0, 2.2, 2.2);
    // The harness navigator finds no away position, but the avoided wolf is chosen.
    let _ = h.run(|cx| goal.can_use(cx));
    assert_eq!(
        goal.inner.to_avoid,
        Some(crate::entity::EntityRef::Stored(wolf))
    );
    let id = h.id;
    if let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(id).unwrap().kind
        && let Species::Rabbit(data) = &mut mob.species
    {
        data.variant = RabbitVariant::Evil;
    }
    let mut goal = RabbitAvoidEntityGoal::new(EntityClass::Wolf, 10.0, 2.2, 2.2);
    h.run(|cx| {
        assert!(!goal.can_use(cx), "the killer bunny does not flee");
    });
    assert_eq!(goal.inner.to_avoid, None);
}

#[test]
fn m11d_rb_breeding_takes_a_parent_variant_or_the_1_in_20_biome_one() {
    use super::super::breeding::BreedOffspring;
    let (mut world, parent) = world_with();
    world.fill_biome(crate::environment::climate::biome_id("minecraft:plains").unwrap());
    let partner = world.add_mob("minecraft:rabbit", Vec3::new(3.5, 64.0, 0.5));
    edit_rabbit(&mut world, parent, |data| {
        data.variant = RabbitVariant::White;
    });
    edit_rabbit(&mut world, partner, |data| {
        data.variant = RabbitVariant::Gold;
    });
    world.seed_randoms(42, 7, 9);
    let mut biome = world.context_ref().random.clone();
    let biome_variant = RabbitVariant::random(&mut biome, false, false);
    let mut expected_e = world.context_ref().entity_random.clone();
    let variant = if expected_e.next_int(20) != 0 {
        if expected_e.next_boolean() {
            RabbitVariant::Gold
        } else {
            RabbitVariant::White
        }
    } else {
        biome_variant
    };
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: parent,
    };
    let BreedOffspring::Child(child) = get_breed_offspring(&mut cx, partner) else {
        panic!("a rabbit child");
    };
    let EntityKind::Mob(child_mob) = &child.kind else {
        panic!("not a mob")
    };
    let Species::Rabbit(child_data) = &child_mob.species else {
        panic!("not a rabbit")
    };
    assert_eq!(child_data.variant, variant);
}

#[test]
fn m11d_rb_the_killer_bunny_gets_its_armor_damage_and_name() {
    let (mut world, id) = world_with();
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    set_variant_named(&mut entity.base, mob, RabbitVariant::Evil);
    let data = rabbit_of(&world, id);
    assert_eq!(data.variant, RabbitVariant::Evil);
    let entity = world.context_ref().entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    assert_eq!(mob.living.attributes.value("minecraft:armor"), 8.0);
    assert_eq!(mob.living.attributes.value("minecraft:attack_damage"), 8.0);
    assert!(
        matches!(&entity.base.custom_name, Some(Tag::Compound(name)) if name.string("translate") == Some("entity.minecraft.killer_bunny")),
        "the custom name"
    );
    // Back to a normal variant removes the attack modifier but keeps the name.
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    set_variant(mob, RabbitVariant::Brown);
    assert_eq!(mob.living.attributes.value("minecraft:attack_damage"), 3.0);
}

/// The digest of `line` after the oracle's canonicalization of the attribute and modifier
/// lists (their entries in the oracle's hash order are sorted; the NBT writer's order is not
/// reproducible).
fn sorted_digest(line: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut line = line.to_owned();
    for field in ["attributes", "modifiers"] {
        let prefix = format!("{field}:[");
        let mut after = 0;
        while let Some(at) = line[after..].find(&prefix) {
            let start = after + at + prefix.len() - 1;
            let mut depth = 0;
            let mut end = None;
            for (i, c) in line[start..].char_indices() {
                match c {
                    '[' | '{' => depth += 1,
                    ']' | '}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(start + i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let Some(end) = end else { break };
            let mut parts = split_top(&line[start + 1..end]);
            parts.sort();
            line = format!("{}{}{}", &line[..=start], parts.join(","), &line[end..]);
            after = start + 1;
        }
    }
    let hash = Sha256::digest(line.as_bytes());
    hash[..8].iter().fold(String::new(), |mut s, b| {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Splits a comma list at depth 0 of `{}` and `[]`.
fn split_top(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(text[start..i].to_owned());
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(text[start..].to_owned());
    parts
}

/// The oracle's child fields of `breed.digest`'s `rabbit:<seed>` cases except the `R` line:
/// `(seed, child variant id, child custom name kind, the level random's next long)`. The R
/// line's own longs are not compared (the child constructor draws from the shared `E` in
/// Plank, design D5); the level random's is, because only the variant pick draws from it.
#[allow(clippy::unreadable_literal)]
const RABBIT_BREED: [(i64, i32, &str, u64); 64] = [
    (0, 0, "plain", 0xb1df63375e46e37a),
    (1, 1, "plain", 0x13e56eea18aeb9f4),
    (2, 2, "plain", 0x9317925f9e7295d3),
    (3, 3, "plain", 0x5c57d104f50bd611),
    (4, 0, "plain", 0x6654b5a67223e092),
    (5, 1, "plain", 0xf69f79981af828c),
    (6, 99, "evil", 0x130e4f44b4e5f4ad),
    (7, 3, "plain", 0xb7f32e7fe4fb61d7),
    (8, 1, "plain", 0xf7dd41a3dc4ff1d6),
    (9, 2, "plain", 0x5db9d730adc10931),
    (10, 99, "evil", 0x55f3767f0b40e2ff),
    (11, 4, "plain", 0xda01b238862a8669),
    (12, 1, "plain", 0x7b006303664b6525),
    (13, 2, "plain", 0x7fc357c70bd9cf83),
    (14, 0, "plain", 0x31d222a4cf673cfa),
    (15, 1, "plain", 0x86dd6478f1c32f0b),
    (16, 5, "plain", 0xff4fc629e3feb632),
    (17, 99, "evil", 0x95b45ec474748a79),
    (18, 4, "plain", 0x79dc7cc7fd5ed670),
    (19, 5, "plain", 0x230306ab7b849329),
    (20, 99, "evil", 0x8033d6cd476611a4),
    (21, 0, "plain", 0xe8bdb84cc23a4d24),
    (22, 4, "plain", 0x54d7f754c2290864),
    (23, 2, "plain", 0x90b18bf794dedc0d),
    (24, 5, "plain", 0x6823bffe7244d4ba),
    (25, 0, "plain", 0x2a880f38b1893c6e),
    (26, 5, "plain", 0x48b4688ba3f17699),
    (27, 99, "evil", 0xac75000b90447a84),
    (28, 3, "plain", 0x70870573fa86c125),
    (29, 4, "plain", 0xf642240c9faa8ee8),
    (30, 5, "plain", 0x53e09212b5ad25b4),
    (31, 3, "plain", 0x17d626979cbe5e75),
    (32, 4, "plain", 0x254edf95a66d1495),
    (33, 1, "plain", 0xe932c322d73af2fd),
    (34, 2, "plain", 0xd48719cf53e693d3),
    (35, 3, "plain", 0x1ef34a035cbc209d),
    (36, 4, "plain", 0x4a86689d4f17b1d9),
    (37, 5, "plain", 0x6986ae10f811b94c),
    (38, 99, "evil", 0x970f739c79cd6d35),
    (39, 4, "plain", 0xcb13a361f6c58928),
    (40, 5, "plain", 0x6fc0c326df68aa47),
    (41, 2, "plain", 0x7f85f62d2b869c20),
    (42, 0, "plain", 0x919fe731990157),
    (43, 1, "plain", 0xd3651a34268c4045),
    (44, 5, "plain", 0xabed86315d4edbe2),
    (45, 3, "plain", 0xf36379406b5c324f),
    (46, 4, "plain", 0x9fe9925ffb19691),
    (47, 0, "plain", 0x837bb41d7132c9c2),
    (48, 1, "plain", 0x6870c3b99945de5a),
    (49, 0, "plain", 0x6facd85471b89949),
    (50, 3, "plain", 0x65ee9f03109c1199),
    (51, 5, "plain", 0x5910d213ee9442c6),
    (52, 3, "plain", 0x36ca0438b010f161),
    (53, 4, "plain", 0xf98975d9c48f95a1),
    (54, 0, "plain", 0x7dad9b502dbf941e),
    (55, 99, "evil", 0xa508bcf98c4037b4),
    (56, 2, "plain", 0x8750c10c40a9099d),
    (57, 1, "plain", 0x4e90681c2272eb44),
    (58, 0, "plain", 0x1831d687a8675b76),
    (59, 5, "plain", 0x38b4e613131f5fc7),
    (60, 4, "plain", 0x41abacabacc931cd),
    (61, 0, "plain", 0x9e9ccdba2900d041),
    (62, 1, "plain", 0x1f44711c6b1382c4),
    (63, 0, "plain", 0x5e58af6cb9bbae4e),
];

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

/// The oracle's per-species parent setup (`BreedGolden.configure`): a variant by index.
fn configure(world: &mut MemoryWorld, id: i32, seed: i64, first: bool) {
    let k = usize::try_from((seed + if first { 0 } else { 17 }).rem_euclid(64)).unwrap();
    let variant = RabbitVariant::ALL[k % RabbitVariant::ALL.len()];
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    set_variant_named(&mut entity.base, mob, variant);
}

#[test]
fn m11d_rb_breed_fields_match_the_oracle() {
    use crate::entity::mob::breeding;

    for (seed, variant, name, expected_lr) in RABBIT_BREED {
        let mut world = MemoryWorld::new();
        world.fill_biome(crate::environment::climate::biome_id("minecraft:plains").unwrap());
        let a = world.add_mob("minecraft:rabbit", Vec3::new(72.5, 64.0, 72.5));
        let b = world.add_mob("minecraft:rabbit", Vec3::new(74.5, 64.0, 72.5));
        let (seed_a, _seed_b) = (mix(seed, 1), mix(seed, 2));
        world.context().random = LegacyRandom::new(mix(seed, 4));
        world.context().entity_random = JavaRandom::new(seed_a);
        // The parents are adults, configured and in love (the oracle's finalize draws use
        // the level random before it is reseeded for the breed path, so they leave no
        // trace here).
        for id in [a, b] {
            let entity = world.context().entities.get_mut(id).unwrap();
            if let EntityKind::Mob(mob) = &mut entity.kind
                && let Some(ageable) = mob.mob.ageable.as_mut()
            {
                ageable.age = 0;
                ageable.in_love = 600;
            }
        }
        configure(&mut world, a, seed, true);
        configure(&mut world, b, seed, false);
        world.context().random = LegacyRandom::new(mix(seed, 3));
        world.context().entity_random = JavaRandom::new(seed_a);
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: a,
        };
        let child = breeding::spawn_child(&mut cx, b).expect("a rabbit child");
        let child = cx.world.context_ref().entities.get(child).unwrap();
        let EntityKind::Mob(child_mob) = &child.kind else {
            panic!("not a mob")
        };
        let Species::Rabbit(child_data) = &child_mob.species else {
            panic!("not a rabbit")
        };
        assert_eq!(
            child_data.variant.id(),
            variant,
            "seed {seed}: the child variant"
        );
        let named = child.base.custom_name.is_some();
        assert_eq!(
            if named { "evil" } else { "plain" },
            name,
            "seed {seed}: the child name"
        );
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
fn m11d_rb_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, spawn_line};
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"rabbit") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            ["N", path] => navigation_line(path),
            [tag @ ("S" | "P"), path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    tag,
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if sorted_digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert!(checked >= 20, "the A, N and S lines ({checked})");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The oracle `N` line of a mob: its navigation's kind, evaluator, doors, float and the
/// maluses that differ from the type defaults.
fn navigation_line(path: &str) -> String {
    use std::fmt::Write;

    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;

    let type_id = crate::entity::types::type_id(&format!("minecraft:{path}")).unwrap();
    let entity = spawn::create(&mut MemoryWorld::new(), type_id, AT);
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    let nav = &mob.ai.as_ref().unwrap().navigation;
    let mut line = format!(
        "N {path} nav={} eval={} doors={}/{} float={} malus:",
        nav.kind.java_name(),
        nav.evaluator_name(),
        nav.can_open_doors(),
        nav.can_pass_doors(),
        nav.can_float(),
    );
    for path_type in PathType::ALL {
        let value = nav.maluses().get(path_type);
        if value.to_bits() != path_type.default_malus().to_bits() {
            let _ = write!(line, " {}={:x}", path_type.java_name(), value.to_bits());
        }
    }
    line
}

/// The entity random of a fresh rabbit draws the constructor's idle animation timer, so the
/// first AI draw comes after one `nextInt(40)`.
#[test]
fn m11d_rb_the_constructor_draws_the_idle_timer() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(1234, 7, 9);
    let mut expected = world.context_ref().entity_random.clone();
    let _uuid_most = expected.next_long();
    let _uuid_least = expected.next_long();
    let _yaw = expected.next_float();
    let _idle = expected.next_int(40);
    let _ = spawn::create(&mut world, rabbit_type(), AT);
    assert_eq!(
        world.context().entity_random.next_long(),
        expected.next_long()
    );
}

#[test]
fn m11d_rb_the_raid_garden_eats_a_grown_carrot() {
    use crate::entity::ai::test_support::Harness;

    let carrot = |age: &str| {
        plank_data::blocks::block("minecraft:carrots")
            .and_then(|block| block.state_with(&[("age", age)]))
            .unwrap()
    };
    let mut h = Harness::new("minecraft:rabbit", AT);
    let farmland = plank_data::blocks::default_state("minecraft:farmland").unwrap();
    h.world.put(BlockPos::new(8, 63, 8), farmland);
    h.world.put(BlockPos::new(8, 64, 8), carrot("7"));
    let mut goal = RaidGardenGoal::new();
    h.run(|cx| {
        assert!(goal.can_use(cx), "a grown carrot on farmland nearby");
        goal.start(cx);
        goal.tick(cx);
    });
    assert_eq!(
        h.world.state(BlockPos::new(8, 64, 8)),
        carrot("6"),
        "the carrot loses one stage"
    );
    let data = match &mob_of(&h.world, h.id).species {
        Species::Rabbit(data) => data.clone(),
        _ => panic!("not a rabbit"),
    };
    assert_eq!(data.more_carrot_ticks, MORE_CARROTS_DELAY);
    assert_eq!(goal.next_start_tick, 10);
}

/// Taking a stage off a carrot posts `block_change` with the rabbit as the source; eating
/// the last stage does not.
#[test]
fn m11d_rb_the_raid_posts_block_change_only_while_the_carrot_stays() {
    use crate::entity::ai::test_support::Harness;
    use crate::world::game_event::{GameEvent, GameEventContext, block_center};

    let carrot = |age: &str| {
        plank_data::blocks::block("minecraft:carrots")
            .and_then(|block| block.state_with(&[("age", age)]))
            .unwrap()
    };
    let raid = |age_at_tick: &str| {
        let mut h = Harness::new("minecraft:rabbit", AT);
        h.world.listen(BlockPos::new(3, 64, 3), 16);
        let farmland = plank_data::blocks::default_state("minecraft:farmland").unwrap();
        h.world.put(BlockPos::new(8, 63, 8), farmland);
        h.world.put(BlockPos::new(8, 64, 8), carrot("7"));
        let mut goal = RaidGardenGoal::new();
        h.run(|cx| {
            assert!(goal.can_use(cx));
            goal.start(cx);
        });
        h.world.put(BlockPos::new(8, 64, 8), carrot(age_at_tick));
        h.run(|cx| goal.tick(cx));
        let posts: Vec<_> = h
            .world
            .take_game_events()
            .into_iter()
            .filter(|post| post.event == GameEvent::BLOCK_CHANGE)
            .map(|post| (post.origin, post.context))
            .collect();
        (h.id, posts)
    };

    let (id, posts) = raid("7");
    assert_eq!(
        posts,
        [(
            block_center(BlockPos::new(8, 64, 8)),
            GameEventContext::of(crate::entity::EntityRef::Stored(id))
        )]
    );
    let (_, posts) = raid("0");
    assert!(posts.is_empty(), "{posts:?}");
}

#[test]
fn m11d_rb_the_hop_power_uses_the_speed_and_the_obstacle() {
    let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
    assert!(close(jump_power(0.3, 0.42, 1.0, None), 0.3));
    assert!(close(jump_power(0.2, 0.42, 1.0, None), 0.2));
    assert!(close(jump_power(0.5, 0.42, 1.0, None), 0.5));
    // A jump boost adds a tenth per level.
    assert!(close(jump_power(0.3, 0.42, 1.0, Some(1)), 0.3 + 0.2));
    // A slow speed gives the 0.2 base, a wall the 0.5 one.
    assert_eq!(base_jump_power(0.6, 64.0, 0.49, false, false, None), 0.2);
    assert_eq!(base_jump_power(1.0, 64.0, 0.49, false, false, None), 0.3);
    assert_eq!(base_jump_power(1.0, 64.0, 0.49, true, false, None), 0.5);
}

/// The oracle's `canuse rabbit` case: every goal of the selector evaluated from the same
/// freshly seeded mob random (304), then one unbounded draw. The lines of
/// `dt_flat:rabbit:16`.
#[test]
fn m11d_rb_canuse_lines_match_the_oracle() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:rabbit", AT);
    let goals: Vec<(i32, GoalKind)> = match &h.world.context_ref().entities.get(h.id).unwrap().kind
    {
        EntityKind::Mob(mob) => mob
            .ai
            .as_ref()
            .unwrap()
            .goals
            .goals
            .iter()
            .map(|wrapped| (wrapped.priority, wrapped.goal.clone()))
            .collect(),
        _ => panic!("not a mob"),
    };
    // The oracle's `canuse rabbit` case: every goal evaluated from the same freshly seeded
    // mob random (304), then one unbounded draw. The lines of `dt_flat:rabbit:16`.
    let expected = [
        (1, "FloatGoal", "[JUMP]", false, 0xc0a1_b278u32),
        (
            1,
            "ClimbOnTopOfPowderSnowGoal",
            "[JUMP]",
            false,
            0xc0a1_b278,
        ),
        (1, "RabbitPanicGoal", "[MOVE]", false, 0xc0a1_b278),
        (2, "BreedGoal", "[MOVE, LOOK]", false, 0xc0a1_b278),
        (3, "TemptGoal", "[MOVE, LOOK]", false, 0xc0a1_b278),
        (4, "RabbitAvoidEntityGoal", "[MOVE]", false, 0xc0a1_b278),
        (4, "RabbitAvoidEntityGoal", "[MOVE]", false, 0xc0a1_b278),
        (4, "RabbitAvoidEntityGoal", "[MOVE]", false, 0xc0a1_b278),
        (5, "RaidGardenGoal", "[MOVE, JUMP]", false, 0x4382_6b42),
        (
            6,
            "WaterAvoidingRandomStrollGoal",
            "[MOVE]",
            false,
            0x4382_6b42,
        ),
        (11, "LookAtPlayerGoal", "[LOOK]", false, 0x4382_6b42),
    ];
    assert_eq!(goals.len(), expected.len(), "the goal list");
    let mut actual = Vec::new();
    h.run(|cx| {
        for (priority, mut goal) in goals.clone() {
            *cx.mob.e() = JavaRandom::new(304);
            let can_use = goal.can_use(cx);
            let next = cx.mob.e().next_int_unbounded().cast_unsigned();
            actual.push((
                priority,
                goal.java_name(),
                flags_text(goal.flags()),
                can_use,
                next,
            ));
        }
    });
    for (got, want) in actual.iter().zip(expected.iter()) {
        assert_eq!(
            (got.0, got.1, got.2.as_str(), got.3, got.4),
            (want.0, want.1, want.2, want.3, want.4),
        );
    }
}

/// The Java `EnumSet.toString` of a flag set: `[MOVE, LOOK]` in enum order.
fn flags_text(flags: crate::entity::ai::goal::Flags) -> String {
    use crate::entity::ai::goal::{JUMP, LOOK, MOVE, TARGET};
    let names = [
        (MOVE, "MOVE"),
        (LOOK, "LOOK"),
        (JUMP, "JUMP"),
        (TARGET, "TARGET"),
    ];
    let set: Vec<&str> = names
        .iter()
        .filter(|(flag, _)| flags & flag != 0)
        .map(|(_, name)| *name)
        .collect();
    format!("[{}]", set.join(", "))
}

#[test]
fn m11d_rb_spawn_lines_match_the_oracle() {
    use crate::entity::mob::placement::{self, Placement};

    const DIGEST: &str = include_str!("../../../ai/testdata/spawn_d.digest");
    let expected = |key: &str| {
        DIGEST.lines().find_map(|entry| {
            let (entry_key, hash) = entry.rsplit_once(' ')?;
            (entry_key == key).then(|| hash.to_owned())
        })
    };
    let type_id = rabbit_type();
    let mut checked = 0;
    for (name, biome, base, (px, py, pz)) in DS_FIXTURES {
        let base_state = plank_data::blocks::default_state(&format!("minecraft:{base}")).unwrap();
        for seed in [0i64, 1] {
            let key = format!("R {name} 0 rabbit {seed}");
            let Some(want) = expected(&key) else {
                continue;
            };
            let mut world = MemoryWorld::new();
            world.fill_biome(
                crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap(),
            );
            // The oracle's night (day time 18000) with its sky darkening.
            world.context().environment.difficulty = 2;
            world.context().environment.day_time = 18_000;
            world.context().environment.sky_darken = 11;
            for x in 0..64 {
                for z in 0..32 {
                    world.put(BlockPos::new(x, 63, z), base_state);
                }
            }
            for (from, to, block) in ds_fills(name) {
                let state = plank_data::blocks::default_state(block).unwrap();
                for x in from.0..=to.0 {
                    for y in from.1..=to.1 {
                        for z in from.2..=to.2 {
                            world.put(BlockPos::new(x, 64 + y, z), state);
                        }
                    }
                }
            }
            let pos = BlockPos::new(px, 64 + py, pz);
            let mob_pos = Vec3::new(f64::from(px) + 0.5, f64::from(64 + py), f64::from(pz) + 0.5);
            let mob = spawn::create(&mut world, type_id, mob_pos);
            world.context().random = LegacyRandom::new(seed);
            world.context().entity_random = JavaRandom::new(seed + 1000);
            let mut level = world.context_ref().random.clone();
            let placement = placement::placement_for(type_id);
            assert_eq!(placement, Placement::OnGround);
            let position = placement::check_position(&world, type_id, placement, pos);
            let type_rule =
                placement::check_type_rule(&world, type_id, SpawnReason::Natural, pos, &mut level);
            let mob_rule =
                placement::check_mob_rule(&world, &mob, SpawnReason::Natural, &mut level);
            let obstruction = placement::check_obstruction(&world, &mob);
            let lr = level.next_long().cast_unsigned();
            let mr = world.context().entity_random.next_long().cast_unsigned();
            let line = format!(
                "R {name} 0 rabbit {seed} pos={px},{py},{pz} place=on_ground \
                 height=MOTION_BLOCKING_NO_LEAVES \
                 ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={lr:x} mr={mr:x}"
            );
            assert_eq!(sorted_digest(&line), want, "{key}\n  plank: {line}");
            checked += 1;
        }
    }
    assert_eq!(checked, 28, "the rabbit R lines");
}

/// The `ds_` spawn fixtures: `(name, biome, base block, placement position)`.
#[allow(clippy::type_complexity)]
const DS_FIXTURES: [(&str, &str, &str, (i32, i32, i32)); 14] = [
    ("ds_plains", "plains", "grass_block", (8, 0, 8)),
    ("ds_forest", "forest", "grass_block", (8, 0, 8)),
    ("ds_taiga", "taiga", "grass_block", (8, 0, 8)),
    ("ds_savanna", "savanna", "grass_block", (8, 0, 8)),
    ("ds_jungle", "jungle", "grass_block", (8, 0, 8)),
    ("ds_meadow", "meadow", "grass_block", (8, 0, 8)),
    (
        "ds_flower_forest",
        "flower_forest",
        "grass_block",
        (8, 0, 8),
    ),
    (
        "ds_mushroom_fields",
        "mushroom_fields",
        "mycelium",
        (8, 0, 8),
    ),
    ("ds_ice_spikes", "ice_spikes", "snow_block", (8, 0, 8)),
    ("ds_beach", "beach", "sand", (8, 0, 8)),
    ("ds_swamp", "swamp", "grass_block", (4, 0, 4)),
    ("ds_ocean", "ocean", "sand", (8, 4, 8)),
    ("ds_warm_ocean", "warm_ocean", "sand", (8, 4, 8)),
    ("ds_nether_lava", "nether_wastes", "netherrack", (8, 0, 8)),
];

/// The `ds_` fixture `fill` blocks: from, to (inclusive), block.
#[allow(clippy::type_complexity)]
fn ds_fills(name: &str) -> Vec<((i32, i32, i32), (i32, i32, i32), &'static str)> {
    match name {
        "ds_swamp" => vec![((16, 0, 8), (36, 2, 24), "minecraft:water")],
        "ds_ocean" | "ds_warm_ocean" => vec![((0, 0, 0), (63, 7, 31), "minecraft:water")],
        "ds_nether_lava" => vec![((40, 0, 4), (56, 0, 28), "minecraft:lava")],
        _ => Vec::new(),
    }
}

/// The first eight bytes of the SHA-256 of `text`, in hex.
fn sha16(text: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(text);
    let mut out = String::new();
    for byte in &hash[..8] {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[test]
fn m11d_rb_trace_lines_match_the_oracle() {
    const DT_FLAT: &str = include_str!("../../../ai/testdata/dt_flat.fx");
    const DIGEST: &str = include_str!("../../../ai/testdata/trace_d.digest");
    let expected = |key: &str| {
        DIGEST.lines().find_map(|entry| {
            let (entry_key, hash) = entry.rsplit_once(' ')?;
            (entry_key == key).then(|| hash.to_owned())
        })
    };
    let actual = crate::entity::mob::trace::run_case_in(&[DT_FLAT], "dt_flat", 4);
    assert!(!actual.is_empty(), "the rabbit trace case runs");
    let mut matched = 0;
    for (tick, line) in actual.iter().enumerate() {
        let key = format!("dt_flat:rabbit:4:{tick}");
        let Some(want) = expected(&key) else {
            break;
        };
        // The oracle's T-line canonicalization sorts the goal membership lists.
        let line = sort_goal_lists(line);
        let got = sha16(line.as_bytes());
        assert_eq!(got, want, "{key}\n  plank: {line}");
        matched += 1;
    }
    assert_eq!(matched, 101, "dt_flat:rabbit:4");
}

/// The oracle script's T-line canonicalization: the `goals=` and `tgoals=` comma lists (each
/// entry `priority:Class`) sorted, because they are a set.
fn sort_goal_lists(line: &str) -> String {
    let mut line = line.to_owned();
    for field in ["goals", "tgoals"] {
        let marker = format!(" {field}=");
        let Some(at) = line.find(&marker) else {
            continue;
        };
        let start = at + marker.len();
        let end = line[start..]
            .find(' ')
            .map_or(line.len(), |offset| start + offset);
        let mut entries: Vec<&str> = line[start..end].split(',').collect();
        entries.sort_unstable();
        line = format!("{}{}{}", &line[..start], entries.join(","), &line[end..]);
    }
    line
}

#[test]
fn m11d_rb_the_hop_waits_for_the_landing_delay() {
    use crate::entity::ai::test_support::Harness;

    for (speed, delay) in [(1.0, JUMP_DELAY_TICKS), (2.2, PANIC_JUMP_DELAY_TICKS)] {
        let mut h = Harness::new("minecraft:rabbit", AT);
        h.run(|cx| {
            cx.mob.base_mut().on_ground = true;
            cx.moves.speed_modifier = speed;
            custom_server_ai_step(cx);
            let data = match &cx.mob.mob().species {
                Species::Rabbit(data) => data.clone(),
                _ => panic!("not a rabbit"),
            };
            assert_eq!(data.jump_delay_ticks, delay, "speed {speed}");
            assert!(!data.can_jump);
            assert!(data.was_on_ground);
        });
    }
}

#[test]
fn m11d_rb_a_hop_starts_with_two_sound_draws_and_counts_down() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:rabbit", AT);
    h.run(|cx| {
        set_rabbit_fields(cx.mob, |data| data.was_on_ground = true);
        cx.mob.base_mut().on_ground = true;
        cx.moves.set_wanted_position(10.5, 64.0, 8.5, 1.0);
        cx.mob.e().set_seed(7);
        let mut expected = JavaRandom::new(7);
        let a = expected.next_float();
        let b = expected.next_float();
        let pitch = ((a - b) * 0.2 + 1.0) * 0.8;
        custom_server_ai_step(cx);
        let data = match &cx.mob.mob().species {
            Species::Rabbit(data) => data.clone(),
            _ => panic!("not a rabbit"),
        };
        assert_eq!(data.jump_duration, JUMP_DURATION_TICKS);
        assert_eq!(data.jump_ticks, 0);
        assert!(cx.mob.mob().mob.body.jumping);
        let played = cx
            .mob
            .world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .find_map(|event| match event {
                EntityEvent::Sound { pitch, .. } => Some(pitch),
                _ => None,
            });
        assert_eq!(played, Some(&pitch), "the jump sound pitch");
        assert_eq!(cx.mob.e().next_float(), expected.next_float(), "two draws");
    });
    // The duration counter runs out and clears the jump.
    for _ in 0..JUMP_DURATION_TICKS {
        h.mob(ai_step);
    }
    h.mob(|cx| {
        ai_step(cx);
        assert!(!cx.mob().mob.body.jumping);
        assert_eq!(
            match &cx.mob().species {
                Species::Rabbit(data) => data.jump_duration,
                _ => panic!("not a rabbit"),
            },
            0
        );
    });
}

#[test]
fn m11d_rb_the_jump_power_pushes_a_slow_hop_forward() {
    let (mut world, id) = world_with();
    // A positive next jump speed and no horizontal motion: the rabbit's jumpFromGround adds
    // the forward push of an adult.
    edit_rabbit(&mut world, id, |data| data.next_jump_speed = 1.0);
    let before = world.context_ref().entities.get(id).unwrap().base.motion;
    assert!(jump_from_ground(&mut world, id, None));
    let after = world.context_ref().entities.get(id).unwrap().base.motion;
    assert!(after.y > before.y, "the jump raises the motion");
    assert!(
        after.x * after.x + after.z * after.z > 0.0,
        "the extra push is horizontal"
    );
    assert!(
        world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(event, EntityEvent::EntityEvent { event: 1, .. })),
        "the jump entity event"
    );
}

/// The carrot countdown draws only while ticks remain and clamps at zero; the jump
/// delay counts down by one per step.
#[test]
fn m11d_rb_carrot_ticks_draw_only_while_they_remain() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:rabbit", AT);
    edit_rabbit(&mut h.world, h.id, |data| {
        data.more_carrot_ticks = 2;
        data.jump_delay_ticks = 1;
    });
    let mut expected = JavaRandom::new(42);
    let draw = expected.next_int(3);
    h.run(|cx| {
        cx.mob.e().set_seed(42);
        custom_server_ai_step(cx);
    });
    let data = rabbit_of(&h.world, h.id);
    assert_eq!(data.more_carrot_ticks, (2 - draw).max(0));
    assert_eq!(data.jump_delay_ticks, 0);

    // No carrot ticks left: no draw at all.
    let mut h = Harness::new("minecraft:rabbit", AT);
    h.run(|cx| {
        cx.mob.e().set_seed(42);
        custom_server_ai_step(cx);
        let mut expected = JavaRandom::new(42);
        assert_eq!(cx.mob.e().next_int(1000), expected.next_int(1000));
    });
}

/// The killer bunny lunges at a close target on the ground: it faces the target, wants
/// its position at the current speed and starts the jump. A fresh landing first sets
/// the landing delay, which blocks the lunge that step.
#[test]
fn m11d_rb_the_evil_bunny_lunges_at_a_close_target() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:rabbit", AT);
    let wolf = h
        .world
        .add_mob("minecraft:wolf", Vec3::new(10.5, 64.0, 8.5));
    edit_rabbit(&mut h.world, h.id, |data| {
        data.variant = RabbitVariant::Evil;
        data.was_on_ground = true;
    });
    h.run(|cx| {
        cx.mob.base_mut().on_ground = true;
        cx.mob.mob_mut().mob.target = Some(crate::entity::EntityRef::Stored(wolf));
        cx.moves.speed_modifier = 1.3;
        let mut yaw = 0.0_f32;
        face_point(&mut yaw, 10.5, 8.5, AT);
        custom_server_ai_step(cx);
        assert_eq!(cx.mob.base().yaw, yaw, "facing the target");
        assert_eq!(cx.moves.wanted, Vec3::new(10.5, 64.0, 8.5));
        assert_eq!(cx.moves.speed_modifier, 1.3);
        assert!(cx.mob.mob().mob.body.jumping, "the lunge starts a jump");
        let data = match &cx.mob.mob().species {
            Species::Rabbit(data) => data.clone(),
            _ => panic!("not a rabbit"),
        };
        assert_eq!(data.jump_duration, JUMP_DURATION_TICKS);
        assert!(data.was_on_ground);
    });

    // Touching down this step sets the delay first, so no lunge happens.
    let mut h = Harness::new("minecraft:rabbit", AT);
    let wolf = h
        .world
        .add_mob("minecraft:wolf", Vec3::new(10.5, 64.0, 8.5));
    edit_rabbit(&mut h.world, h.id, |data| {
        data.variant = RabbitVariant::Evil;
    });
    h.run(|cx| {
        cx.mob.base_mut().on_ground = true;
        cx.mob.mob_mut().mob.target = Some(crate::entity::EntityRef::Stored(wolf));
        custom_server_ai_step(cx);
        assert!(
            !cx.mob.mob().mob.body.jumping,
            "no lunge on the landing step"
        );
        let data = match &cx.mob.mob().species {
            Species::Rabbit(data) => data.clone(),
            _ => panic!("not a rabbit"),
        };
        assert_eq!(data.jump_delay_ticks, JUMP_DELAY_TICKS);
        assert!(data.was_on_ground, "the ground state is recorded last");
    });
}

/// The speed store: the navigation keeps the requested speed, the move control gets
/// the water speed instead, and the next jump speed follows the effective speed only
/// when it is positive.
#[test]
fn m11d_rb_speed_modifier_stores_requested_then_water_speed() {
    use crate::entity::ai::test_support::Harness;

    for (in_water, requested, effective, next_jump) in [
        (false, 0.8, 0.8, 0.8),
        (true, 0.8, 1.5, 1.5),
        (false, 0.0, 0.0, 2.0),
        (true, 0.0, 1.5, 1.5),
    ] {
        let mut h = Harness::new("minecraft:rabbit", AT);
        edit_rabbit(&mut h.world, h.id, |data| data.next_jump_speed = 2.0);
        h.mob(|cx| cx.base_mut().physics.in_water = in_water);
        h.run(|cx| {
            cx.moves.set_wanted_position(1.0, 2.0, 3.0, 9.0);
            set_speed_modifier(cx, requested);
            assert_eq!(cx.moves.wanted, Vec3::new(1.0, 2.0, 3.0));
            assert_eq!(cx.moves.speed_modifier, effective);
        });
        assert_eq!(h.nav.speed, requested, "the navigation keeps the request");
        assert_eq!(rabbit_of(&h.world, h.id).next_jump_speed, next_jump);
    }
}

/// The extra forward push of a slow hop is half as tall for a baby as for an adult.
#[test]
fn m11d_rb_the_slow_hop_push_is_shorter_for_a_baby() {
    use crate::entity::mob::breeding;

    let hop_rise = |baby: bool, next_jump_speed: f64| {
        let (mut world, id) = world_with();
        if baby {
            breeding::set_age_of(
                world.context().entities.get_mut(id).unwrap(),
                breeding::BABY_START_AGE,
            );
        }
        edit_rabbit(&mut world, id, |data| {
            data.next_jump_speed = next_jump_speed;
        });
        let before = world.context_ref().entities.get(id).unwrap().base.motion;
        assert!(jump_from_ground(&mut world, id, None));
        let after = world.context_ref().entities.get(id).unwrap().base.motion;
        after.y - before.y
    };
    // Both hops share the base power (the same next jump speed); only the extra
    // push's height differs, and the push vector is normalised before scaling, so
    // the rise gap is about 0.038.
    let adult_rise = hop_rise(false, 1.0);
    let baby_rise = hop_rise(true, 1.0);
    assert!(baby_rise < adult_rise, "the baby hop rises less");
    let height_gap = adult_rise - baby_rise;
    assert!(
        (0.03..0.05).contains(&height_gap),
        "the height gap {height_gap}"
    );
}

/// `MoveToBlockGoal.start` of the garden raid: the walk to the block above the target,
/// the try ticks cleared and the two stay draws.
#[test]
fn the_raid_garden_start_walks_and_draws_the_stay_twice() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:rabbit", AT);
    let mut goal = RaidGardenGoal::new();
    goal.block_pos = BlockPos::new(3, 63, -2);
    goal.try_ticks = 9;
    h.world.context().entity_random = JavaRandom::new(17);
    h.run(|cx| goal.start(cx));
    assert!(matches!(
        h.nav.requests.last(),
        Some(crate::entity::ai::NavRequest::MoveToPos { x, y, z, speed })
            if (*x, *y, *z, *speed) == (3.5, 64.0, -1.5, 0.7)
    ));
    let mut expected = JavaRandom::new(17);
    let first = expected.next_int(1200);
    let stay = expected.next_int(first + 1200) + 1200;
    assert_eq!((goal.try_ticks, goal.max_stay_ticks), (0, stay));
    assert_eq!(h.world.context_ref().entity_random, expected);
}
