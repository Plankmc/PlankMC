//! SP's suite: the skeleton variants (stray, bogged, parched, wither skeleton), the silverfish
//! and the endermite.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super as skeleton;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::test_support::Harness;
use crate::entity::data::{DataValue, index};
use crate::entity::mob::kinds::{bogged, endermite, parched, silverfish, stray, wither_skeleton};
use crate::entity::mob::species::Species;
use crate::entity::projectile::mob_shot::{ArrowExtra, shoot_arrow_with};
use crate::entity::projectile::{ProjectileKind, arrow};
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::DamageSource;
use crate::living::effects::MobEffectInstance;
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::{BlockWorld, PlayerFacts};
use plank_items::components::equippable::EquipmentSlot;

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);
const PLAYER: i32 = 900;

fn record(h: &mut Harness) -> &mut crate::entity::mob::Mob {
    mob_of(&mut h.world, h.id)
}

fn mob_of(world: &mut crate::world::memory::MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn names(selector: &crate::entity::ai::goal::selector::GoalSelector) -> Vec<(i32, &'static str)> {
    selector
        .goals
        .iter()
        .map(|w| (w.priority, w.goal.java_name()))
        .collect()
}

fn effect(name: &str) -> u32 {
    u32::from(plank_data::effects::mob_effect_id(name).unwrap())
}

fn count_of(world: &crate::world::memory::MemoryWorld, name: &str) -> usize {
    let id = crate::entity::types::type_id(name).unwrap();
    world
        .context_ref()
        .entities
        .iter()
        .filter(|e| e.base.type_id == id)
        .count()
}

// ---- skeleton variants ----

/// `getAttackInterval` and `getHardAttackInterval`: 40 and 20, but 70 and 50 for the bogged
/// and the parched; the weapon goal is rebuilt with the difficulty at that moment.
#[test]
fn attack_intervals_by_variant() {
    for (name, normal, hard) in [
        ("minecraft:skeleton", 40, 20),
        ("minecraft:stray", 40, 20),
        ("minecraft:wither_skeleton", 40, 20),
        ("minecraft:bogged", 70, 50),
        ("minecraft:parched", 70, 50),
    ] {
        let mut h = Harness::new(name, AT);
        record(&mut h).mob.equipment.set(
            EquipmentSlot::Mainhand,
            ItemStack::of(ItemId::from_name("minecraft:bow").unwrap(), 1),
        );
        for (difficulty, expected) in [(2, normal), (3, hard)] {
            h.world.context().environment.difficulty = difficulty;
            crate::entity::mob::spawn::on_added(&mut h.world, h.id);
            let goals = &record(&mut h).ai.as_deref().unwrap().goals.goals;
            assert!(
                matches!(&goals.last().unwrap().goal,
                    GoalKind::RangedBowAttack(goal) if goal.attack_interval_min == expected),
                "{name} at {difficulty}"
            );
        }
    }
}

/// Every variant has the skeleton's goals; the wither skeleton adds a target goal for piglins
/// first among the priority-3 targets, and a lava malus of 8.
#[test]
fn variants_share_the_skeleton_goals() {
    for name in ["stray", "bogged", "parched", "wither_skeleton"] {
        let mut h = Harness::new(&format!("minecraft:{name}"), AT);
        let ai = record(&mut h).ai.as_deref().unwrap();
        let goals = names(&ai.goals);
        assert_eq!(goals.len(), 7, "{name}");
        assert_eq!(goals[0], (2, "RestrictSunGoal"));
        assert_eq!(*goals.last().unwrap(), (4, ""));
        let targets = names(&ai.targets);
        let expected = if name == "wither_skeleton" { 5 } else { 4 };
        assert_eq!(targets.len(), expected, "{name}");
    }
    let mut h = Harness::new("minecraft:wither_skeleton", AT);
    let ai = record(&mut h).ai.as_deref().unwrap();
    assert_eq!(names(&ai.targets)[0], (3, "NearestAttackableTargetGoal"));
    assert_eq!(
        ai.navigation
            .maluses()
            .get(crate::entity::ai::path::types::PathType::Lava),
        8.0
    );
}

/// The arrow a variant shoots: slowness 600 (stray), poison 100 (bogged), weakness 600
/// (parched), fire (wither skeleton), nothing extra for a skeleton.
#[test]
fn variant_arrows_carry_their_effects() {
    for (name, extra, effect_name, duration) in [
        (
            "stray",
            ArrowExtra::Effect("minecraft:slowness", 600),
            "minecraft:slowness",
            600,
        ),
        (
            "bogged",
            ArrowExtra::Effect("minecraft:poison", 100),
            "minecraft:poison",
            100,
        ),
        (
            "parched",
            ArrowExtra::Effect("minecraft:weakness", 600),
            "minecraft:weakness",
            600,
        ),
    ] {
        let mut h = Harness::new(&format!("minecraft:{name}"), AT);
        assert_eq!(
            skeleton::arrow_extra(&record(&mut h).species),
            extra,
            "{name}"
        );
        let cow = h.world.add_mob("minecraft:cow", Vec3::new(8.5, 64.0, 0.5));
        let id = h
            .mob(|cx| shoot_arrow_with(cx, EntityRef::Stored(cow), 1.0, extra))
            .unwrap();
        let arrow_entity = h.world.context_ref().entities.get(id).unwrap();
        let EntityKind::Projectile(projectile) = &arrow_entity.kind else {
            unreachable!()
        };
        let state = ProjectileKind::arrow(&projectile.kind).unwrap();
        let effects = arrow::tipped_effects(&state.item);
        assert_eq!(effects.len(), 1, "{name}");
        assert_eq!(effects[0].effect, effect(effect_name));
        assert_eq!(effects[0].duration, duration);
    }
    // A skeleton's arrow is plain; a wither skeleton's burns for 100 seconds.
    let mut h = Harness::new("minecraft:wither_skeleton", AT);
    assert_eq!(
        skeleton::arrow_extra(&record(&mut h).species),
        ArrowExtra::Ignite(100.0)
    );
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(8.5, 64.0, 0.5));
    let id = h
        .mob(|cx| shoot_arrow_with(cx, EntityRef::Stored(cow), 1.0, ArrowExtra::Ignite(100.0)))
        .unwrap();
    let burning = h.world.context_ref().entities.get(id).unwrap();
    assert_eq!(burning.base.remaining_fire_ticks, 2000);
    let mut h = Harness::new("minecraft:skeleton", AT);
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(8.5, 64.0, 0.5));
    let id = h
        .mob(|cx| shoot_arrow_with(cx, EntityRef::Stored(cow), 1.0, ArrowExtra::None))
        .unwrap();
    let EntityKind::Projectile(projectile) = &h.world.context_ref().entities.get(id).unwrap().kind
    else {
        unreachable!()
    };
    let state = ProjectileKind::arrow(&projectile.kind).unwrap();
    assert!(arrow::tipped_effects(&state.item).is_empty());
}

