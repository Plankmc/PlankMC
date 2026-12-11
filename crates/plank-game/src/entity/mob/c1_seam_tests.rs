//! M11c1 SK: the seam commit's focused tests (`m11c1_seam`).

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{ChunkPos, Vec3};

use super::convert::{ConversionParams, convert_to_with};
use super::kinds;
use super::species::Species;
use super::{Mob, MobCtx};
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, OneShotKind};
use crate::entity::ai::brain::behaviors::combat::{
    MeleeAttack, SetWalkTargetFromAttackTargetIfTargetOutOfReach, StartAttacking,
    StopAttackingIfTargetInvalid, TargetErased, TargetFinder,
};
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryValue, NearestVisible, PositionTracker, WalkTarget,
};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::test_support::Harness;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::TransformReason;
use crate::living::damage::DamageSource;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

/// The 31 new kinds.
const C1_TYPES: [&str; 31] = [
    "drowned",
    "zombie_villager",
    "zombified_piglin",
    "giant",
    "stray",
    "bogged",
    "parched",
    "wither_skeleton",
    "silverfish",
    "endermite",
    "magma_cube",
    "sulfur_cube",
    "hoglin",
    "zoglin",
    "guardian",
    "elder_guardian",
    "shulker",
    "camel_husk",
    "zombie_nautilus",
    "piglin",
    "piglin_brute",
    "blaze",
    "ghast",
    "strider",
    "pillager",
    "vindicator",
    "ravager",
    "evoker",
    "vex",
    "illusioner",
    "phantom",
];

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn item(name: &str) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

