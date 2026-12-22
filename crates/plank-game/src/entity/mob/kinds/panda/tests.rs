//! PN's focused tests (`m11d_pn`): the gene enum and its draws, the codec and synched values,
//! `finalizeSpawn`, the spawn rules, breeding genetics, the panda goals (the canuse lines),
//! the trace case and the oracle `mobdata_d` lines.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::data::DataValue;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::loot::random::{LegacyRandom, RandomSequences, RandomSource, sequence};
use crate::util::java_random::JavaRandom;
use crate::world::difficulty::DifficultyInstance;
use crate::world::memory::MemoryWorld;
use plank_items::components::equippable::EquipmentSlot;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn panda_type() -> i32 {
    crate::entity::types::type_id("minecraft:panda").unwrap()
}

fn world_with() -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:panda", AT);
    (world, id)
}

fn mob_of(world: &MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn panda_of(world: &MemoryWorld, id: i32) -> PandaData {
    match &mob_of(world, id).species {
        Species::Panda(data) => data.clone(),
        _ => panic!("not a panda"),
    }
}

fn edit_panda(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut PandaData)) {
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    let Species::Panda(data) = &mut mob.species else {
        panic!("not a panda")
    };
    f(data);
}

#[test]
fn m11d_pn_gene_ids_and_names_are_vanilla_order() {
    assert_eq!(
        Gene::ALL.map(Gene::id),
        [0, 1, 2, 3, 4, 5, 6],
        "the enum order"
    );
    for (index, gene) in Gene::ALL.into_iter().enumerate() {
        assert_eq!(gene.id(), i32::try_from(index).unwrap());
        assert_eq!(Gene::by_id(gene.id()), gene);
        assert_eq!(Gene::by_name(gene.name()), Some(gene));
    }
    assert_eq!(
        Gene::ALL.map(Gene::name),
        [
            "normal",
            "lazy",
            "worried",
            "playful",
            "brown",
            "weak",
            "aggressive"
        ]
    );
    // Out-of-range ids read normal.
    assert_eq!(Gene::by_id(-1), Gene::Normal);
    assert_eq!(Gene::by_id(7), Gene::Normal);
    assert_eq!(Gene::by_name("unknown"), None);
}

#[test]
fn m11d_pn_recessive_genes_show_only_when_both_are_equal() {
    assert!(Gene::Brown.is_recessive());
    assert!(Gene::Weak.is_recessive());
    for gene in [
        Gene::Normal,
        Gene::Lazy,
        Gene::Worried,
        Gene::Playful,
        Gene::Aggressive,
    ] {
        assert!(!gene.is_recessive());
    }
    assert_eq!(Gene::variant_from(Gene::Weak, Gene::Weak), Gene::Weak);
    assert_eq!(Gene::variant_from(Gene::Brown, Gene::Brown), Gene::Brown);
    assert_eq!(Gene::variant_from(Gene::Weak, Gene::Brown), Gene::Normal);
    assert_eq!(
        Gene::variant_from(Gene::Weak, Gene::Aggressive),
        Gene::Normal
    );
    assert_eq!(Gene::variant_from(Gene::Lazy, Gene::Normal), Gene::Lazy);
    assert_eq!(
        Gene::variant_from(Gene::Aggressive, Gene::Weak),
        Gene::Aggressive
    );
}

#[test]
fn m11d_pn_the_random_gene_maps_sixteen_draws() {
    let expected = [
        Gene::Lazy,
        Gene::Worried,
        Gene::Playful,
        Gene::Normal,
        Gene::Aggressive,
        Gene::Weak,
        Gene::Weak,
        Gene::Weak,
        Gene::Weak,
        Gene::Brown,
        Gene::Brown,
        Gene::Normal,
        Gene::Normal,
        Gene::Normal,
        Gene::Normal,
        Gene::Normal,
    ];
    for (draw, gene) in expected.into_iter().enumerate() {
        assert_eq!(Gene::from_draw(i32::try_from(draw).unwrap()), gene);
    }
    // The RandomSource path draws a bounded 16.
    let mut random = LegacyRandom::new(7);
    let mut reference = LegacyRandom::new(7);
    for _ in 0..20 {
        assert_eq!(
            Gene::random(&mut random),
            Gene::from_draw(reference.next_int_bounded(16))
        );
    }
}

#[test]
fn m11d_pn_codec_round_trips_and_reads_unknown_names_as_normal() {
    let data = PandaData {
        main_gene: Gene::Weak,
        hidden_gene: Gene::Brown,
        ..PandaData::default()
    };
    let mut nbt = Compound::new();
    data.save(&mut nbt);
    assert_eq!(nbt.string("MainGene"), Some("weak"));
    assert_eq!(nbt.string("HiddenGene"), Some("brown"));
    let mut loaded = PandaData::default();
    loaded.load(&nbt);
    assert_eq!(
        (loaded.main_gene, loaded.hidden_gene),
        (Gene::Weak, Gene::Brown)
    );
    // An absent or unknown name reads normal.
    let mut loaded = PandaData {
        main_gene: Gene::Lazy,
        hidden_gene: Gene::Playful,
        ..PandaData::default()
    };
    loaded.load(&Compound::new());
    assert_eq!(
        (loaded.main_gene, loaded.hidden_gene),
        (Gene::Normal, Gene::Normal)
    );
    let mut nbt = Compound::new();
    nbt.insert("MainGene", Tag::String("unknown".to_owned()));
    let mut loaded = PandaData::default();
    loaded.load(&nbt);
    assert_eq!(loaded.main_gene, Gene::Normal);
    assert_eq!(KEYS, &["MainGene", "HiddenGene"][..]);
}

#[test]
fn m11d_pn_flags_counters_and_attributes() {
    let mut data = PandaData::default();
    data.sit(true);
    data.roll(true);
    data.set_on_back(true);
    data.sneeze(true);
    data.sneeze_counter = 5;
    assert_eq!(
        data.flags,
        FLAG_SIT | FLAG_ROLL | FLAG_ON_BACK | FLAG_SNEEZE
    );
    assert!(data.is_sitting() && data.is_rolling() && data.is_on_back() && data.is_sneezing());
    data.sneeze(false);
    assert_eq!(data.sneeze_counter, 0, "clearing resets the counter");
    data.eat(true);
    assert!(data.is_eating());
    data.eat_counter = 7;
    data.eat(false);
    assert_eq!(data.eat_counter, 0);
    // A weak variant sets max health, a lazy one the speed; setting a base never resets it.
    let mut attributes = crate::attribute::map::AttributeMap::default();
    let weak = PandaData {
        main_gene: Gene::Weak,
        hidden_gene: Gene::Weak,
        ..PandaData::default()
    };
    weak.set_attributes(&mut attributes);
    assert_eq!(attributes.base("minecraft:max_health"), 10.0);
    let lazy = PandaData {
        main_gene: Gene::Lazy,
        ..PandaData::default()
    };
    lazy.set_attributes(&mut attributes);
    assert_eq!(
        attributes.base("minecraft:movement_speed"),
        f64::from(0.07_f32)
    );
    PandaData::default().set_attributes(&mut attributes);
    assert_eq!(attributes.base("minecraft:max_health"), 10.0, "never reset");
    assert_eq!(
        attributes.base("minecraft:movement_speed"),
        f64::from(0.07_f32)
    );
}