/// The parched cannot be weakened, the wither skeleton not withered; others can.
#[test]
fn parched_and_wither_skeleton_are_immune() {
    for (name, immune, other) in [
        (
            "minecraft:parched",
            "minecraft:weakness",
            "minecraft:wither",
        ),
        (
            "minecraft:wither_skeleton",
            "minecraft:wither",
            "minecraft:weakness",
        ),
    ] {
        let mut h = Harness::new(name, AT);
        let added = |h: &mut Harness, effect_name: &str| {
            let instance = MobEffectInstance::new(effect(effect_name), 100, 0);
            crate::entity::mob::living::with_living(&mut h.world, h.id, |state, ctx| {
                crate::living::effects::add_effect(state, ctx, instance)
            })
            .unwrap()
        };
        assert!(!added(&mut h, immune), "{name}");
        assert!(added(&mut h, other), "{name}");
        assert!(!record(&mut h).living.effects.has(effect(immune)));
    }
}

/// A wither skeleton's melee hit adds Wither for 200 ticks whatever the difficulty.
#[test]
fn wither_skeleton_withers_its_victim() {
    let mut h = Harness::new("minecraft:wither_skeleton", AT);
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 0.5));
    h.mob(|cx| wither_skeleton::after_hurt_target(cx, EntityRef::Stored(cow)));
    let wither = effect("minecraft:wither");
    let instance = mob_of(&mut h.world, cow)
        .living
        .effects
        .get(wither)
        .cloned()
        .unwrap();
    assert_eq!(instance.duration, 200);
    // Another type of attacker adds nothing.
    let mut h = Harness::new("minecraft:skeleton", AT);
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 0.5));
    h.mob(|cx| wither_skeleton::after_hurt_target(cx, EntityRef::Stored(cow)));
    assert!(!mob_of(&mut h.world, cow).living.effects.has(wither));
}

/// `WitherSkeleton.finalizeSpawn`: a stone sword, no armour, attack damage 4 and a melee goal.
#[test]
fn wither_skeleton_spawns_with_a_stone_sword() {
    let mut h = Harness::new("minecraft:wither_skeleton", AT);
    h.world.context().environment.difficulty = 3;
    let type_id = crate::entity::types::type_id("minecraft:wither_skeleton").unwrap();
    let mut entity = crate::entity::mob::spawn::create(&mut h.world, type_id, AT);
    crate::entity::mob::spawn::finalize_spawn(
        &mut h.world,
        &mut entity,
        crate::hooks::SpawnReason::Natural,
        &mut crate::entity::mob::spawn::SpawnGroupData::default(),
    );
    let EntityKind::Mob(mob) = &entity.kind else {
        unreachable!()
    };
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Mainhand).item().name(),
        "minecraft:stone_sword"
    );
    for slot in [
        EquipmentSlot::Head,
        EquipmentSlot::Chest,
        EquipmentSlot::Legs,
        EquipmentSlot::Feet,
    ] {
        assert!(mob.mob.equipment.get(slot).is_empty());
    }
    assert_eq!(mob.living.attributes.value("minecraft:attack_damage"), 4.0);
    let id = crate::entity::mob::spawn::add_mob(
        &mut h.world,
        entity,
        crate::hooks::SpawnReason::Natural,
    )
    .unwrap();
    let goals = &mob_of(&mut h.world, id).ai.as_deref().unwrap().goals.goals;
    assert!(matches!(
        &goals.last().unwrap().goal,
        GoalKind::MeleeAttack(_)
    ));
}