fn mob_of(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

/// The kinds a package implemented: their codecs and hooks are no longer the seam's (ZF).
const IMPLEMENTED: [&str; 10] = [
    "drowned",
    "zombie_villager",
    "zombified_piglin",
    "giant",
    "evoker",
    "vex",
    "illusioner",
    "blaze",
    "ghast",
    "strider",
];

// ---- species and kinds ----

#[test]
fn m11c1_seam_every_new_type_maps_to_its_species_and_stays_opaque() {
    for name in C1_TYPES {
        let species = Species::for_type(type_of(name));
        assert!(species.is_c1(), "{name}");
        // The simulated kinds (SP, HG, ...) have their own codec tests.
        if species.has_runtime_codec() {
            continue;
        }
        assert!(
            !species.has_runtime_codec(),
            "{name} is opaque until its package"
        );
        let mut out = Compound::new();
        species.save(&mut out);
        assert!(out.is_empty(), "{name} saves no species key yet");
        assert!(kinds::species_keys(&species).is_empty(), "{name}");
    }
    let monsters = C1_TYPES
        .iter()
        .filter(|name| Species::for_type(type_of(name)).is_monster())
        .count();
    assert_eq!(monsters, 22);
    for name in ["hoglin", "strider", "camel_husk", "zombie_nautilus"] {
        assert!(Species::for_type(type_of(name)).is_ageable(), "{name}");
    }
    assert!(!Species::for_type(type_of("piglin")).despawns_in_peaceful());
    assert!(Species::for_type(type_of("ghast")).despawns_in_peaceful());
    assert!(Species::for_type(type_of("drowned")).zombie().is_some());
    assert!(Species::for_type(type_of("stray")).skeleton().is_some());
    assert!(Species::for_type(type_of("ravager")).raider().is_some());
    assert!(Species::for_type(type_of("magma_cube")).cube().is_some());
    assert!(Species::for_type(type_of("evoker")).is_illager());
    assert!(!Species::for_type(type_of("ravager")).is_illager());
}

#[test]
fn m11c1_seam_neutral_hook_outcomes() {
    for name in C1_TYPES {
        // MR: the camel husk has its own hook tests (head yaw, despawn). NT: the zombie
        // nautilus is implemented now (the shared nautilus hooks).
        if IMPLEMENTED.contains(&name)
            || matches!(name, "camel_husk" | "phantom" | "zombie_nautilus")
        {
            continue;
        }
        let mut world = MemoryWorld::new();
        let id = world.add_mob(&format!("minecraft:{name}"), Vec3::new(0.5, 64.0, 0.5));
        let other = world.add_mob("minecraft:zombie", Vec3::new(3.5, 64.0, 0.5));
        let mob = mob_of(&world, id);
        // GS: the shulker turns its head 180°, has no travel and never despawns far away.
        let shulker = name == "shulker";
        assert!(
            // IP: the ravager's 45°.
            shulker || name == "ravager" || (kinds::max_head_yaw(mob) - 75.0).abs() < f32::EPSILON,
            "{name}"
        );
        assert!(shulker || !kinds::overrides_travel(mob), "{name}");
        assert!(!kinds::can_stand_on_fluid(mob, 0), "{name}");
        if name != "hoglin" && !shulker {
            assert_eq!(kinds::remove_when_far_away(&mob.species, false, 0), None);
        }
        assert!(!kinds::is_food(
            type_of(name),
            item("minecraft:wheat").item()
        ));
        let source = DamageSource {
            direct: Some(EntityRef::Stored(id)),
            causing: Some(EntityRef::Stored(id)),
            ..DamageSource::of("minecraft:mob_attack")
        };
        assert!(
            kinds::killed_entity(&mut world, id, other, &source),
            "{name}"
        );
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert_eq!(
            kinds::thunder_hit(&mut cx, 0),
            ThunderOutcome::Base,
            "{name}"
        );
    }
}

// ---- AI registries ----

#[test]
#[allow(clippy::too_many_lines, reason = "one list per goal enum")]
fn m11c1_seam_new_goals_report_their_vanilla_names() {
    use crate::entity::mob::kinds::{
        blaze, drowned, ghast, guardian, phantom, shulker, silverfish, spellcaster, strider, vex,
        vindicator, zombified_piglin,
    };
    let mut goals: Vec<GoalKind> = Vec::new();
    goals.extend(
        drowned::DrownedGoal::ALL
            .iter()
            .cloned()
            .map(GoalKind::Drowned),
    );
    goals.extend(
        zombified_piglin::ZombifiedPiglinGoal::ALL
            .iter()
            .cloned()
            .map(GoalKind::ZombifiedPiglin),
    );
    goals.extend(
        silverfish::SilverfishGoal::ALL
            .iter()
            .cloned()
            .map(GoalKind::Silverfish),
    );
    goals.extend(
        guardian::GuardianGoal::ALL
            .iter()
            .cloned()
            .map(GoalKind::Guardian),
    );
    goals.extend(
        shulker::ShulkerGoal::ALL
            .iter()
            .cloned()
            .map(GoalKind::Shulker),
    );
    goals.extend(blaze::BlazeGoal::ALL.iter().cloned().map(GoalKind::Blaze));
    goals.extend(ghast::GhastGoal::ALL.iter().cloned().map(GoalKind::Ghast));
    goals.extend(
        strider::StriderGoal::ALL
            .iter()
            .cloned()
            .map(GoalKind::Strider),
    );
    goals.extend(
        phantom::PhantomGoal::ALL
            .iter()
            .cloned()
            .map(GoalKind::Phantom),
    );
    goals.extend(vex::VexGoal::ALL.iter().cloned().map(GoalKind::Vex));
    goals.extend(
        spellcaster::SpellcasterGoal::ALL
            .iter()
            .cloned()
            .map(GoalKind::Spellcaster),
    );
    goals.extend(
        vindicator::VindicatorGoal::ALL
            .iter()
            .cloned()
            .map(GoalKind::Vindicator),
    );
    goals.extend(
        crate::entity::ai::goal::raider::RaiderGoal::ALL
            .iter()
            .cloned()
            .map(GoalKind::Raider),
    );
    goals.push(GoalKind::Patrol(
        crate::entity::ai::goal::patrol::PatrolGoal::new(1.0),
    ));
    goals.push(GoalKind::CrossbowAttack(
        crate::entity::ai::goal::crossbow::CrossbowAttackGoal::new(1.0),
    ));
    let names: Vec<&str> = goals.iter().map(GoalKind::java_name).collect();
    for expected in [
        "DrownedTridentAttackGoal",
        "ResetUniversalAngerTargetGoal",
        "SilverfishWakeUpFriendsGoal",
        "GuardianAttackGoal",
        "ShulkerPeekGoal",
        "BlazeAttackGoal",
        "GhastShootFireballGoal",
        "StriderGoToLavaGoal",
        "PhantomSweepAttackGoal",
        "VexChargeAttackGoal",
        "EvokerWololoSpellGoal",
        "VindicatorJohnnyAttackGoal",
        "HoldGroundAttackGoal",
        "LongDistancePatrolGoal",
        "RangedCrossbowAttackGoal",
    ] {
        assert!(names.contains(&expected), "{expected}");
    }
    assert_eq!(goals.len(), 46);
    let mut h = Harness::new("minecraft:zombie", Vec3::new(0.5, 64.0, 0.5));
    for goal in &mut goals {
        // IS, NF: the vex's, the spellcasters', the blaze's, ghast's and strider's goals are
        // implemented (their own tests).
        if matches!(
            goal,
            GoalKind::Vex(_)
                | GoalKind::Spellcaster(_)
                | GoalKind::Blaze(_)
                | GoalKind::Ghast(_)
                | GoalKind::Strider(_)
        ) {
            continue;
        }
        assert!(
            !h.run(|cx| goal.can_use(cx)),
            "{} is a stub",
            goal.java_name()
        );
    }
}

#[test]
fn m11c1_seam_new_behaviors_and_sensors_report_their_vanilla_names() {
    use crate::entity::ai::brain::behaviors::{
        anger, avoid, back_up, charge, crossbow_attack, door, interact, items, memory_ops, passive,
        ride, spear,
    };
    use crate::entity::mob::kinds::{piglin_ai, piglin_brute_ai};
    let nodes = [
        avoid::SetWalkTargetAwayFrom::node(avoid::SetWalkTargetAwayFrom::pos(
            MemoryId::NearestRepellent,
            1.0,
            8,
            true,
        )),
        memory_ops::EraseMemoryIf::node(
            memory_ops::MobPredicate(memory_ops::is_baby),
            MemoryId::AttackTarget,
        ),
        memory_ops::CopyMemoryWithExpiry::node(
            memory_ops::MobPredicate(memory_ops::is_baby),
            MemoryId::NearestVisibleAdultPiglin,
            MemoryId::AvoidTarget,
            (100, 400),
        ),
        passive::BecomePassiveIfMemoryPresent::node(MemoryId::NearestRepellent, 200),
        anger::StopBeingAngryIfTargetDead::node(),
        items::GoToWantedItem::node(None, 1.0, true, 9),
        ride::Mount::node(0.8),
        ride::DismountOrSkipMounting::node(8, None),
        interact::SetEntityLookTarget::node(interact::EntityFilter::Any, 8.0),
        interact::SetLookAndInteract::node("minecraft:player", 4),
        interact::InteractWith::node("minecraft:piglin", 8, 0.6, 2),
        door::InteractWithDoor::node(),
        back_up::BackUpIfTooClose::node(5, 0.75),
        crossbow_attack::CrossbowAttack::node(),
        spear::SpearApproach::node(1.0, 10.0),
        spear::SpearAttack::node(1.0, 1.0, 2.0),
        spear::SpearRetreat::node(1.0),
        charge::ChargeAttack::default().node(),
        piglin_ai::StartAdmiringItemIfSeen::node(119),
        piglin_ai::StopAdmiringIfItemTooFarAway::node(9),
        piglin_ai::StopAdmiringIfTiredOfTryingToReachItem::node(200, 200),
        piglin_ai::StopHoldingItemIfNoLongerAdmiring::node(),
        piglin_ai::StartCelebratingIfTargetDead::node(300),
        piglin_ai::RememberIfHoglinWasKilled::node(),
        piglin_ai::StartHuntingHoglin::node(),
        piglin_ai::GoToTargetLocation::node(MemoryId::CelebrateLocation, 2, 1.0),
        piglin_brute_ai::StrollToPoi::node(0.6, 2, 100),
        piglin_brute_ai::StrollAroundPoi::node(0.6, 5),
        StartAttacking::node(TargetFinder(|_, _| None)),
        StopAttackingIfTargetInvalid::node(),
        MeleeAttack::node(20),
        SetWalkTargetFromAttackTargetIfTargetOutOfReach::node(1.0),
    ];
    let name = |node: &BehaviorNode| match node {
        BehaviorNode::Leaf(leaf) => leaf.behavior.java_name(),
        BehaviorNode::OneShot(one) => one.java_name(),
        _ => panic!("not a leaf"),
    };
    let names: Vec<&str> = nodes.iter().map(name).collect();
    assert_eq!(names[0], "SetWalkTargetAwayFrom");
    assert_eq!(names[13], "CrossbowAttack");
    assert_eq!(names[17], "ChargeAttack");
    assert_eq!(names[27], "StrollAroundPoi");
    assert_eq!(names[28], "StartAttacking");
    assert_eq!(names[31], "SetWalkTargetFromAttackTargetIfTargetOutOfReach");
    assert!(matches!(
        &nodes[13],
        BehaviorNode::Leaf(leaf) if matches!(leaf.behavior, BehaviorKind::CrossbowAttack(_))
    ));
    assert!(matches!(
        &nodes[30],
        BehaviorNode::OneShot(OneShotKind::MeleeAttack(_))
    ));
    let sensors = [
        (SensorKind::NearestPlayers, "nearest_players"),
        (SensorKind::NearestItems, "nearest_items"),
        (SensorKind::HoglinSpecific, "hoglin_specific_sensor"),
        (SensorKind::PiglinSpecific, "piglin_specific_sensor"),
        (
            SensorKind::PiglinBruteSpecific,
            "piglin_brute_specific_sensor",
        ),
    ];
    for (sensor, name) in sensors {
        assert_eq!(sensor.name(), name);
        assert_eq!(sensor.scan_rate(), 20);
        assert!(!sensor.requires().is_empty(), "{name}");
    }
    assert_eq!(MemoryId::AngryAt.name(), "angry_at");
    assert_eq!(MemoryId::Home.name(), "home");
    assert_eq!(MemoryId::AdmiringItem.name(), "admiring_item");
}

#[test]
fn m11c1_seam_uuid_and_global_pos_memories_round_trip() {
    use crate::entity::ai::brain::activity::Activity;
    use crate::entity::ai::brain::{Brain, BrainSpec};
    let spec = BrainSpec {
        sensors: &[],
        activities: Vec::new(),
        core: Activity::Core,
        default: Activity::Idle,
    };
    let mut brain = Brain::new(&spec, &mut JavaRandom::new(0));
    brain.memories.register(MemoryId::AngryAt);
    brain.memories.register(MemoryId::Home);
    let uuid = 0x0123_4567_89ab_cdef_0011_2233_4455_6677_u128;
    let home = MemoryValue::GlobalPos {
        dimension: "minecraft:the_nether".to_owned(),
        pos: plank_types::BlockPos::new(1, -2, 3),
    };
    brain
        .memories
        .set_with_expiry(MemoryId::AngryAt, MemoryValue::Uuid(uuid), 600);
    brain.memories.set(MemoryId::Home, home.clone());
    let nbt = crate::entity::ai::brain::nbt::encode(Some(&brain));
    let mut read = Brain::new(&spec, &mut JavaRandom::new(0));
    read.memories.register(MemoryId::AngryAt);
    read.memories.register(MemoryId::Home);
    assert!(crate::entity::ai::brain::nbt::decode(&nbt, &mut read));
    assert_eq!(
        read.memories.get(MemoryId::AngryAt),
        Some(&MemoryValue::Uuid(uuid))
    );
    assert_eq!(read.memories.ttl(MemoryId::AngryAt), Some(600));
    assert_eq!(read.memories.get(MemoryId::Home), Some(&home));
}

// ---- spawning seams ----

#[test]
fn m11c1_seam_thunder_draws_nothing_when_not_thundering() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(1, 2, 3);
    world.context().environment.thundering = false;
    crate::world::thunder::tick_chunk(&mut world, ChunkPos::new(0, 0));
    assert_eq!(
        world.context().random.next_long(),
        LegacyRandom::new(2).next_long()
    );
}