#[test]
fn m11d_pn_sync_writes_the_non_default_values() {
    let type_id = panda_type();
    let slot = |name| crate::entity::data::index(type_id, name).unwrap();
    let data = PandaData {
        main_gene: Gene::Aggressive,
        hidden_gene: Gene::Weak,
        unhappy_counter: 3,
        sneeze_counter: 2,
        eat_counter: 1,
        flags: FLAG_SIT,
        ..PandaData::default()
    };
    let mut synched = SynchedData::default();
    sync_data(type_id, &data, &mut synched);
    assert_eq!(synched.get(slot("MAIN_GENE_ID")), Some(&DataValue::Byte(6)));
    assert_eq!(
        synched.get(slot("HIDDEN_GENE_ID")),
        Some(&DataValue::Byte(5))
    );
    assert_eq!(
        synched.get(slot("UNHAPPY_COUNTER")),
        Some(&DataValue::Int(3))
    );
    assert_eq!(
        synched.get(slot("SNEEZE_COUNTER")),
        Some(&DataValue::Int(2))
    );
    assert_eq!(synched.get(slot("EAT_COUNTER")), Some(&DataValue::Int(1)));
    assert_eq!(
        synched.get(slot("DATA_ID_FLAGS")),
        Some(&DataValue::Byte(8))
    );
    // Defaults stay unset.
    let mut synched = SynchedData::default();
    sync_data(type_id, &PandaData::default(), &mut synched);
    assert_eq!(synched.get(slot("MAIN_GENE_ID")), None);
    assert_eq!(synched.get(slot("DATA_ID_FLAGS")), None);
}

/// A panda finalized at `difficulty` with `seed`, added to the world.
fn finalized_panda(difficulty: i32, seed: i64) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = difficulty;
    world.context().environment.day_time = 18_000;
    let mut entity = spawn::create(&mut world, panda_type(), Vec3::new(64.5, 64.0, 64.5));
    entity.base.yaw = 0.0;
    entity.base.old_yaw = 0.0;
    world.context().random = LegacyRandom::new(seed);
    world.context().entity_random = JavaRandom::new(seed + 1000);
    let local = DifficultyInstance::at(&world, BlockPos::new(64, 64, 64));
    spawn::finalize_with(
        &mut world,
        &mut entity,
        SpawnReason::Natural,
        &mut SpawnGroupData::default(),
        local,
    );
    let id = crate::entity::add_fresh_entity(&mut world, entity);
    (world, id)
}

/// The oracle's `S panda <difficulty> <seed>` fields: genes, follow-range modifier amount, mob
/// random's next long and level random's next long. The `lr` hex is Java's `nextLong` text,
/// whose upper half borrows when the lower int is negative (the Rust codec keeps the same
/// signed arithmetic).
#[allow(clippy::unreadable_literal)]
const PANDA_S: [(i64, Gene, Gene, f64, u64, u64); 6] = [
    (
        0,
        Gene::Normal,
        Gene::Normal,
        -0.04558178396158979,
        0xb5ceadaf3f35da2f,
        0x1df4250298f8ba3e,
    ),
    (
        1,
        Gene::Normal,
        Gene::Worried,
        0.023241731675458357,
        0xb5c8cec1841525cf,
        0xa8ab85dcf7bed9d5,
    ),
    (
        2,
        Gene::Normal,
        Gene::Aggressive,
        0.04647118476431395,
        0xb5da6b88b57742ef,
        0x885634ddb6c7b0f,
    ),
    (
        3,
        Gene::Normal,
        Gene::Weak,
        4.4470211276044573E-4,
        0xb5d48c9bfa568e8f,
        0x933cc4283a329aa6,
    ),
    (
        4,
        Gene::Normal,
        Gene::Normal,
        1.2276875204400684E-5,
        0xb5b731fb52b308af,
        0x48d1a86c1411389c,
    ),
    (
        5,
        Gene::Normal,
        Gene::Playful,
        -0.04601420919914583,
        0xb5b1530d9792544f,
        0xd389094772d75834,
    ),
];

#[test]
fn m11d_pn_finalize_draws_the_two_genes_then_the_mob_part() {
    for difficulty in [1, 2, 3] {
        for (seed, main, hidden, amount, mr, lr) in PANDA_S {
            let (mut world, id) = finalized_panda(difficulty, seed);
            let data = panda_of(&world, id);
            assert_eq!(data.main_gene, main, "seed {seed} main");
            assert_eq!(data.hidden_gene, hidden, "seed {seed} hidden");
            // setAttributes only touches a weak or lazy variant; these genes are neither.
            let mob = mob_of(&world, id);
            let follow = mob
                .living
                .attributes
                .modifier("minecraft:follow_range", "minecraft:random_spawn_bonus")
                .unwrap();
            assert_eq!(follow.amount, amount, "seed {seed} follow range");
            assert_eq!(
                world.context().entity_random.next_long().cast_unsigned(),
                mr,
                "seed {seed} mob random"
            );
            assert_eq!(
                world.context().random.next_long().cast_unsigned(),
                lr,
                "seed {seed} level random"
            );
            // The genes are drawn first: two bounded 16s.
            let mut reference = LegacyRandom::new(seed);
            let expected_main = Gene::from_draw(reference.next_int_bounded(16));
            let expected_hidden = Gene::from_draw(reference.next_int_bounded(16));
            assert_eq!(
                (expected_main, expected_hidden),
                (main, hidden),
                "seed {seed}"
            );
        }
    }
}

#[test]
fn m11d_pn_a_fresh_panda_picks_up_loot() {
    let (world, id) = world_with();
    assert!(mob_of(&world, id).mob.can_pick_up_loot);
    assert!(mob_of(&world, id).mob.ageable.is_some(), "an ageable mob");
}

#[test]
fn m11d_pn_spawn_rules_are_the_animal_and_walk_target_rules() {
    let mut world = MemoryWorld::new();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    let mycelium = plank_data::blocks::default_state("minecraft:mycelium").unwrap();
    let at = BlockPos::new(8, 64, 8);
    world.put(BlockPos::new(8, 63, 8), grass);
    world.set_sky_light(at, 15);
    assert!(check_spawn_rules(&world, SpawnReason::Natural, at));
    // A non-animal floor fails the type rule.
    world.put(BlockPos::new(8, 63, 8), mycelium);
    assert!(!check_spawn_rules(&world, SpawnReason::Natural, at));
    // Darkness fails it too.
    world.put(BlockPos::new(8, 63, 8), grass);
    world.set_sky_light(at, 3);
    assert!(!check_spawn_rules(&world, SpawnReason::Natural, at));
    // The walk target value: a grass floor is 10, else the light cost.
    assert!(check_mob_spawn_rules(&world, at));
    world.put(BlockPos::new(8, 63, 8), mycelium);
    assert_eq!(
        check_mob_spawn_rules(&world, at),
        crate::entity::ai::random_pos::light_cost(&world, at) >= 0.0
    );
}

#[test]
fn m11d_pn_is_food_is_the_panda_food_tag() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let item = |name: &str| plank_items::ItemId::from_name(name).unwrap();
    assert!(is_food(item("minecraft:bamboo")));
    // Cake is not breeding food, only eatable from the ground.
    assert!(!is_food(item("minecraft:cake")));
    assert!(item_tagged(
        item("minecraft:cake"),
        "minecraft:panda_eats_from_ground"
    ));
    assert!(!is_food(item("minecraft:apple")));
    assert!(crate::entity::mob::kinds::is_food(
        panda_type(),
        item("minecraft:bamboo")
    ));
}