/// The variants save `Paper.ShouldBurnInDay`; the bogged also `sheared`; the endermite its
/// `Lifetime`.
#[test]
fn codecs_round_trip() {
    let mut stray = Species::for_type(crate::entity::types::type_id("minecraft:stray").unwrap());
    let mut nbt = plank_nbt::Compound::new();
    stray.skeleton_mut().unwrap().should_burn_in_day = false;
    stray.save(&mut nbt);
    assert_eq!(nbt.boolean("Paper.ShouldBurnInDay"), Some(false));
    let mut loaded = Species::for_type(crate::entity::types::type_id("minecraft:stray").unwrap());
    loaded.load(&nbt);
    assert!(!loaded.skeleton().unwrap().should_burn_in_day);

    let mut bog = Species::for_type(crate::entity::types::type_id("minecraft:bogged").unwrap());
    if let Species::Bogged(data) = &mut bog {
        data.sheared = true;
    }
    let mut nbt = plank_nbt::Compound::new();
    bog.save(&mut nbt);
    assert_eq!(nbt.boolean("sheared"), Some(true));
    let mut loaded = Species::for_type(crate::entity::types::type_id("minecraft:bogged").unwrap());
    loaded.load(&nbt);
    assert!(matches!(loaded, Species::Bogged(data) if data.sheared));

    let mut mite = Species::for_type(crate::entity::types::type_id("minecraft:endermite").unwrap());
    if let Species::Endermite(data) = &mut mite {
        data.life = 77;
    }
    let mut nbt = plank_nbt::Compound::new();
    mite.save(&mut nbt);
    assert_eq!(nbt.int("Lifetime"), Some(77));
    let mut loaded =
        Species::for_type(crate::entity::types::type_id("minecraft:endermite").unwrap());
    loaded.load(&nbt);
    assert!(matches!(loaded, Species::Endermite(ref data) if data.life == 77));
    assert!(loaded.has_runtime_codec());
}

/// The stray's rule: a spawner passes whatever is above; the powder snow cover over the block
/// is skipped when looking for the sky.
#[test]
fn stray_and_parched_need_the_sky() {
    let mut h = Harness::new("minecraft:stray", AT);
    h.world.context().environment.difficulty = 2;
    let stray = crate::entity::types::type_id("minecraft:stray").unwrap();
    let parched = crate::entity::types::type_id("minecraft:parched").unwrap();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let pos = BlockPos::new(0, 64, 0);
    let mut l = crate::loot::random::LegacyRandom::new(1);
    let spawner = crate::hooks::SpawnReason::TrialSpawner;
    assert!(stray::check_spawn_rules(
        &h.world, stray, spawner, pos, &mut l
    ));
    assert!(parched::check_spawn_rules(
        &h.world, parched, spawner, pos, &mut l
    ));
    // Natural: a roof over the block (no sky light) refuses both, whatever the dark rule says.
    h.world.put(BlockPos::new(0, 66, 0), stone);
    h.world.put(BlockPos::new(0, 63, 0), stone);
    let natural = crate::hooks::SpawnReason::Natural;
    for seed in 0..20 {
        let mut l = crate::loot::random::LegacyRandom::new(seed);
        assert!(!stray::check_spawn_rules(
            &h.world, stray, natural, pos, &mut l
        ));
        let mut l = crate::loot::random::LegacyRandom::new(seed);
        assert!(!parched::check_spawn_rules(
            &h.world, parched, natural, pos, &mut l
        ));
    }
}

/// The skeleton to stray conversion end to end: 140 ticks in powder snow, then 300, then a
/// stray with the skeleton's equipment replaces it (level event 1048, reason `FROZEN`).
#[test]
fn skeleton_turns_into_a_stray() {
    let mut h = Harness::new("minecraft:skeleton", AT);
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    let snow = plank_data::blocks::default_state("minecraft:powder_snow").unwrap();
    h.world.put(BlockPos::new(0, 64, 0), snow);
    let bow = ItemStack::of(ItemId::from_name("minecraft:bow").unwrap(), 1);
    record(&mut h)
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, bow);
    for _ in 0..440 {
        powder_pass(&mut h);
        h.mob(skeleton::ai_step);
        assert!(h.world.context_ref().entities.get(h.id).is_some());
    }
    powder_pass(&mut h);
    h.mob(skeleton::ai_step);
    assert!(h.world.context_ref().entities.get(h.id).is_none());
    assert_eq!(count_of(&h.world, "minecraft:stray"), 1);
    let id = crate::entity::types::type_id("minecraft:stray").unwrap();
    let stray = h
        .world
        .context_ref()
        .entities
        .iter()
        .find(|e| e.base.type_id == id)
        .unwrap();
    let EntityKind::Mob(mob) = &stray.kind else {
        unreachable!()
    };
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Mainhand).item().name(),
        "minecraft:bow"
    );
    let transforms = hooks.calls_of(HookId::EntityTransform);
    assert_eq!(transforms.len(), 1);
    let events = h.world.context_ref().events.events();
    assert!(events.iter().any(|e| matches!(
        e,
        crate::world::events::WorldEvent::LevelEvent { event: 1048, .. }
    )));
}