// ---- conversions ----

#[test]
fn m11c1_seam_conversion_parameters_are_honoured() {
    let husk = type_of("husk");
    for (keep, preserve) in [(false, false), (true, true)] {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, 0.5));
        {
            let mob = mob_mut(&mut world, id);
            mob.mob
                .equipment
                .set(EquipmentSlot::Mainhand, item("minecraft:iron_sword"));
            mob.mob.can_pick_up_loot = true;
        }
        let mut called = false;
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        let new = convert_to_with(
            &mut cx,
            husk,
            TransformReason::Drowned,
            ConversionParams::single(keep, preserve),
            |_, _| called = true,
        )
        .unwrap();
        assert!(called, "the callback ran");
        let converted = mob_of(&world, new);
        let sword = converted.mob.equipment.get(EquipmentSlot::Mainhand);
        assert_eq!(!sword.is_empty(), keep, "keep_equipment {keep}");
        assert_eq!(
            converted.mob.can_pick_up_loot, preserve,
            "preserve {preserve}"
        );
    }
}

// ---- the combat behaviors ----

const PLAYER: i32 = 900;

fn combat_harness() -> Harness {
    let mut h = Harness::new("minecraft:zombie", Vec3::new(0.5, 64.0, 0.5));
    h.world.context().environment.difficulty = 2;
    h.world
        .add_player(PlayerFacts::standing(PLAYER, Vec3::new(1.0, 64.0, 0.5)));
    h
}