#[test]
fn m11d_pn_sounds_follow_the_variant() {
    let (mut world, id) = world_with();
    let ambient = |world: &MemoryWorld| {
        crate::entity::mob::kinds::sounds(mob_of(world, id), panda_type()).ambient
    };
    let plain = ambient(&world);
    assert!(plain.is_some());
    edit_panda(&mut world, id, |data| data.main_gene = Gene::Worried);
    let worried = ambient(&world);
    assert!(worried.is_some());
    assert_ne!(plain, worried);
    edit_panda(&mut world, id, |data| data.main_gene = Gene::Aggressive);
    let aggressive = ambient(&world);
    assert!(aggressive.is_some());
    assert_ne!(plain, aggressive);
    assert_ne!(worried, aggressive);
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

/// The oracle's parent genes of a panda breed case (`BreedGolden.configure`).
fn parent_genes(seed: i64, first: bool) -> (Gene, Gene) {
    let k = usize::try_from((seed + if first { 0 } else { 17 }).rem_euclid(64)).unwrap();
    (
        Gene::ALL[k % 7],
        Gene::ALL[(k / 7 + if first { 1 } else { 4 }) % 7],
    )
}

/// The oracle's child fields of `breed.digest`'s `panda:<seed>` cases: `(seed, main, hidden,
/// weak, lazy)`, the child's random seeded to `pc` before the gene mix.
#[allow(clippy::unreadable_literal)]
const PANDA_BREED: [(i64, Gene, Gene, bool, bool); 64] = [
    (0, Gene::Lazy, Gene::Aggressive, false, true),
    (1, Gene::Brown, Gene::Lazy, false, false),
    (2, Gene::Aggressive, Gene::Worried, false, false),
    (3, Gene::Playful, Gene::Aggressive, false, false),
    (4, Gene::Brown, Gene::Normal, false, false),
    (5, Gene::Normal, Gene::Weak, false, false),
    (6, Gene::Aggressive, Gene::Worried, false, false),
    (7, Gene::Worried, Gene::Normal, false, false),
    (8, Gene::Brown, Gene::Worried, false, false),
    (9, Gene::Worried, Gene::Normal, false, false),
    (10, Gene::Playful, Gene::Normal, false, false),
    (11, Gene::Worried, Gene::Normal, false, false),
    (12, Gene::Weak, Gene::Lazy, false, false),
    (13, Gene::Lazy, Gene::Aggressive, false, true),
    (14, Gene::Lazy, Gene::Playful, false, true),
    (15, Gene::Playful, Gene::Lazy, false, false),
    (16, Gene::Worried, Gene::Lazy, false, false),
    (17, Gene::Aggressive, Gene::Playful, false, false),
    (18, Gene::Worried, Gene::Brown, false, false),
    (19, Gene::Playful, Gene::Lazy, false, false),
    (20, Gene::Playful, Gene::Worried, false, false),
    (21, Gene::Worried, Gene::Normal, false, false),
    (22, Gene::Lazy, Gene::Brown, false, true),
    (23, Gene::Weak, Gene::Worried, false, false),
    (24, Gene::Brown, Gene::Aggressive, false, false),
    (25, Gene::Normal, Gene::Brown, false, false),
    (26, Gene::Lazy, Gene::Brown, false, true),
    (27, Gene::Worried, Gene::Brown, false, false),
    (28, Gene::Playful, Gene::Weak, false, false),
    (29, Gene::Weak, Gene::Brown, false, false),
    (30, Gene::Worried, Gene::Playful, false, false),
    (31, Gene::Playful, Gene::Aggressive, false, false),
    (32, Gene::Weak, Gene::Brown, false, false),
    (33, Gene::Weak, Gene::Lazy, false, false),
    (34, Gene::Brown, Gene::Weak, false, false),
    (35, Gene::Aggressive, Gene::Playful, false, false),
    (36, Gene::Lazy, Gene::Brown, false, true),
    (37, Gene::Worried, Gene::Brown, false, false),
    (38, Gene::Aggressive, Gene::Aggressive, false, false),
    (39, Gene::Aggressive, Gene::Weak, false, false),
    (40, Gene::Weak, Gene::Weak, true, false),
    (41, Gene::Aggressive, Gene::Weak, false, false),
    (42, Gene::Playful, Gene::Normal, false, false),
    (43, Gene::Brown, Gene::Lazy, false, false),
    (44, Gene::Weak, Gene::Normal, false, false),
    (45, Gene::Aggressive, Gene::Playful, false, false),
    (46, Gene::Aggressive, Gene::Normal, false, false),
    (47, Gene::Normal, Gene::Normal, false, false),
    (48, Gene::Normal, Gene::Lazy, false, false),
    (49, Gene::Normal, Gene::Worried, false, false),
    (50, Gene::Lazy, Gene::Brown, false, true),
    (51, Gene::Weak, Gene::Worried, false, false),
    (52, Gene::Weak, Gene::Playful, false, false),
    (53, Gene::Brown, Gene::Brown, false, false),
    (54, Gene::Weak, Gene::Weak, true, false),
    (55, Gene::Lazy, Gene::Aggressive, false, true),
    (56, Gene::Weak, Gene::Worried, false, false),
    (57, Gene::Lazy, Gene::Playful, false, true),
    (58, Gene::Worried, Gene::Weak, false, false),
    (59, Gene::Weak, Gene::Playful, false, false),
    (60, Gene::Worried, Gene::Weak, false, false),
    (61, Gene::Lazy, Gene::Worried, false, true),
    (62, Gene::Worried, Gene::Aggressive, false, false),
    (63, Gene::Normal, Gene::Worried, false, false),
];

/// The oracle's per-entity randoms: the child's (`pc`) and each parent's (`pa`, `pb`).
struct OracleRandoms<'a> {
    child: &'a mut JavaRandom,
    a: &'a mut JavaRandom,
    b: &'a mut JavaRandom,
}

impl GeneRandom for OracleRandoms<'_> {
    fn child(&mut self) -> &mut JavaRandom {
        self.child
    }

    fn parent(&mut self, index: usize) -> &mut JavaRandom {
        if index == 0 { self.a } else { self.b }
    }
}

#[test]
fn m11d_pn_breed_genes_match_the_oracle() {
    for (seed, main, hidden, weak, lazy) in PANDA_BREED {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:panda", AT);
        let (parent_a, parent_b) = (parent_genes(seed, true), parent_genes(seed, false));
        let mut random_a = JavaRandom::new(mix(seed, 1));
        let mut random_b = JavaRandom::new(mix(seed, 2));
        let mut random_child = JavaRandom::new(mix(seed, 5));
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob")
        };
        let mut randoms = OracleRandoms {
            child: &mut random_child,
            a: &mut random_a,
            b: &mut random_b,
        };
        set_gene_from_parents(&mut randoms, mob, parent_a, Some(parent_b));
        let data = match &mob.species {
            Species::Panda(data) => data.clone(),
            _ => panic!("not a panda"),
        };
        assert_eq!(
            (data.main_gene, data.hidden_gene),
            (main, hidden),
            "seed {seed}"
        );
        assert_eq!(data.is_weak(), weak, "seed {seed} weak");
        assert_eq!(data.is_lazy(), lazy, "seed {seed} lazy");
        // setAttributes of the child then creates exactly those instances.
        data.set_attributes(&mut mob.living.attributes);
        assert_eq!(
            mob.living
                .attributes
                .instance("minecraft:max_health")
                .is_some(),
            weak,
            "seed {seed}"
        );
        assert_eq!(
            mob.living
                .attributes
                .instance("minecraft:movement_speed")
                .is_some(),
            lazy,
            "seed {seed}"
        );
    }
}

#[test]
fn m11d_pn_a_single_parent_mixes_with_a_random_gene() {
    // The one-parent branch draws a boolean, one of the parent's genes and a fresh gene,
    // then the two mutations; with the shared random every draw is the one stream.
    let mut random = JavaRandom::new(11);
    let mut reference = JavaRandom::new(11);
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:panda", AT);
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    set_gene_from_parents(
        &mut SharedRandom(&mut random),
        mob,
        (Gene::Playful, Gene::Worried),
        None,
    );
    let first = reference.next_boolean();
    let picked = if reference.next_boolean() {
        Gene::Playful
    } else {
        Gene::Worried
    };
    let fresh = Gene::from_draw(reference.next_int(16));
    let (mut main, mut hidden) = if first {
        (picked, fresh)
    } else {
        (fresh, picked)
    };
    if reference.next_int(32) == 0 {
        main = Gene::from_draw(reference.next_int(16));
    }
    if reference.next_int(32) == 0 {
        hidden = Gene::from_draw(reference.next_int(16));
    }
    let (got_main, got_hidden) = match &mob.species {
        Species::Panda(data) => (data.main_gene, data.hidden_gene),
        _ => panic!("not a panda"),
    };
    assert_eq!((got_main, got_hidden), (main, hidden));
    assert_eq!(random.next_int_unbounded(), reference.next_int_unbounded());
}

// =============================================================================================
// The canuse case (dt_flat:panda:24)
// =============================================================================================