/// Runs the inside pass over the mob's current box (a still mob: one zero-length move), the
/// pass that sets `isInPowderSnow` for any touched powder snow, for a mob that stood there the
/// tick before too: the flag the base tick keeps as `wasInPowderSnow` is the same.
fn powder_pass(h: &mut Harness) {
    let pos = h.world.context_ref().entities.get(h.id).unwrap().base.pos;
    crate::entity::physics::inside::apply_effects_from_blocks(
        &mut h.world,
        crate::entity::EntityRef::Stored(h.id),
        &[(pos, pos)],
    );
    let base = &mut h.world.context().entities.get_mut(h.id).unwrap().base;
    base.was_in_powder_snow = base.in_powder_snow;
}

/// A skeleton waist-deep in powder snow over a step turns into a stray: the tracker reads
/// the inside pass's flag, not the feet block.
#[test]
fn skeleton_waist_deep_in_powder_snow_turns_into_a_stray() {
    let mut h = Harness::new("minecraft:skeleton", AT);
    let stone = plank_data::blocks::default_state("minecraft:stone_slab").unwrap();
    let snow = plank_data::blocks::default_state("minecraft:powder_snow").unwrap();
    // The step: a slab in the feet block, powder snow at the waist.
    h.world.put(BlockPos::new(0, 64, 0), stone);
    h.world.put(BlockPos::new(0, 65, 0), snow);
    let entity = h.world.context().entities.get_mut(h.id).unwrap();
    entity.base.pos = Vec3::new(0.5, 64.5, 0.5);
    entity.base.old_pos = entity.base.pos;
    for _ in 0..440 {
        powder_pass(&mut h);
        h.mob(skeleton::ai_step);
        assert!(h.world.context_ref().entities.get(h.id).is_some());
    }
    powder_pass(&mut h);
    h.mob(skeleton::ai_step);
    assert!(h.world.context_ref().entities.get(h.id).is_none());
    assert_eq!(count_of(&h.world, "minecraft:stray"), 1);
}

/// 26.4's skeleton tracker also needs no freeze-immune wearables (as the zombie's); 26.3
/// tracked only the powder snow, so the same skeleton still turns into a stray there.
#[test]
fn freeze_immune_wearables_stop_the_stray_conversion_only_in_26_4() {
    let converts = |version| {
        plank_data::game_data::with_version(version, || {
            let mut h = Harness::new("minecraft:skeleton", AT);
            let snow = plank_data::blocks::default_state("minecraft:powder_snow").unwrap();
            h.world.put(BlockPos::new(0, 64, 0), snow);
            let helmet = ItemId::from_name("minecraft:leather_helmet").unwrap();
            record(&mut h)
                .mob
                .equipment
                .set(EquipmentSlot::Head, ItemStack::of(helmet, 1));
            for _ in 0..441 {
                powder_pass(&mut h);
                h.mob(skeleton::ai_step);
                if h.world.context_ref().entities.get(h.id).is_none() {
                    return true;
                }
            }
            false
        })
    };
    assert!(
        converts(plank_data::GameVersion::V26_3),
        "26.3: powder snow alone converts"
    );
    assert!(
        !converts(plank_data::GameVersion::V26_4),
        "26.4: leather stops it"
    );
}

// ---- bogged ----

fn give(h: &mut Harness, item: &str) {
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = ItemId::from_name(item).unwrap();
    h.world.set_players(vec![facts]);
}

fn interact(h: &mut Harness) -> InteractionResult {
    h.mob(|cx| crate::entity::mob::kinds::interact(cx, PLAYER, Hand::Main))
}

fn mushrooms(h: &Harness) -> Vec<(String, Vec3)> {
    h.world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Item(item) => Some((item.stack().item().name().to_owned(), e.base.pos)),
            _ => None,
        })
        .collect()
}

/// Shears on a bogged: the hook, the sound for everyone, two mushrooms from the sequence
/// dropped at the bogged's height, the flag and its synched value; shears on a sheared bogged
/// pass, as does a cancelled hook; `mob_griefing` plays no part.
#[test]
fn bogged_shearing() {
    let mut h = Harness::new("minecraft:bogged", AT);
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    h.world.context().rules.mob_griefing = false;
    give(&mut h, "minecraft:shears");
    let mut sequences = h.world.context_ref().loot_sequences.clone();
    let expected: Vec<&str> = (0..2)
        .map(|_| {
            if sequences.get(bogged::SHEARING_SEQUENCE).next_int_bounded(2) == 0 {
                "minecraft:brown_mushroom"
            } else {
                "minecraft:red_mushroom"
            }
        })
        .collect();
    hooks.answer(HookId::ShearEntity, Answer::Cancel);
    assert_eq!(interact(&mut h), InteractionResult::Pass);
    assert!(mushrooms(&h).is_empty());
    assert!(matches!(&record(&mut h).species, Species::Bogged(data) if !data.sheared));
    // A cancelled hook rolled the drops already (Paper): the sequence moved on.
    h.world.context().hooks = Arc::new(RecordingHooks::new());
    assert_eq!(
        interact(&mut h),
        InteractionResult::Success(SwingSource::Server)
    );
    let dropped = mushrooms(&h);
    assert_eq!(dropped.len(), 2);
    assert_eq!(expected.len(), 2);
    let height = f64::from(
        h.world
            .context_ref()
            .entities
            .get(h.id)
            .unwrap()
            .base
            .height,
    );
    for (name, pos) in &dropped {
        assert!(name.ends_with("_mushroom"));
        assert_eq!(pos.y, 64.0 + height);
    }
    assert!(matches!(&record(&mut h).species, Species::Bogged(data) if data.sheared));
    let type_id = crate::entity::types::type_id("minecraft:bogged").unwrap();
    let slot = index(type_id, "DATA_SHEARED").unwrap();
    let data = &h.world.context_ref().entities.get(h.id).unwrap().base.data;
    assert_eq!(data.get(slot), Some(&DataValue::Boolean(true)));
    assert_eq!(interact(&mut h), InteractionResult::Pass);
    assert_eq!(mushrooms(&h).len(), 2);
}