fn memories(ids: &[MemoryId]) -> Memories {
    let mut memories = Memories::default();
    for &id in ids {
        memories.register(id);
    }
    memories
}

#[allow(clippy::unnecessary_wraps, reason = "a target finder")]
fn player_finder(_: &mut crate::entity::ai::AiCx<'_, '_>, _: &mut Memories) -> Option<EntityRef> {
    Some(EntityRef::Player(PLAYER))
}

#[test]
fn m11c1_seam_start_attacking_sets_the_found_target() {
    let mut h = combat_harness();
    let mut m = memories(StartAttacking::REQUIRED);
    m.set(MemoryId::CantReachWalkTargetSince, MemoryValue::Long(5));
    let mut start = StartAttacking::new(TargetFinder(player_finder));
    assert!(h.run(|cx| start.trigger(cx, &mut m, 0)));
    assert_eq!(
        m.entity(MemoryId::AttackTarget),
        Some(EntityRef::Player(PLAYER))
    );
    assert!(!m.has(MemoryId::CantReachWalkTargetSince));
    // With a target already, it does not run.
    assert!(!h.run(|cx| start.trigger(cx, &mut m, 0)));
    // On peaceful a player cannot be attacked.
    let mut m = memories(StartAttacking::REQUIRED);
    h.world.context().environment.difficulty = 0;
    assert!(!h.run(|cx| start.trigger(cx, &mut m, 0)));
    assert!(!m.has(MemoryId::AttackTarget));
}