/// The oracle's `canuse panda` lines: priority, class, flags, canUse and the next int.
#[allow(clippy::unreadable_literal)]
const PANDA_CANUSE: [(i32, &str, &str, bool, u32); 16] = [
    (0, "FloatGoal", "[JUMP]", false, 0xc072_bb10),
    (2, "PandaPanicGoal", "[MOVE]", false, 0xc072_bb10),
    (2, "PandaBreedGoal", "[MOVE, LOOK]", false, 0xc072_bb10),
    (3, "PandaAttackGoal", "[MOVE, LOOK]", false, 0xc072_bb10),
    (4, "TemptGoal", "[MOVE, LOOK]", false, 0xc072_bb10),
    (6, "PandaAvoidGoal", "[MOVE]", false, 0xc072_bb10),
    (6, "PandaAvoidGoal", "[MOVE]", false, 0xc072_bb10),
    (7, "PandaSitGoal", "[MOVE]", false, 0xc072_bb10),
    (8, "PandaLieOnBackGoal", "[]", false, 0xc072_bb10),
    (8, "PandaSneezeGoal", "[]", false, 0xc072_bb10),
    (9, "PandaLookAtPlayerGoal", "[LOOK]", false, 0x6a7c_c842),
    (
        10,
        "RandomLookAroundGoal",
        "[MOVE, LOOK]",
        false,
        0x6a7c_c842,
    ),
    (
        12,
        "PandaRollGoal",
        "[MOVE, LOOK, JUMP]",
        false,
        0xc072_bb10,
    ),
    (13, "FollowParentGoal", "[]", false, 0xc072_bb10),
    (
        14,
        "WaterAvoidingRandomStrollGoal",
        "[MOVE]",
        false,
        0x6a7c_c842,
    ),
    (1, "PandaHurtByTargetGoal", "[TARGET]", false, 0xc072_bb10),
];

#[test]
fn m11d_pn_canuse_lines_match_the_oracle() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:panda", AT);
    let goals: Vec<(i32, GoalKind)> = match &h.world.context_ref().entities.get(h.id).unwrap().kind
    {
        EntityKind::Mob(mob) => {
            let ai = mob.ai.as_ref().unwrap();
            ai.goals
                .goals
                .iter()
                .chain(ai.targets.goals.iter())
                .map(|wrapped| (wrapped.priority, wrapped.goal.clone()))
                .collect()
        }
        _ => panic!("not a mob"),
    };
    assert_eq!(goals.len(), PANDA_CANUSE.len(), "the goal list");
    let mut actual = Vec::new();
    h.run(|cx| {
        for (priority, mut goal) in goals.clone() {
            *cx.mob.e() = JavaRandom::new(312);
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
    for (got, want) in actual.iter().zip(PANDA_CANUSE.iter()) {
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

// =============================================================================================
// The trace case (dt_flat:panda:5)
// =============================================================================================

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
fn m11d_pn_trace_lines_match_the_oracle() {
    const DT_FLAT: &str = include_str!("../../../ai/testdata/dt_flat.fx");
    const DIGEST: &str = include_str!("../../../ai/testdata/trace_d.digest");
    let expected = |key: &str| {
        DIGEST.lines().find_map(|entry| {
            let (entry_key, hash) = entry.rsplit_once(' ')?;
            (entry_key == key).then(|| hash.to_owned())
        })
    };
    let actual = crate::entity::mob::trace::run_case_in(&[DT_FLAT], "dt_flat", 5);
    assert!(!actual.is_empty(), "the panda trace case runs");
    let mut matched = 0;
    for (tick, line) in actual.iter().enumerate() {
        let key = format!("dt_flat:panda:5:{tick}");
        let Some(want) = expected(&key) else {
            break;
        };
        let line = sort_goal_lists(line);
        assert_eq!(sha16(line.as_bytes()), want, "{key}\n  plank: {line}");
        matched += 1;
    }
    assert_eq!(matched, 101, "dt_flat:panda:5");
}

// =============================================================================================
// The mobdata_d lines
// =============================================================================================

#[test]
fn m11d_pn_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, spawn_line};

    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"panda") {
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
        assert_eq!(sha16(line.as_bytes()), expected, "{key}\n  plank: {line}");
    }
    assert_eq!(checked, 20, "the panda A, N and S lines");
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

// =============================================================================================
// Behaviour
// =============================================================================================

#[test]
fn m11d_pn_eating_ends_and_clears_a_from_ground_item() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:panda", AT);
    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    h.run(|cx| {
        super::update(cx.mob, |data| {
            data.sit(true);
            data.eat(true);
            data.eat_counter = 101;
        });
        cx.mob.mob_mut().mob.equipment.set(
            EquipmentSlot::Mainhand,
            plank_items::ItemStack::of(bamboo, 1),
        );
    });
    // The 1-in-20 roll after the particle draws (101 is not a multiple of 5, so the eat
    // sound draws nothing first).
    let seed = (0..1000)
        .find(|candidate| JavaRandom::new(*candidate).next_int(20) == 1)
        .expect("a hitting seed");
    h.run(|cx| {
        *cx.mob.e() = JavaRandom::new(seed);
        super::tick(cx.mob);
    });
    let data = panda_of(&h.world, h.id);
    assert!(!data.is_eating(), "the roll ended the eating");
    assert!(!data.is_sitting(), "from-ground food stands it up");
    assert!(
        mob_of(&h.world, h.id)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .is_empty(),
        "the hand is cleared"
    );
}

#[test]
fn m11d_pn_a_worried_panda_sits_in_a_thunderstorm_and_stands_after() {
    let (mut world, id) = world_with();
    edit_panda(&mut world, id, |data| {
        data.main_gene = Gene::Worried;
        data.hidden_gene = Gene::Worried;
    });
    world.context().environment.thundering = true;
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        tick(&mut cx);
    }
    let data = panda_of(&world, id);
    assert!(data.is_sitting(), "scared pandas sit");
    assert!(!data.is_eating());
    world.context().environment.thundering = false;
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        tick(&mut cx);
    }
    assert!(!panda_of(&world, id).is_sitting(), "not eating: stands up");
}

#[test]
fn m11d_pn_a_baby_rolls_when_the_block_in_front_is_air() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:panda", AT);
    h.run(|cx| {
        cx.mob.mob_mut().mob.ageable.as_mut().unwrap().age = -24_000;
        cx.mob.base_mut().on_ground = true;
    });
    let mut goal = PandaRollGoal;
    h.run(|cx| {
        assert!(goal.can_use(cx), "a baby on the ground with air in front");
        goal.start(cx);
    });
    assert!(panda_of(&h.world, h.id).is_rolling());
}

#[test]
fn m11d_pn_the_sit_goal_sits_with_food_and_drops_it() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:panda", AT);
    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    h.run(|cx| {
        cx.mob.mob_mut().mob.equipment.set(
            EquipmentSlot::Mainhand,
            plank_items::ItemStack::of(bamboo, 1),
        );
    });
    let mut goal = PandaSitGoal::default();
    h.run(|cx| {
        assert!(goal.can_use(cx));
        goal.start(cx);
        assert!(super::panda_data(cx.mob).unwrap().is_sitting());
    });
    h.run(|cx| {
        goal.stop(cx);
    });
    assert!(!panda_of(&h.world, h.id).is_sitting());
    assert!(
        mob_of(&h.world, h.id)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .is_empty()
    );
    assert!(goal.cooldown > 0, "the wait after dropping the item");
}