/// Without shears the bogged passes.
#[test]
fn bogged_ignores_other_items() {
    let mut h = Harness::new("minecraft:bogged", AT);
    give(&mut h, "minecraft:stick");
    assert_eq!(interact(&mut h), InteractionResult::Pass);
}

// ---- silverfish ----

fn infested(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

fn hurt_by_entity() -> DamageSource {
    let mut source = DamageSource::of("minecraft:mob_attack");
    source.causing = Some(EntityRef::Player(PLAYER));
    source
}

/// The goals in insertion order, with the powder snow goal both pests share.
#[test]
fn silverfish_and_endermite_goals() {
    let mut h = Harness::new("minecraft:silverfish", AT);
    let ai = record(&mut h).ai.as_deref().unwrap();
    assert_eq!(
        names(&ai.goals),
        vec![
            (1, "FloatGoal"),
            (1, "ClimbOnTopOfPowderSnowGoal"),
            (3, "SilverfishWakeUpFriendsGoal"),
            (4, "MeleeAttackGoal"),
            (5, "SilverfishMergeWithStoneGoal"),
        ]
    );
    assert_eq!(
        names(&ai.targets),
        vec![(1, "HurtByTargetGoal"), (2, "NearestAttackableTargetGoal")]
    );
    let mut h = Harness::new("minecraft:endermite", AT);
    let ai = record(&mut h).ai.as_deref().unwrap();
    assert_eq!(
        names(&ai.goals),
        vec![
            (1, "FloatGoal"),
            (1, "ClimbOnTopOfPowderSnowGoal"),
            (2, "MeleeAttackGoal"),
            (3, "WaterAvoidingRandomStrollGoal"),
            (7, "LookAtPlayerGoal"),
            (8, "RandomLookAroundGoal"),
        ]
    );
}

/// A hurt by an entity starts the 20-tick countdown once; a hurt without an entity does not
/// (unless the type is `#always_triggers_silverfish`); an invulnerable silverfish is left out.
#[test]
fn hurt_starts_the_wake_up_countdown() {
    let mut h = Harness::new("minecraft:silverfish", AT);
    let friends = |h: &mut Harness| match &record(h).species {
        Species::Silverfish(data) => data.look_for_friends,
        _ => unreachable!(),
    };
    let fall = DamageSource::of("minecraft:fall");
    assert!(silverfish::before_hurt(&mut h.world, h.id, &fall, 1.0).is_none());
    assert_eq!(friends(&mut h), 0);
    assert!(silverfish::before_hurt(&mut h.world, h.id, &hurt_by_entity(), 1.0).is_none());
    assert_eq!(friends(&mut h), 20);
    if let Species::Silverfish(data) = &mut record(&mut h).species {
        data.look_for_friends = 7;
    }
    silverfish::before_hurt(&mut h.world, h.id, &hurt_by_entity(), 1.0);
    assert_eq!(friends(&mut h), 7, "the countdown is not restarted");
    if let Species::Silverfish(data) = &mut record(&mut h).species {
        data.look_for_friends = 0;
    }
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .invulnerable = true;
    silverfish::before_hurt(&mut h.world, h.id, &hurt_by_entity(), 1.0);
    assert_eq!(friends(&mut h), 0);
}

fn waking_arena(griefing: bool, seed: i64) -> (Harness, [BlockPos; 2]) {
    let mut h = Harness::new("minecraft:silverfish", AT);
    h.world.context().rules.mob_griefing = griefing;
    let stone = infested("minecraft:infested_stone");
    // Found in the loops' order: x 0 with z 1, then x 1 with z 0.
    let first = BlockPos::new(0, 64, 1);
    let second = BlockPos::new(1, 64, 0);
    h.world.put(first, stone);
    h.world.put(second, stone);
    if let Species::Silverfish(data) = &mut record(&mut h).species {
        data.look_for_friends = 1;
    }
    h.world.seed_randoms(seed, 0, 0);
    (h, [first, second])
}

/// The wake-up: with `mob_griefing` the infested blocks are destroyed with drops, else turned
/// back to their host; after each `nextBoolean` of `E` may end the search.
#[test]
fn waking_friends_destroys_or_restores() {
    for griefing in [true, false] {
        for seed in 0..6 {
            let (mut h, [first, second]) = waking_arena(griefing, seed);
            let stops_after_first = JavaRandom::new(seed).next_boolean();
            let mut goal = silverfish::SilverfishGoal::WakeUpFriends;
            assert!(h.run(|cx| goal.can_use(cx)));
            h.run(|cx| goal.tick(cx));
            let gone = |h: &Harness, pos: BlockPos| {
                let state = h.world.state(pos);
                if griefing {
                    plank_data::blocks::is_air(state)
                } else {
                    state == infested("minecraft:stone")
                }
            };
            let first_done = gone(&h, first);
            let second_done = gone(&h, second);
            assert!(first_done, "griefing {griefing}, seed {seed}");
            assert_eq!(
                second_done, !stops_after_first,
                "griefing {griefing}, seed {seed}"
            );
            let drops = h
                .world
                .context_ref()
                .events
                .events()
                .iter()
                .filter(|e| matches!(e, crate::world::events::WorldEvent::DropResources { .. }))
                .count();
            assert_eq!(
                drops,
                if griefing {
                    1 + usize::from(second_done)
                } else {
                    0
                }
            );
            // The countdown is over.
            assert!(!h.run(|cx| goal.can_use(cx)));
        }
    }
}

/// A countdown that is not over leaves the blocks alone.
#[test]
fn waking_friends_waits_for_the_countdown() {
    let (mut h, [first, _]) = waking_arena(true, 1);
    if let Species::Silverfish(data) = &mut record(&mut h).species {
        data.look_for_friends = 5;
    }
    let mut goal = silverfish::SilverfishGoal::WakeUpFriends;
    for _ in 0..4 {
        h.run(|cx| goal.tick(cx));
    }
    assert_eq!(h.world.state(first), infested("minecraft:infested_stone"));
    h.run(|cx| goal.tick(cx));
    assert!(plank_data::blocks::is_air(h.world.state(first)));
}

/// Merging: a silverfish with a host block beside it enters it one time in ten (with
/// `mob_griefing`), the block becomes infested and the silverfish leaves after its tick.
#[test]
fn merging_with_stone() {
    let seed = (0..10_000)
        .find(|seed| JavaRandom::new(*seed).next_int(5) == 0)
        .unwrap();
    let mut h = Harness::new("minecraft:silverfish", AT);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for (dx, dy, dz) in [
        (0, 0, 1),
        (0, 0, -1),
        (1, 0, 0),
        (-1, 0, 0),
        (0, 1, 0),
        (0, -1, 0),
    ] {
        h.world.put(BlockPos::new(dx, 64 + dy, dz), stone);
    }
    h.world.context().rules.mob_griefing = false;
    h.nav.done = true;
    h.world.seed_randoms(seed, 0, 0);
    let mut goal = silverfish::SilverfishGoal::MergeWithStone(silverfish::MergeWithStone::new());
    assert!(
        !h.run(|cx| goal.can_use(cx)) || {
            // Without `mob_griefing` the plain stroll answered (or refused): no merge.
            matches!(&goal, silverfish::SilverfishGoal::MergeWithStone(g) if !g.do_merge)
        }
    );
    h.world.context().rules.mob_griefing = true;
    h.world.seed_randoms(seed, 0, 0);
    assert!(h.run(|cx| goal.can_use(cx)));
    let silverfish::SilverfishGoal::MergeWithStone(state) = &goal else {
        unreachable!()
    };
    assert!(state.do_merge);
    let direction = state.direction;
    assert!(!h.run(|cx| goal.can_continue(cx)));
    h.run(|cx| goal.start(cx));
    let target = BlockPos::new(direction.0, 64 + direction.1, direction.2);
    assert_eq!(h.world.state(target), infested("minecraft:infested_stone"));
    assert!(h.world.context_ref().entities.get(h.id).is_some());
    h.mob(silverfish::post_tick);
    assert!(h.world.context_ref().entities.get(h.id).is_none());
}

/// A cancelled `entity.change_block` keeps the silverfish out of the block.
#[test]
fn merging_can_be_cancelled() {
    let mut h = Harness::new("minecraft:silverfish", AT);
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    hooks.answer(HookId::EntityChangeBlock, Answer::Cancel);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    h.world.put(BlockPos::new(0, 64, 1), stone);
    let mut merge = silverfish::MergeWithStone::new();
    merge.do_merge = true;
    merge.direction = (0, 0, 1);
    let mut goal = silverfish::SilverfishGoal::MergeWithStone(merge);
    h.run(|cx| goal.start(cx));
    assert_eq!(h.world.state(BlockPos::new(0, 64, 1)), stone);
    h.mob(silverfish::post_tick);
    assert!(h.world.context_ref().entities.get(h.id).is_some());
}

/// The spawn rule: a solid floor, and no player within 5 blocks but for a spawner (creative
/// players and spectators do not count).
#[test]
fn pests_spawn_away_from_players() {
    let mut h = Harness::new("minecraft:silverfish", AT);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let pos = BlockPos::new(10, 64, 10);
    h.world.put(BlockPos::new(10, 63, 10), stone);
    let silverfish_id = crate::entity::types::type_id("minecraft:silverfish").unwrap();
    let endermite_id = crate::entity::types::type_id("minecraft:endermite").unwrap();
    let natural = crate::hooks::SpawnReason::Natural;
    let mut l = crate::loot::random::LegacyRandom::new(1);
    let check = |h: &Harness, reason, l: &mut crate::loot::random::LegacyRandom| {
        (
            silverfish::check_spawn_rules(&h.world, silverfish_id, reason, pos, l),
            endermite::check_spawn_rules(&h.world, endermite_id, reason, pos, l),
        )
    };
    assert_eq!(check(&h, natural, &mut l), (true, true));
    // No floor.
    assert!(!silverfish::check_spawn_rules(
        &h.world,
        silverfish_id,
        natural,
        BlockPos::new(10, 80, 10),
        &mut l
    ));
    let mut near = PlayerFacts::standing(PLAYER, Vec3::new(13.5, 64.0, 10.5));
    h.world.set_players(vec![near]);
    assert_eq!(check(&h, natural, &mut l), (false, false));
    assert_eq!(
        check(&h, crate::hooks::SpawnReason::Spawner, &mut l),
        (true, true)
    );
    near.game_mode = plank_types::GameMode::Creative;
    h.world.set_players(vec![near]);
    assert_eq!(check(&h, natural, &mut l), (true, true));
    near.game_mode = plank_types::GameMode::Survival;
    near.feet = Vec3::new(18.5, 64.0, 10.5);
    h.world.set_players(vec![near]);
    assert_eq!(check(&h, natural, &mut l), (true, true));
}

/// A silverfish prefers the ground above a block it can hide in (10), else the monster's
/// light-based value.
#[test]
fn silverfish_walks_toward_host_blocks() {
    let mut h = Harness::new("minecraft:silverfish", AT);
    let pos = BlockPos::new(5, 64, 5);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let dirt = plank_data::blocks::default_state("minecraft:dirt").unwrap();
    h.world.put(BlockPos::new(5, 63, 5), stone);
    h.world.put(BlockPos::new(6, 63, 5), dirt);
    let value = |h: &mut Harness, pos| {
        h.mob(|cx| crate::entity::ai::goal::movement::walk_target_value(cx, pos))
    };
    assert_eq!(value(&mut h, pos), 10.0);
    assert_ne!(value(&mut h, BlockPos::new(6, 64, 5)), 10.0);
}

/// The powder snow goal reads the inside pass's flag (this tick or the last), the type tag and
/// the block above: the feet block alone is not "in powder snow".
#[test]
fn climbing_on_powder_snow() {
    let mut h = Harness::new("minecraft:silverfish", AT);
    let mut goal = silverfish::SilverfishGoal::ClimbOnPowderSnow;
    assert!(!h.run(|cx| goal.can_use(cx)));
    let snow = plank_data::blocks::default_state("minecraft:powder_snow").unwrap();
    h.world.put(BlockPos::new(0, 64, 0), snow);
    assert!(
        !h.run(|cx| goal.can_use(cx)),
        "the feet block is not the flag"
    );
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .in_powder_snow = true;
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.tick(cx));
    assert!(h.jump.jump);
    // The goal ticks before the move that sets the flag, so the last tick's counts too.
    let base = &mut h.world.context().entities.get_mut(h.id).unwrap().base;
    base.in_powder_snow = false;
    base.was_in_powder_snow = true;
    assert!(h.run(|cx| goal.can_use(cx)));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    h.world.put(BlockPos::new(0, 65, 0), stone);
    assert!(!h.run(|cx| goal.can_use(cx)));
    let mut cow = Harness::new("minecraft:cow", AT);
    cow.world
        .context()
        .entities
        .get_mut(cow.id)
        .unwrap()
        .base
        .in_powder_snow = true;
    let mut other = silverfish::SilverfishGoal::ClimbOnPowderSnow;
    assert!(!cow.run(|cx| other.can_use(cx)));
}