fn mark_erased(_: &mut crate::entity::ai::AiCx<'_, '_>, memories: &mut Memories, _: EntityRef) {
    memories.set(MemoryId::AttackCoolingDown, MemoryValue::Bool(true));
}

#[test]
fn m11c1_seam_stop_attacking_erases_invalid_and_forgotten_targets() {
    let mut h = combat_harness();
    let mut stop = StopAttackingIfTargetInvalid {
        on_erased: Some(TargetErased(mark_erased)),
        ..StopAttackingIfTargetInvalid::default()
    };
    let mut ids = StopAttackingIfTargetInvalid::REQUIRED.to_vec();
    ids.push(MemoryId::AttackCoolingDown);
    // A valid target is kept (the one-shot still runs).
    let mut m = memories(&ids);
    m.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Player(PLAYER)),
    );
    assert!(h.run(|cx| stop.trigger(cx, &mut m, 0)));
    assert!(m.has(MemoryId::AttackTarget));
    // 200 ticks without reaching it is not yet tiring; 201 is.
    m.set(MemoryId::CantReachWalkTargetSince, MemoryValue::Long(-200));
    assert!(h.run(|cx| stop.trigger(cx, &mut m, 0)));
    assert!(m.has(MemoryId::AttackTarget));
    m.set(MemoryId::CantReachWalkTargetSince, MemoryValue::Long(-201));
    assert!(h.run(|cx| stop.trigger(cx, &mut m, 0)));
    assert!(!m.has(MemoryId::AttackTarget));
    assert!(m.has(MemoryId::AttackCoolingDown), "the callback ran first");
    // A target that left the level is erased.
    let mut m = memories(&ids);
    m.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(EntityRef::Stored(4242)),
    );
    assert!(h.run(|cx| stop.trigger(cx, &mut m, 0)));
    assert!(!m.has(MemoryId::AttackTarget));
    // Without a target it does not run.
    assert!(!h.run(|cx| stop.trigger(cx, &mut m, 0)));
}