/// The sneeze gift is one slime ball in 700 (`gameplay/panda_sneeze`: the ball at
/// weight 1 against an empty entry at weight 699, picked by `nextInt(700)` of the
/// table's own sequence): over 700 sneezes the panda drops exactly the sequence's
/// zeroes, not one ball per sneeze.
#[test]
fn m11d_pn_a_sneeze_drops_a_slime_ball_once_in_700() {
    let (mut world, id) = world_with();
    world.context().loot_sequences = RandomSequences::new(7);
    let mut mirror = sequence(7, "minecraft:gameplay/panda_sneeze");
    let mut expected = 0;
    for _ in 0..700 {
        edit_panda(&mut world, id, |data| {
            data.sneeze(true);
            data.sneeze_counter = 20;
        });
        {
            let mut players = NoPlayers;
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            tick(&mut cx);
        }
        if mirror.next_int_bounded(700) == 0 {
            expected += 1;
        }
    }
    let data = panda_of(&world, id);
    assert!(!data.is_sneezing());
    assert_eq!(data.sneeze_counter, 0);
    let items = world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| matches!(entity.kind, EntityKind::Item(_)))
        .count();
    assert_eq!(items, expected, "the panda_sneeze gift over 700 sneezes");
}

/// The panda's `R` lines in the `ds_` fixtures of `d_spawn.fx` hash to `spawn_d.digest`.
#[test]
fn m11d_pn_spawn_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };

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
            for name in options["types"].split(',').filter(|name| *name == "panda") {
                for seed in options["seeds"].split(',') {
                    let seed: i64 = seed.parse().unwrap();
                    let key = format!("R {} {idx} {name} {seed}", f.name);
                    let Some(hash) = expected.get(key.as_str()) else {
                        continue;
                    };
                    let pos = BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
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
    assert_eq!(checked, 6, "panda, 3 fixtures, 2 seeds");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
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

/// The oracle level of a `ds_` fixture: the fixture built, its biome everywhere, sea level
/// -63, normal difficulty at day time 18000, lit.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> MemoryWorld {
    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    for x in (0..=192).step_by(16) {
        for z in (0..=160).step_by(16) {
            let pos = BlockPos::new(x, 0, z);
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

// =============================================================================================
// More behaviour: eating, lying, hurting and the food interaction
// =============================================================================================

/// A world with the player `PLAYER` holding `hand` and one panda.
const PLAYER: i32 = 5;

fn world_with_player(hand: plank_items::ItemId) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = hand;
    world.add_player(facts);
    let id = world.add_mob("minecraft:panda", AT);
    (world, id)
}

#[test]
fn m11d_pn_bamboo_on_an_adult_in_love_makes_it_sit_hold_and_eat_it() {
    use crate::interaction::use_on::{InteractionResult, SwingSource};

    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    let (mut world, id) = world_with_player(bamboo);
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    mob.mob.ageable.as_mut().unwrap().in_love = 600;
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert_eq!(
            interact(&mut cx, PLAYER, Hand::Main),
            InteractionResult::Success(SwingSource::Server)
        );
    }
    let data = panda_of(&world, id);
    assert!(data.is_sitting(), "the food makes it sit");
    assert!(data.is_eating(), "and eat");
    let hand = mob_of(&world, id)
        .mob
        .equipment
        .get(EquipmentSlot::Mainhand);
    assert_eq!(hand.item().name(), "minecraft:bamboo");
}

#[test]
fn m11d_pn_bamboo_grows_a_baby_up() {
    use crate::interaction::use_on::{InteractionResult, SwingSource};

    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    let (mut world, id) = world_with_player(bamboo);
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    mob.mob.ageable.as_mut().unwrap().age = -24_000;
    let age = {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert_eq!(
            interact(&mut cx, PLAYER, Hand::Main),
            InteractionResult::Success(SwingSource::Client)
        );
        crate::entity::mob::breeding::age(cx.mob())
    };
    assert!(age > -24_000, "fed, it grows: {age}");
}

#[test]
fn m11d_pn_a_hurt_stands_a_sitting_panda_up() {
    let (mut world, id) = world_with();
    edit_panda(&mut world, id, |data| data.sit(true));
    let source = crate::living::damage::DamageSource::of("minecraft:mob_attack");
    let _ = crate::entity::mob::kinds::before_hurt(&mut world, id, &source, 1.0);
    assert!(!panda_of(&world, id).is_sitting());
}

#[test]
fn m11d_pn_lie_on_back_only_for_a_lazy_panda() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:panda", AT);
    let mut goal = PandaLieOnBackGoal::default();
    h.run(|cx| {
        cx.mob.base_mut().tick_count = 1;
        *cx.mob.e() = JavaRandom::new(1);
        assert!(!goal.can_use(cx), "not lazy: no roll");
        super::update(cx.mob, |data| data.main_gene = Gene::Lazy);
    });
    // reducedTickDelay(400) = 200.
    let seed = (0..10_000)
        .find(|seed| JavaRandom::new(*seed).next_int(200) == 1)
        .unwrap();
    h.run(|cx| {
        *cx.mob.e() = JavaRandom::new(seed);
        assert!(goal.can_use(cx));
        goal.start(cx);
    });
    assert!(panda_of(&h.world, h.id).is_on_back());
}

#[test]
fn m11d_pn_eating_starts_after_the_sitting_roll() {
    use crate::entity::ai::test_support::Harness;

    let mut h = Harness::new("minecraft:panda", AT);
    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    h.run(|cx| {
        super::update(cx.mob, |data| data.sit(true));
        cx.mob.mob_mut().mob.equipment.set(
            EquipmentSlot::Mainhand,
            plank_items::ItemStack::of(bamboo, 1),
        );
    });
    let seed = (0..10_000)
        .find(|seed| JavaRandom::new(*seed).next_int(80) == 1)
        .unwrap();
    h.run(|cx| {
        *cx.mob.e() = JavaRandom::new(seed);
        super::tick(cx.mob);
    });
    assert!(panda_of(&h.world, h.id).is_eating());
}

#[test]
fn m11d_pn_picks_up_ground_food_only_with_an_empty_hand() {
    let (mut world, id) = world_with();
    let item = |name: &str| plank_items::ItemId::from_name(name).unwrap();
    let stack = |item| plank_items::ItemStack::of(item, 2);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert!(can_pick_up_and_eat_item(
        &cx,
        &stack(item("minecraft:bamboo"))
    ));
    assert!(can_pick_up_and_eat_item(
        &cx,
        &stack(item("minecraft:cake"))
    ));
    assert!(!can_pick_up_and_eat_item(
        &cx,
        &stack(item("minecraft:apple"))
    ));
    assert!(pick_up_item(&mut cx, &stack(item("minecraft:bamboo"))));
    assert_eq!(
        cx.mob().mob.equipment.get(EquipmentSlot::Mainhand).count(),
        2,
        "the whole stack"
    );
    assert_eq!(
        cx.mob().mob.drop_chances.get(EquipmentSlot::Mainhand),
        2.0,
        "a guaranteed drop"
    );
    assert!(
        !can_pick_up_and_eat_item(&cx, &stack(item("minecraft:cake"))),
        "the hand is full"
    );
}

// =============================================================================================
// Structure pins: the precedences and draw orders the behaviour rests on
// =============================================================================================

#[test]
fn m11d_pn_a_scared_panda_refuses_food_before_the_on_back_answer() {
    use crate::interaction::use_on::InteractionResult;

    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    let (mut world, id) = world_with_player(bamboo);
    edit_panda(&mut world, id, |data| {
        data.main_gene = Gene::Worried;
        data.hidden_gene = Gene::Worried;
        data.set_on_back(true);
    });
    world.context().environment.thundering = true;
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert_eq!(
            interact(&mut cx, PLAYER, Hand::Main),
            InteractionResult::PassNoSuper,
            "a scared panda refuses without calling its super"
        );
    }
    let data = panda_of(&world, id);
    assert!(
        data.is_on_back(),
        "the scared answer comes first: still on its back"
    );
    assert!(!data.is_sitting() && !data.is_eating());
}

/// A scared (worried, thundering) adult panda clicked with bamboo goes nowhere:
/// the dispatcher's breeding fallback must not run (`Panda.mobInteract` returns
/// `PASS` without its super), so it neither falls in love nor eats.
#[test]
fn m11d_pn_a_scared_panda_is_not_fed_into_love() {
    use crate::interaction::use_on::InteractionResult;

    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    let (mut world, id) = world_with_player(bamboo);
    edit_panda(&mut world, id, |data| {
        data.main_gene = Gene::Worried;
        data.hidden_gene = Gene::Worried;
    });
    world.context().environment.thundering = true;
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert_eq!(
            crate::entity::mob::kinds::interact(&mut cx, PLAYER, Hand::Main),
            InteractionResult::Pass
        );
    }
    assert_eq!(
        mob_of(&world, id)
            .mob
            .ageable
            .map_or(-1, |ageable| ageable.in_love),
        0,
        "the scared panda did not fall in love"
    );
    assert!(!panda_of(&world, id).is_eating(), "and did not eat");
}