/// The infested effect: a hurt entity lets one or two silverfish out one time in ten
/// (`nextFloat <= 0.1`, then `nextInt(2) + 1`, from the entity random).
#[test]
fn infested_effect_spawns_silverfish() {
    let lucky = (0..10_000)
        .find(|seed| JavaRandom::new(*seed).next_float() <= 0.1)
        .unwrap();
    let unlucky = (0..10_000)
        .find(|seed| JavaRandom::new(*seed).next_float() > 0.1)
        .unwrap();
    let mut replay = JavaRandom::new(lucky);
    replay.next_float();
    let count = replay.next_int(2) + 1;
    let instance = MobEffectInstance::new(effect("minecraft:infested"), 600, 0);
    for (seed, expected) in [(lucky, usize::try_from(count).unwrap()), (unlucky, 0)] {
        let mut h = Harness::new("minecraft:zombie", AT);
        h.world.seed_randoms(seed, 5, 5);
        crate::entity::mob::living::with_living(&mut h.world, h.id, |_, ctx| {
            crate::living::effects::infested::on_mob_hurt(ctx, &instance);
        })
        .unwrap();
        assert_eq!(count_of(&h.world, "minecraft:silverfish"), expected);
    }
    // Through the hurt pipeline too: every hurt of an infested zombie rolls.
    let mut h = Harness::new("minecraft:zombie", AT);
    h.world.seed_randoms(lucky, 5, 5);
    crate::entity::mob::living::with_living(&mut h.world, h.id, |state, ctx| {
        crate::living::effects::add_effect(state, ctx, instance.clone());
        crate::living::effects::on_hurt(state, ctx, &DamageSource::of("minecraft:generic"), 1.0);
    })
    .unwrap();
    assert!(count_of(&h.world, "minecraft:silverfish") >= 1);
}