#[test]
fn m11c1_seam_melee_attack_hits_a_visible_target_in_reach_and_cools_down() {
    let mut h = combat_harness();
    let target = EntityRef::Player(PLAYER);
    let mut melee = MeleeAttack::new(20);
    let mut m = memories(MeleeAttack::REQUIRED);
    m.set(MemoryId::AttackTarget, MemoryValue::Entity(target));
    // Not visible: no hit.
    m.set(
        MemoryId::NearestVisibleLivingEntities,
        MemoryValue::Visible(NearestVisible::new(Vec::new())),
    );
    assert!(!h.run(|cx| melee.trigger(cx, &mut m, 0)));
    m.set(
        MemoryId::NearestVisibleLivingEntities,
        MemoryValue::Visible(NearestVisible::new(vec![target])),
    );
    assert!(h.run(|cx| melee.trigger(cx, &mut m, 0)));
    assert_eq!(m.ttl(MemoryId::AttackCoolingDown), Some(20));
    assert_eq!(
        m.get(MemoryId::LookTarget),
        Some(&MemoryValue::Look(PositionTracker::Entity(target, true)))
    );
    // Cooling down: no second hit.
    assert!(!h.run(|cx| melee.trigger(cx, &mut m, 0)));
    // Out of reach: no hit.
    m.erase(MemoryId::AttackCoolingDown);
    h.world
        .add_player(PlayerFacts::standing(PLAYER, Vec3::new(6.0, 64.0, 0.5)));
    assert!(!h.run(|cx| melee.trigger(cx, &mut m, 0)));
}