#[test]
fn m11d_pn_offering_food_to_a_panda_on_its_back_only_stands_it_up() {
    use crate::interaction::use_on::{InteractionResult, SwingSource};

    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    let (mut world, id) = world_with_player(bamboo);
    edit_panda(&mut world, id, |data| data.set_on_back(true));
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert_eq!(
            interact(&mut cx, PLAYER, Hand::Main),
            InteractionResult::SuccessWithoutItem(SwingSource::Client),
            "waking a panda on its back does not use the offered item"
        );
    }
    let data = panda_of(&world, id);
    assert!(!data.is_on_back() && !data.is_sitting() && !data.is_eating());
    assert!(
        mob_of(&world, id)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .is_empty(),
        "no snack was taken up"
    );
}

#[test]
fn m11d_pn_the_snack_swap_drops_the_old_stack_except_for_a_creative_player() {
    use crate::interaction::use_on::{InteractionResult, SwingSource};

    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    let cake = plank_items::ItemId::from_name("minecraft:cake").unwrap();
    for creative in [false, true] {
        let mut world = MemoryWorld::new();
        let mut facts = crate::world::PlayerFacts::standing(PLAYER, AT);
        facts.hands[0] = bamboo;
        facts.game_mode = if creative {
            plank_types::GameMode::Creative
        } else {
            plank_types::GameMode::Survival
        };
        world.add_player(facts);
        let id = world.add_mob("minecraft:panda", AT);
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob")
        };
        mob.mob.ageable.as_mut().unwrap().in_love = 600;
        mob.mob
            .equipment
            .set(EquipmentSlot::Mainhand, plank_items::ItemStack::of(cake, 2));
        {
            let mut players = NoPlayers;
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id,
            };
            assert_eq!(
                interact(&mut cx, PLAYER, Hand::Main),
                InteractionResult::Success(SwingSource::Server),
                "creative={creative}"
            );
        }
        let hand = mob_of(&world, id)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand);
        assert_eq!(hand.item(), bamboo, "the offered snack is in hand");
        assert_eq!(hand.count(), 1);
        let dropped: Vec<_> = world
            .context_ref()
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::Item(item) => Some(item.stack()),
                _ => None,
            })
            .collect();
        if creative {
            assert!(
                dropped.is_empty(),
                "creative hands give the old stack back for free"
            );
        } else {
            assert_eq!(dropped.len(), 1, "the old stack lands in the world");
            assert_eq!(dropped[0].item(), cake);
            assert_eq!(dropped[0].count(), 2);
        }
    }
}

#[test]
fn m11d_pn_gene_mix_draw_order_is_pinned_for_both_parent_counts() {
    // One shared stream for every role: the branch boolean first, then the two
    // gene draws in main-before-hidden order, then the two mutation rolls, each
    // redrawing only on a zero. The reference here spells that order out; the
    // stream equality at the end pins the draws the genes do not show.
    fn reference(
        stream: &mut JavaRandom,
        first_pair: (Gene, Gene),
        second_pair: Option<(Gene, Gene)>,
    ) -> (Gene, Gene) {
        fn pick(stream: &mut JavaRandom, pair: (Gene, Gene)) -> Gene {
            if stream.next_boolean() {
                pair.0
            } else {
                pair.1
            }
        }
        let branch = stream.next_boolean();
        let (mut main, mut hidden) = match second_pair {
            None => {
                if branch {
                    let chosen = pick(stream, first_pair);
                    (chosen, Gene::from_draw(stream.next_int(16)))
                } else {
                    let fresh = Gene::from_draw(stream.next_int(16));
                    (fresh, pick(stream, first_pair))
                }
            }
            Some(pair) => {
                if branch {
                    (pick(stream, first_pair), pick(stream, pair))
                } else {
                    (pick(stream, pair), pick(stream, first_pair))
                }
            }
        };
        if stream.next_int(32) == 0 {
            main = Gene::from_draw(stream.next_int(16));
        }
        if stream.next_int(32) == 0 {
            hidden = Gene::from_draw(stream.next_int(16));
        }
        (main, hidden)
    }

    let first_pair = (Gene::Playful, Gene::Worried);
    let second_pair = Some((Gene::Lazy, Gene::Brown));
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:panda", AT);
    for seed in 0..128_i64 {
        for with_second in [true, false] {
            let second = if with_second { second_pair } else { None };
            let mut stream = JavaRandom::new(seed);
            let want = reference(&mut stream, first_pair, second);
            let mut got_stream = JavaRandom::new(seed);
            let entity = world.context().entities.get_mut(id).unwrap();
            let EntityKind::Mob(mob) = &mut entity.kind else {
                panic!("not a mob")
            };
            set_gene_from_parents(&mut SharedRandom(&mut got_stream), mob, first_pair, second);
            let (got_main, got_hidden) = match &mob.species {
                Species::Panda(data) => (data.main_gene, data.hidden_gene),
                _ => panic!("not a panda"),
            };
            assert_eq!(
                (got_main, got_hidden),
                want,
                "seed {seed} with_second={with_second}"
            );
            assert_eq!(
                got_stream.next_int_unbounded(),
                stream.next_int_unbounded(),
                "seed {seed} with_second={with_second}: stream spent"
            );
        }
    }
}

#[test]
fn m11d_pn_eating_start_draw_is_spent_only_when_sitting_with_a_snack() {
    use crate::entity::ai::test_support::Harness;

    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    // Not sitting: the start branch's roll is never reached, so the stream is untouched.
    let mut h = Harness::new("minecraft:panda", AT);
    h.run(|cx| {
        cx.mob.mob_mut().mob.equipment.set(
            EquipmentSlot::Mainhand,
            plank_items::ItemStack::of(bamboo, 1),
        );
        *cx.mob.e() = JavaRandom::new(42);
    });
    h.run(|cx| super::tick(cx.mob));
    let next = h.run(|cx| cx.mob.e().next_int_unbounded());
    assert_eq!(
        next,
        JavaRandom::new(42).next_int_unbounded(),
        "no draw spent"
    );
    assert!(!panda_of(&h.world, h.id).is_eating());

    // Sitting with a snack but a missing roll: exactly one draw spent, eating not started.
    let miss = (0..1000)
        .find(|seed| JavaRandom::new(*seed).next_int(80) != 1)
        .unwrap();
    let mut h = Harness::new("minecraft:panda", AT);
    h.run(|cx| {
        super::update(cx.mob, |data| data.sit(true));
        cx.mob.mob_mut().mob.equipment.set(
            EquipmentSlot::Mainhand,
            plank_items::ItemStack::of(bamboo, 1),
        );
        *cx.mob.e() = JavaRandom::new(miss);
    });
    h.run(|cx| super::tick(cx.mob));
    let mut reference = JavaRandom::new(miss);
    let _ = reference.next_int(80);
    let next = h.run(|cx| cx.mob.e().next_int_unbounded());
    assert_eq!(next, reference.next_int_unbounded(), "one start draw spent");
    assert!(!panda_of(&h.world, h.id).is_eating());
}