// ---- endermite ----

/// The lifetime: counted by `aiStep` unless persistence is required, gone at 2400.
#[test]
fn endermite_despawns_after_its_lifetime() {
    let mut h = Harness::new("minecraft:endermite", AT);
    for _ in 0..2399 {
        h.mob(endermite::ai_step);
    }
    assert!(h.world.context_ref().entities.get(h.id).is_some());
    h.mob(endermite::ai_step);
    assert!(h.world.context_ref().entities.get(h.id).is_none());

    let mut h = Harness::new("minecraft:endermite", AT);
    record(&mut h).mob.persistence_required = true;
    for _ in 0..2500 {
        h.mob(endermite::ai_step);
    }
    assert!(h.world.context_ref().entities.get(h.id).is_some());
    assert!(matches!(&record(&mut h).species, Species::Endermite(data) if data.life == 0));
}

/// A loaded endermite near its end goes on counting.
#[test]
fn endermite_resumes_its_count() {
    let mut h = Harness::new("minecraft:endermite", AT);
    if let Species::Endermite(data) = &mut record(&mut h).species {
        data.life = 2398;
    }
    h.mob(endermite::ai_step);
    assert!(h.world.context_ref().entities.get(h.id).is_some());
    h.mob(endermite::ai_step);
    assert!(h.world.context_ref().entities.get(h.id).is_none());
}