#[test]
fn m11c1_seam_walk_to_an_attack_target_out_of_reach() {
    let mut h = combat_harness();
    let target = EntityRef::Player(PLAYER);
    let BehaviorNode::OneShot(OneShotKind::SetWalkTargetFromAttackTargetIfTargetOutOfReach(
        mut walk,
    )) = SetWalkTargetFromAttackTargetIfTargetOutOfReach::node(1.25)
    else {
        unreachable!()
    };
    let mut m = memories(SetWalkTargetFromAttackTargetIfTargetOutOfReach::REQUIRED);
    m.set(MemoryId::AttackTarget, MemoryValue::Entity(target));
    m.set(
        MemoryId::NearestVisibleLivingEntities,
        MemoryValue::Visible(NearestVisible::new(vec![target])),
    );
    m.set(
        MemoryId::WalkTarget,
        MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Point(Vec3::ZERO),
            speed: 1.0,
            close_enough: 0,
        }),
    );
    // Visible and in melee reach: the walk target is erased.
    assert!(h.run(|cx| walk.trigger(cx, &mut m, 0)));
    assert!(!m.has(MemoryId::WalkTarget));
    // Far away: walk to it and look at it.
    h.world
        .add_player(PlayerFacts::standing(PLAYER, Vec3::new(10.0, 64.0, 0.5)));
    assert!(h.run(|cx| walk.trigger(cx, &mut m, 0)));
    assert_eq!(
        m.get(MemoryId::WalkTarget),
        Some(&MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Entity(target, false),
            speed: 1.25,
            close_enough: 0,
        }))
    );
    assert_eq!(
        m.get(MemoryId::LookTarget),
        Some(&MemoryValue::Look(PositionTracker::Entity(target, true)))
    );
}

// ---- the mob crossbow ----

#[test]
fn m11c1_seam_mob_crossbow_charges_and_fires_through_the_crossbow_code() {
    let mut h = Harness::new("minecraft:pillager", Vec3::new(0.5, 64.0, 0.5));
    h.world.context().environment.difficulty = 2;
    h.world
        .add_player(PlayerFacts::standing(PLAYER, Vec3::new(8.5, 64.0, 0.5)));
    let id = h.id;
    mob_mut(&mut h.world, id)
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, item("minecraft:crossbow"));
    assert_eq!(super::crossbow::uncertainty(2), 6.0);
    h.mob(super::crossbow::start_charging);
    assert!(h.mob(|cx| super::crossbow::is_charging(cx)));
    let mut ticks = 0;
    while !h.mob(|cx| super::crossbow::charge_finished(cx)) {
        super::living::with_living(&mut h.world, id, |state, ctx| {
            crate::inventory::use_state::updating_using_item(state, ctx);
        });
        ticks += 1;
        assert!(ticks <= 30, "the charge ends");
    }
    assert_eq!(ticks, 25, "the crossbow's charge duration");
    h.mob(super::crossbow::stop_charging);
    assert!(!h.mob(|cx| super::crossbow::is_charging(cx)));
    let crossbow = mob_of(&h.world, id)
        .mob
        .equipment
        .get(EquipmentSlot::Mainhand)
        .clone();
    assert!(
        super::crossbow::is_charged(&crossbow),
        "loaded with a fresh arrow"
    );
    let before = h.world.context_ref().entities.len();
    let shot = h.mob(|cx| {
        super::crossbow::perform_crossbow_attack(
            cx,
            Some(EntityRef::Player(PLAYER)),
            super::crossbow::MOB_CROSSBOW_POWER,
        )
    });
    assert!(shot);
    assert_eq!(
        h.world.context_ref().entities.len(),
        before + 1,
        "one arrow"
    );
    let crossbow = mob_of(&h.world, id)
        .mob
        .equipment
        .get(EquipmentSlot::Mainhand)
        .clone();
    assert!(!super::crossbow::is_charged(&crossbow));
    let uuid = h.world.context_ref().entities.get(id).unwrap().base.uuid;
    let arrow = h
        .world
        .context_ref()
        .entities
        .iter()
        .find_map(|entity| match &entity.kind {
            EntityKind::Projectile(projectile) => Some((entity.base.motion, projectile.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(arrow.1.common.owner, Some(uuid));
    let state = arrow.1.kind.arrow().unwrap();
    assert_eq!(state.pickup, crate::entity::projectile::Pickup::Disallowed);
    assert!(!state.crit);
    assert!(arrow.0.x > 0.0, "aimed at the player in +x");
    // An empty crossbow shoots nothing.
    let again = h.mob(|cx| {
        super::crossbow::perform_crossbow_attack(cx, Some(EntityRef::Player(PLAYER)), 1.6)
    });
    assert!(!again);
}