#[test]
fn m11d_pn_eating_finish_roll_waits_for_counter_eighty_and_skips_the_increment() {
    use crate::entity::ai::test_support::Harness;

    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    let setup = |h: &mut Harness, counter: i32, seed: i64| {
        h.run(|cx| {
            super::update(cx.mob, |data| {
                data.sit(true);
                data.eat(true);
                data.eat_counter = counter;
            });
            cx.mob.mob_mut().mob.equipment.set(
                EquipmentSlot::Mainhand,
                plank_items::ItemStack::of(bamboo, 1),
            );
            *cx.mob.e() = JavaRandom::new(seed);
        });
    };

    // At 79 the finish roll is not even drawn; the counter simply advances.
    let mut h = Harness::new("minecraft:panda", AT);
    setup(&mut h, 79, 42);
    h.run(|cx| super::tick(cx.mob));
    let data = panda_of(&h.world, h.id);
    assert!(
        data.is_eating() && data.eat_counter == 80,
        "counter advances: {data:?}"
    );
    let next = h.run(|cx| cx.mob.e().next_int_unbounded());
    assert_eq!(
        next,
        JavaRandom::new(42).next_int_unbounded(),
        "no finish draw at 79"
    );

    // At 81 a roll that misses advances the counter; a roll that hits at 91 (not a
    // multiple of five, so no particle draws come first) ends the meal without
    // clearing the hand or standing it up (that needs counter over 100).
    let hit = (0..10_000)
        .find(|seed| JavaRandom::new(*seed).next_int(20) == 1)
        .unwrap();
    let miss = (0..10_000)
        .find(|seed| JavaRandom::new(*seed).next_int(20) != 1)
        .unwrap();
    let mut h = Harness::new("minecraft:panda", AT);
    setup(&mut h, 81, miss);
    h.run(|cx| super::tick(cx.mob));
    let data = panda_of(&h.world, h.id);
    assert!(
        data.is_eating() && data.eat_counter == 82,
        "a miss advances: {data:?}"
    );

    let mut h = Harness::new("minecraft:panda", AT);
    setup(&mut h, 91, hit);
    h.run(|cx| super::tick(cx.mob));
    let data = panda_of(&h.world, h.id);
    assert!(!data.is_eating(), "the hit ends the meal");
    assert_eq!(data.eat_counter, 0, "no increment after finishing");
    assert!(
        data.is_sitting(),
        "at 91 the ground-food clear does not stand it up"
    );
    let hand = mob_of(&h.world, h.id)
        .mob
        .equipment
        .get(EquipmentSlot::Mainhand);
    assert_eq!(hand.item(), bamboo, "the snack stays in hand at 91");
}

#[test]
fn m11d_pn_roll_opening_push_and_hop_steps_keep_their_motion() {
    use crate::entity::ai::test_support::Harness;

    fn setup(
        h: &mut Harness,
        counter: i32,
        baby: bool,
        yaw: f32,
        motion: Vec3,
        on_ground: bool,
        delta: Vec3,
    ) {
        h.run(|cx| {
            cx.mob.base_mut().yaw = yaw;
            cx.mob.base_mut().motion = motion;
            cx.mob.base_mut().on_ground = on_ground;
            if baby {
                cx.mob.mob_mut().mob.ageable.as_mut().unwrap().age = -24_000;
            }
            super::update(cx.mob, |data| {
                data.roll(true);
                data.roll_counter = counter;
                data.roll_delta = delta;
            });
        });
    }

    // The opening step from yaw 90 degrees: the push comes from the yaw's sin and cos,
    // widened to double after the float product, 0.2 for an adult and 0.1 for a baby.
    for baby in [false, true] {
        let motion = Vec3::new(0.3, 0.4, -0.2);
        let mut h = Harness::new("minecraft:panda", AT);
        setup(&mut h, 0, baby, 90.0, motion, true, Vec3::ZERO);
        h.run(|cx| super::tick(cx.mob));
        let multiplier = if baby { 0.1_f32 } else { 0.2 };
        let angle = 90.0_f32 * (std::f32::consts::PI / 180.0);
        let want_delta = Vec3::new(
            motion.x + f64::from(-crate::util::mth::sin(angle) * multiplier),
            0.0,
            motion.z + f64::from(crate::util::mth::cos(angle) * multiplier),
        );
        let after = h
            .world
            .context_ref()
            .entities
            .get(h.id)
            .unwrap()
            .base
            .motion;
        let data = panda_of(&h.world, h.id);
        assert_eq!(data.roll_counter, 1);
        assert!(data.is_rolling());
        assert_eq!(
            data.roll_delta.x.to_bits(),
            want_delta.x.to_bits(),
            "baby={baby}"
        );
        assert_eq!(
            data.roll_delta.z.to_bits(),
            want_delta.z.to_bits(),
            "baby={baby}"
        );
        assert_eq!(after.x.to_bits(), want_delta.x.to_bits());
        assert_eq!(after.y.to_bits(), 0.27_f64.to_bits(), "the opening hop");
        assert_eq!(after.z.to_bits(), want_delta.z.to_bits());
    }
}

#[test]
fn m11d_pn_roll_hop_and_glide_steps_keep_their_motion() {
    use crate::entity::ai::test_support::Harness;

    fn setup(
        h: &mut Harness,
        counter: i32,
        baby: bool,
        yaw: f32,
        motion: Vec3,
        on_ground: bool,
        delta: Vec3,
    ) {
        h.run(|cx| {
            cx.mob.base_mut().yaw = yaw;
            cx.mob.base_mut().motion = motion;
            cx.mob.base_mut().on_ground = on_ground;
            if baby {
                cx.mob.mob_mut().mob.ageable.as_mut().unwrap().age = -24_000;
            }
            super::update(cx.mob, |data| {
                data.roll(true);
                data.roll_counter = counter;
                data.roll_delta = delta;
            });
        });
    }

    // Hop steps at counters 7, 15 and 23: grounded hops rise 0.27, airborne ones keep
    // the vertical motion; the sideways motion is zeroed either way.
    for (before, on_ground, want_y) in [
        (6, true, 0.27_f64),
        (14, false, 0.33_f64),
        (22, true, 0.27_f64),
    ] {
        let mut h = Harness::new("minecraft:panda", AT);
        setup(
            &mut h,
            before,
            false,
            0.0,
            Vec3::new(0.5, 0.33, -0.5),
            on_ground,
            Vec3::new(0.11, 9.0, -0.33),
        );
        h.run(|cx| super::tick(cx.mob));
        let after = h
            .world
            .context_ref()
            .entities
            .get(h.id)
            .unwrap()
            .base
            .motion;
        assert_eq!(after.x.to_bits(), 0.0_f64.to_bits(), "hop from {before}");
        assert_eq!(after.y.to_bits(), want_y.to_bits(), "hop from {before}");
        assert_eq!(after.z.to_bits(), 0.0_f64.to_bits(), "hop from {before}");
    }

    // An ordinary step glides on the stored delta with the current vertical motion.
    let mut h = Harness::new("minecraft:panda", AT);
    setup(
        &mut h,
        10,
        false,
        0.0,
        Vec3::new(0.5, 0.22, -0.5),
        true,
        Vec3::new(0.11, 9.0, -0.33),
    );
    h.run(|cx| super::tick(cx.mob));
    let after = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .motion;
    assert_eq!(after, Vec3::new(0.11, 0.22, -0.33));

    // Past the last step the roll ends and the motion is left alone.
    let mut h = Harness::new("minecraft:panda", AT);
    setup(
        &mut h,
        TOTAL_ROLL_STEPS,
        false,
        0.0,
        Vec3::new(0.5, 0.22, -0.5),
        true,
        Vec3::new(0.11, 9.0, -0.33),
    );
    h.run(|cx| super::tick(cx.mob));
    let after = h
        .world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .motion;
    assert_eq!(after, Vec3::new(0.5, 0.22, -0.5));
    let data = panda_of(&h.world, h.id);
    assert!(!data.is_rolling(), "the roll is over");
    assert_eq!(data.roll_counter, TOTAL_ROLL_STEPS + 1);
}