/// An endermite is worth 3 experience points, without armour (a monster's 5 otherwise).
#[test]
fn endermite_experience() {
    assert_eq!(
        endermite::xp_reward(&Species::for_type(
            crate::entity::types::type_id("minecraft:endermite").unwrap()
        )),
        Some(3)
    );
    assert_eq!(
        endermite::xp_reward(&Species::for_type(
            crate::entity::types::type_id("minecraft:silverfish").unwrap()
        )),
        None
    );
}

/// The pearl endermite: at the given position and rotation (reason `ENDER_PEARL`, through the
/// spawn hook), only when the level spawns monsters.
#[test]
fn pearl_endermite() {
    let mut h = Harness::new("minecraft:cow", AT);
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    h.world.context().environment.difficulty = 2;
    endermite::spawn_from_pearl(&mut h.world, Vec3::new(4.5, 70.0, 2.5), 33.0, 12.0);
    assert_eq!(count_of(&h.world, "minecraft:endermite"), 1);
    let id = crate::entity::types::type_id("minecraft:endermite").unwrap();
    let mite = h
        .world
        .context_ref()
        .entities
        .iter()
        .find(|e| e.base.type_id == id)
        .unwrap();
    assert_eq!(mite.base.pos, Vec3::new(4.5, 70.0, 2.5));
    assert_eq!((mite.base.yaw, mite.base.pitch), (33.0, 12.0));
    let spawns = hooks.calls_of(HookId::EntitySpawn);
    assert!(
        spawns
            .iter()
            .any(|call| format!("{call:?}").contains("EnderPearl"))
    );
    h.world.context().environment.difficulty = 0;
    endermite::spawn_from_pearl(&mut h.world, AT, 0.0, 0.0);
    h.world.context().environment.difficulty = 2;
    h.world.context().rules.spawn_monsters = false;
    endermite::spawn_from_pearl(&mut h.world, AT, 0.0, 0.0);
    assert_eq!(count_of(&h.world, "minecraft:endermite"), 1);
}

/// Paper's pearl endermite asks `isSpawningMonsters`: `spawn_mobs` and `spawn_monsters`, as
/// they are now.
#[test]
fn a_pearl_makes_no_endermite_with_mob_spawning_off() {
    let mut h = Harness::new("minecraft:pig", AT);
    h.world.context().environment.difficulty = 2;
    h.world.context().rules.spawn_monsters = true;
    h.world.context().rules.spawn_mobs = false;
    endermite::spawn_from_pearl(&mut h.world, AT, 0.0, 0.0);
    assert_eq!(count_of(&h.world, "minecraft:endermite"), 0);
    h.world.context().rules.spawn_mobs = true;
    endermite::spawn_from_pearl(&mut h.world, AT, 0.0, 0.0);
    assert_eq!(count_of(&h.world, "minecraft:endermite"), 1);
}

/// `Mob.convertTo` asks `EntityType.create`, which makes nothing that peaceful refuses: the
/// piglin stays.
#[test]
fn a_piglin_is_not_zombified_in_peaceful() {
    let mut h = Harness::new("minecraft:piglin", AT);
    h.world.context().environment.difficulty = 0;
    let zombified = crate::entity::types::type_id("minecraft:zombified_piglin").unwrap();
    let converted = h.mob(|cx| {
        crate::entity::mob::convert::convert_to(
            cx,
            zombified,
            crate::hooks::TransformReason::PiglinZombified,
        )
    });
    assert_eq!(converted, None);
    assert!(h.world.context_ref().entities.get(h.id).is_some());
    assert_eq!(count_of(&h.world, "minecraft:zombified_piglin"), 0);
}