#[test]
fn m11d_pn_sit_goal_stop_draws_the_lazy_or_normal_wait_only_with_a_snack() {
    use crate::entity::ai::test_support::Harness;

    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    for (lazy, bound) in [(true, 50), (false, 150)] {
        let mut h = Harness::new("minecraft:panda", AT);
        h.run(|cx| {
            cx.mob.base_mut().tick_count = 100;
            cx.mob.mob_mut().mob.equipment.set(
                EquipmentSlot::Mainhand,
                plank_items::ItemStack::of(bamboo, 1),
            );
            *cx.mob.e() = JavaRandom::new(7);
            super::update(cx.mob, |data| {
                if lazy {
                    data.main_gene = Gene::Lazy;
                }
                data.sit(true);
            });
        });
        let mut goal = PandaSitGoal::default();
        h.run(|cx| goal.stop(cx));
        // The dropped snack's own spawn draws come off the same stream first.
        let mut reference = JavaRandom::new(7);
        crate::util::uuid::insecure_uuid(&mut reference);
        crate::entity::item::constructor_yaw(&mut reference);
        crate::entity::item::default_motion(&mut reference);
        let wait = reference.next_int(bound) + 10;
        assert_eq!(goal.cooldown, 100 + wait * 20, "lazy={lazy}");
        assert!(!panda_of(&h.world, h.id).is_sitting());
        assert!(
            mob_of(&h.world, h.id)
                .mob
                .equipment
                .get(EquipmentSlot::Mainhand)
                .is_empty()
        );
        let items = h
            .world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| matches!(entity.kind, EntityKind::Item(_)))
            .count();
        assert_eq!(items, 1, "the snack is dropped before the wait is drawn");
    }

    // An empty hand: no spawn, no draw, the old cooldown stands, but it still stands up.
    let mut h = Harness::new("minecraft:panda", AT);
    h.run(|cx| {
        cx.mob.base_mut().tick_count = 100;
        *cx.mob.e() = JavaRandom::new(7);
        super::update(cx.mob, |data| data.sit(true));
    });
    let mut goal = PandaSitGoal { cooldown: 777 };
    h.run(|cx| goal.stop(cx));
    assert_eq!(goal.cooldown, 777, "no snack, no new wait");
    assert!(
        !panda_of(&h.world, h.id).is_sitting(),
        "it stands either way"
    );
    let next = h.run(|cx| cx.mob.e().next_int_unbounded());
    assert_eq!(
        next,
        JavaRandom::new(7).next_int_unbounded(),
        "no draw spent"
    );
    let items = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| matches!(entity.kind, EntityKind::Item(_)))
        .count();
    assert_eq!(items, 0);
}

#[test]
fn m11d_pn_unhappy_and_sneeze_counters_sound_at_their_marks_before_moving() {
    use crate::entity::events::EntityEvent;

    let cant_breed =
        crate::entity::mob::sounds::sound_id("minecraft:entity.panda.cant_breed").unwrap();
    let pre_sneeze =
        crate::entity::mob::sounds::sound_id("minecraft:entity.panda.pre_sneeze").unwrap();
    let count_sound = |world: &MemoryWorld, sound: u32| {
        world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter(|event| matches!(event, EntityEvent::Sound { sound: s, .. } if *s == sound))
            .count()
    };
    let tick_once = |world: &mut MemoryWorld, id: i32| {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world,
            players: &mut players,
            id,
        };
        tick(&mut cx);
    };

    let (mut world, id) = world_with();
    for (before, want_sound) in [(29, true), (14, true), (13, false)] {
        edit_panda(&mut world, id, |data| data.unhappy_counter = before);
        world.context().events.entities.take();
        tick_once(&mut world, id);
        let data = panda_of(&world, id);
        assert_eq!(data.unhappy_counter, before - 1, "from {before}");
        assert_eq!(
            count_sound(&world, cant_breed) == 1,
            want_sound,
            "from {before}"
        );
    }

    // Sneezing counts up first: the first step sounds, the step past twenty ends it.
    edit_panda(&mut world, id, |data| {
        data.sneeze(true);
        data.sneeze_counter = 0;
    });
    world.context().events.entities.take();
    tick_once(&mut world, id);
    let data = panda_of(&world, id);
    assert!(data.is_sneezing() && data.sneeze_counter == 1, "{data:?}");
    assert_eq!(count_sound(&world, pre_sneeze), 1);

    edit_panda(&mut world, id, |data| data.sneeze_counter = 20);
    tick_once(&mut world, id);
    let data = panda_of(&world, id);
    assert!(!data.is_sneezing() && data.sneeze_counter == 0, "{data:?}");

    // Sitting flattens the pitch, the sit amount eases up, and a still panda's roll
    // counter resets.
    let (mut world, id) = world_with();
    edit_panda(&mut world, id, |data| {
        data.sit(true);
        data.sit_amount = 0.5;
        data.roll_counter = 9;
    });
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        entity.base.pitch = 0.7;
    }
    tick_once(&mut world, id);
    let entity = world.context_ref().entities.get(id).unwrap();
    assert_eq!(
        entity.base.pitch.to_bits(),
        0.0_f32.to_bits(),
        "sitting flattens the pitch"
    );
    let data = panda_of(&world, id);
    assert_eq!(
        data.sit_amount.to_bits(),
        (0.5_f32 + 0.15).min(1.0).to_bits(),
        "the sit amount eases before the meal step"
    );
    assert_eq!(data.sit_amount_o.to_bits(), 0.5_f32.to_bits());
    assert_eq!(data.roll_counter, 0, "not rolling resets the counter");
}

/// The events posted since the last call, each at the panda with itself as the source.
fn panda_posts(world: &mut MemoryWorld, id: i32) -> Vec<crate::world::game_event::GameEvent> {
    world
        .take_game_events()
        .iter()
        .map(|post| {
            assert_eq!(post.origin, AT);
            assert_eq!(
                post.context.source,
                Some(crate::entity::EntityRef::Stored(id))
            );
            post.event
        })
        .collect()
}

/// A listener beside a panda that has ticked, so its hand changes are announced.
fn listen_to_ticked_panda(world: &mut MemoryWorld, id: i32) {
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .tick_count = 1;
    world.listen(BlockPos::new(8, 64, 8), 16);
    world.take_game_events();
}

/// A finished from-ground snack leaves the hand (`unequip`) and is eaten (`eat`).
#[test]
fn finishing_a_snack_posts_unequip_then_eat() {
    use crate::entity::ai::test_support::Harness;
    use crate::world::game_event::GameEvent;

    let mut h = Harness::new("minecraft:panda", AT);
    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();
    h.run(|cx| {
        super::update(cx.mob, |data| {
            data.sit(true);
            data.eat(true);
            data.eat_counter = 101;
        });
        cx.mob.mob_mut().mob.equipment.set(
            EquipmentSlot::Mainhand,
            plank_items::ItemStack::of(bamboo, 1),
        );
    });
    listen_to_ticked_panda(&mut h.world, h.id);
    let seed = (0..1000)
        .find(|candidate| JavaRandom::new(*candidate).next_int(20) == 1)
        .expect("a hitting seed");
    h.run(|cx| {
        *cx.mob.e() = JavaRandom::new(seed);
        super::tick(cx.mob);
    });
    assert_eq!(
        panda_posts(&mut h.world, h.id),
        [GameEvent::UNEQUIP, GameEvent::EAT]
    );
}

/// Taking food into the hand, from the ground or from a player, is a hand change.
#[test]
fn taking_a_snack_in_hand_posts_unequip() {
    use crate::world::game_event::GameEvent;

    let bamboo = plank_items::ItemId::from_name("minecraft:bamboo").unwrap();

    let (mut world, id) = world_with();
    listen_to_ticked_panda(&mut world, id);
    let mut players = NoPlayers;
    assert!(pick_up_item(
        &mut MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        },
        &plank_items::ItemStack::of(bamboo, 1),
    ));
    assert_eq!(panda_posts(&mut world, id), [GameEvent::UNEQUIP]);

    let (mut world, id) = world_with_player(bamboo);
    listen_to_ticked_panda(&mut world, id);
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    mob.mob.ageable.as_mut().unwrap().in_love = 600;
    interact(
        &mut MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        },
        PLAYER,
        Hand::Main,
    );
    assert_eq!(panda_posts(&mut world, id), [GameEvent::UNEQUIP]);
}
