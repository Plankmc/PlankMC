//! WF's focused tests (`m11d_wf`): the wolf codec, synched values, spawn variants, taming,
//! sitting, collar dye, food, sounds, spawn rules and owner exclusion.

use plank_items::ItemId;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::LivingFacts;
use crate::entity::data::DataValue;
use crate::entity::mob::kinds;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const PLAYER: i32 = 5;

fn wolf_type() -> i32 {
    crate::entity::types::type_id("minecraft:wolf").unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

fn facts(hand: ItemId) -> PlayerFacts {
    let mut facts = PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = hand;
    facts
}

fn world_with(hand: ItemId) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    world.add_player(facts(hand));
    let id = world.add_mob("minecraft:wolf", AT);
    (world, id)
}

fn mob_of(world: &MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn wolf_of(world: &MemoryWorld, id: i32) -> WolfData {
    match &mob_of(world, id).species {
        Species::Wolf(data) => data.clone(),
        _ => panic!("not a wolf"),
    }
}

fn edit_wolf(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut WolfData)) {
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    let Species::Wolf(data) = &mut mob.species else {
        panic!("not a wolf")
    };
    f(data);
}

fn interact(world: &mut MemoryWorld, id: i32, hand: Hand) -> InteractionResult {
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    kinds::interact(&mut cx, PLAYER, hand)
}

fn entity_events(world: &MemoryWorld) -> Vec<i8> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::EntityEvent { event, .. } => Some(*event),
            _ => None,
        })
        .collect()
}

/// A seed whose first `E.nextInt(3)` is 0 (or not).
fn seed_with_roll(want_zero: bool) -> i64 {
    (0..1000)
        .find(|seed| (JavaRandom::new(*seed).next_int(3) == 0) == want_zero)
        .unwrap()
}

#[test]
fn m11d_wf_codec_round_trips_the_defaults() {
    let data = WolfData::default();
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("CollarColor"), Some(&Tag::Byte(14)));
    assert_eq!(
        out.get("variant"),
        Some(&Tag::String("minecraft:pale".to_owned()))
    );
    assert_eq!(
        out.get("sound_variant"),
        Some(&Tag::String("minecraft:classic".to_owned()))
    );
    assert_eq!(out.get("Sitting"), Some(&Tag::Byte(0)));
    assert_eq!(out.get("Owner"), None);
    let mut back = WolfData::default();
    back.load(&out);
    assert_eq!(back, data);
}

#[test]
fn m11d_wf_codec_reads_the_collar_and_normalizes_an_unknown_id() {
    for (byte, expected) in [(3, 3), (15, 15), (99, 0), (-1, 0)] {
        let nbt = Compound::new().with("CollarColor", Tag::Byte(byte));
        let mut data = WolfData::default();
        data.load(&nbt);
        assert_eq!(data.collar, expected, "byte {byte}");
    }
    let mut data = WolfData::default();
    data.load(&Compound::new());
    assert_eq!(data.collar, 14, "the default is red");
}

#[test]
fn m11d_wf_codec_reads_known_variants_and_keeps_unknown_ones() {
    let nbt = Compound::new()
        .with("variant", "spotted")
        .with("sound_variant", "minecraft:puglin");
    let mut data = WolfData::default();
    data.load(&nbt);
    assert_eq!(
        data.variant, "minecraft:spotted",
        "a bare name gets the namespace"
    );
    assert_eq!(data.sound_variant, "minecraft:puglin");
    let nbt = Compound::new()
        .with("variant", "minecraft:not_a_wolf")
        .with("sound_variant", "minecraft:not_a_sound");
    let mut data = WolfData::default();
    data.load(&nbt);
    assert_eq!(data.variant, "minecraft:pale");
    assert_eq!(data.sound_variant, "minecraft:classic");
}

#[test]
fn m11d_wf_codec_preserves_a_malformed_owner() {
    let raw = Tag::Int(7);
    let nbt = Compound::new().with("Owner", raw.clone());
    let mut data = WolfData::default();
    data.load(&nbt);
    assert_eq!(data.tame.raw_owner(), Some(&raw));
    assert!(!data.tame.tame, "a malformed owner leaves it untamed");
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("Owner"), Some(&raw));
}

#[test]
fn m11d_wf_sync_writes_non_defaults() {
    let type_id = wolf_type();
    let mut wolf = WolfData {
        collar: 3,
        variant: "minecraft:woods",
        sound_variant: "minecraft:angry",
        ..WolfData::default()
    };
    wolf.tame.tame = true;
    wolf.tame.sitting = true;
    wolf.sitting_pose = true;
    let mut data = SynchedData::default();
    sync_data(type_id, &wolf, &mut data);
    let flags = index(type_id, "DATA_FLAGS_ID").unwrap();
    // Bit 1 in-sitting-pose, bit 4 tame.
    assert_eq!(data.get(flags), Some(&DataValue::Byte(5)));
    let collar = index(type_id, "DATA_COLLAR_COLOR").unwrap();
    assert_eq!(data.get(collar), Some(&DataValue::Int(3)));
    let variant = index(type_id, "DATA_VARIANT_ID").unwrap();
    assert_eq!(
        data.get(variant),
        Some(&DataValue::Encoded(vec![8])),
        "woods is the ninth variant"
    );
    let sound = index(type_id, "DATA_SOUND_VARIANT_ID").unwrap();
    assert_eq!(
        data.get(sound),
        Some(&DataValue::Encoded(vec![0])),
        "angry is the first sound"
    );
}

#[test]
fn m11d_wf_sync_leaves_defaults_unset() {
    let mut data = SynchedData::default();
    sync_data(wolf_type(), &WolfData::default(), &mut data);
    assert!(data.values().is_empty(), "{:?}", data.values());
}

#[test]
fn m11d_wf_finalize_draws_variant_then_sound_then_mob_part() {
    let mut world = MemoryWorld::new();
    // Plains: only the pale fallback matches. The chunk must exist for the zoomed biome.
    world.fill_biome(crate::environment::climate::biome_id("minecraft:plains").unwrap());
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(plank_types::BlockPos::new(8, 63, 8), stone);
    world.seed_randoms(7, 1234, 9);
    let mut wolf = spawn::create(&mut world, wolf_type(), AT);
    let mut group = SpawnGroupData::default();
    let mut expected = world.context_ref().random.clone();
    // The variant pick draws even over one survivor.
    expected.next_int_bounded(1);
    let sound = expected.next_int_bounded(7);
    // The ageable part draws no baby roll (the pack group data says no), then Mob's part.
    expected.triangle(0.0, 0.114_850_000_000_000_01);
    expected.next_float();
    spawn::finalize_spawn(&mut world, &mut wolf, SpawnReason::Natural, &mut group);
    let EntityKind::Mob(mob) = &wolf.kind else {
        panic!("not a mob")
    };
    let Species::Wolf(data) = &mob.species else {
        panic!("not a wolf")
    };
    assert_eq!(data.variant, "minecraft:pale");
    assert_eq!(
        data.sound_variant,
        WOLF_SOUND_VARIANTS[usize::try_from(sound).unwrap()]
    );
    assert!(
        group.ageable.is_some_and(|group| !group.should_spawn_baby),
        "the pack group data forbids babies"
    );
    assert_eq!(
        world.context().random.next_int_bounded(1000),
        expected.next_int_bounded(1000),
        "the level random is exactly where the draws leave it"
    );
}

#[test]
fn m11d_wf_taming_rolls_one_in_three() {
    let (mut world, id) = world_with(item("minecraft:bone"));
    world.context().entity_random.set_seed(seed_with_roll(true));
    let result = interact(&mut world, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    let wolf = wolf_of(&world, id);
    assert!(wolf.tame.tame);
    assert!(wolf.tame.sitting, "a freshly tamed wolf sits");
    assert_eq!(wolf.tame.owner, Some(u128::from(PLAYER.cast_unsigned())));
    assert_eq!(mob_of(&world, id).living.health, 40.0);
    assert!(
        (mob_of(&world, id)
            .living
            .attributes
            .base("minecraft:max_health")
            - 40.0)
            .abs()
            < f64::EPSILON
    );
    assert_eq!(entity_events(&world), vec![7]);
    assert_eq!(mob_of(&world, id).mob.target, None);

    let (mut world, id) = world_with(item("minecraft:bone"));
    world
        .context()
        .entity_random
        .set_seed(seed_with_roll(false));
    let result = interact(&mut world, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    assert!(!wolf_of(&world, id).tame.tame);
    assert_eq!(entity_events(&world), vec![6]);
}

#[test]
fn m11d_wf_an_owned_wolf_toggles_sitting_with_an_empty_hand() {
    let (mut world, id) = world_with(ItemId::AIR);
    edit_wolf(&mut world, id, |wolf| {
        wolf.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        wolf.tame.tame = true;
    });
    let result = interact(&mut world, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert!(wolf_of(&world, id).tame.sitting);
    interact(&mut world, id, Hand::Main);
    assert!(!wolf_of(&world, id).tame.sitting);
    let flags = index(wolf_type(), "DATA_FLAGS_ID").unwrap();
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .data
            .get(flags),
        Some(&DataValue::Byte(4)),
        "not sitting, still tamed: only the tame bit is set"
    );
}

#[test]
fn m11d_wf_a_collar_dye_changes_the_collar() {
    let (mut world, id) = world_with(item("minecraft:blue_dye"));
    edit_wolf(&mut world, id, |wolf| {
        wolf.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        wolf.tame.tame = true;
    });
    let result = interact(&mut world, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert_eq!(wolf_of(&world, id).collar, 11, "blue");
    let collar = index(wolf_type(), "DATA_COLLAR_COLOR").unwrap();
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .data
            .get(collar),
        Some(&DataValue::Int(11))
    );
}

#[test]
fn m11d_wf_a_tamed_wolf_heals_from_meat() {
    let (mut world, id) = world_with(item("minecraft:beef"));
    edit_wolf(&mut world, id, |wolf| {
        wolf.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        wolf.tame.tame = true;
    });
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.living.health = 4.0;
    }
    let result = interact(&mut world, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert!(mob_of(&world, id).living.health > 4.0);
}

#[test]
fn m11d_wf_can_attack_excludes_the_owner() {
    let (mut world, id) = world_with(ItemId::AIR);
    edit_wolf(&mut world, id, |wolf| {
        wolf.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        wolf.tame.tame = true;
    });
    let owner = world.players()[0];
    let other = world.add_mob("minecraft:zombie", Vec3::new(3.5, 64.0, 0.5));
    let mut players = NoPlayers;
    let cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let owner: LivingFacts = crate::entity::mob::player_facts(&owner);
    let other: LivingFacts =
        crate::entity::mob::mob_facts(cx.world.context_ref().entities.get(other).unwrap()).unwrap();
    assert!(!kinds::can_attack(&cx, &owner), "never its owner");
    assert!(kinds::can_attack(&cx, &other), "another mob is a target");
}

#[test]
fn m11d_wf_sounds_follow_the_sound_variant() {
    let (mut world, id) = world_with(ItemId::AIR);
    let classic = super::super::super::sounds::sound_id("minecraft:entity.wolf.ambient");
    assert_eq!(sounds(mob_of(&world, id)).ambient, classic);
    edit_wolf(&mut world, id, |wolf| {
        wolf.sound_variant = "minecraft:big";
    });
    assert_eq!(
        sounds(mob_of(&world, id)).ambient,
        super::super::super::sounds::sound_id("minecraft:entity.wolf_big.ambient")
    );
    // A baby uses the baby set of any sound variant.
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.mob.ageable = Some(crate::entity::mob::state::AgeableState {
            age: -24_000,
            ..crate::entity::mob::state::AgeableState::default()
        });
    }
    assert_eq!(
        sounds(mob_of(&world, id)).ambient,
        super::super::super::sounds::sound_id("minecraft:entity.baby_wolf.ambient")
    );
}

#[test]
fn m11d_wf_spawn_rules_need_a_wolf_floor_and_light() {
    let mut world = MemoryWorld::new();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), grass);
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
fn m11d_wf_is_food_is_the_wolf_food_tag() {
    assert!(is_food(item("minecraft:beef")));
    assert!(is_food(item("minecraft:rotten_flesh")));
    assert!(!is_food(item("minecraft:bone")));
    assert!(kinds::is_food(wolf_type(), item("minecraft:beef")));
}

/// The wolf's `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_wf_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{digest, spawn_line};
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"wolf") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => crate::entity::mob::tests::a_line(path),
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
        if digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert!(checked >= 19, "the A and S lines ({checked})");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A player at `feet` holding `hand` in the main hand.
fn facts_at(hand: ItemId, feet: Vec3) -> PlayerFacts {
    let mut facts = PlayerFacts::standing(PLAYER, feet);
    facts.hands[0] = hand;
    facts
}

#[test]
fn m11d_wf_follow_owner_teleports_to_a_far_owner() {
    use crate::entity::ai::goal::tame::FollowOwnerGoal;
    use crate::entity::ai::test_support::Harness;
    let mut h = Harness::new("minecraft:wolf", AT);
    let owner_at = Vec3::new(40.5, 64.0, 8.5);
    h.world.add_player(facts_at(ItemId::AIR, owner_at));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in 34..=46 {
        for z in 2..=14 {
            h.world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    edit_wolf(&mut h.world, h.id, |wolf| {
        wolf.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        wolf.tame.tame = true;
    });
    let mut goal = FollowOwnerGoal::new(1.0, 10.0, 2.0);
    h.run(|cx| {
        assert!(goal.can_use(cx), "the owner is loaded and 32 blocks away");
        goal.start(cx);
        goal.tick(cx);
    });
    let pos = h.world.context_ref().entities.get(h.id).unwrap().base.pos;
    assert!(
        pos.distance_squared(owner_at) < 12.0 * 12.0,
        "teleported next to the owner: {pos:?}"
    );
}

#[test]
fn m11d_wf_no_owner_means_no_following() {
    use crate::entity::ai::goal::tame::FollowOwnerGoal;
    use crate::entity::ai::test_support::Harness;
    let mut h = Harness::new("minecraft:wolf", AT);
    let mut goal = FollowOwnerGoal::new(1.0, 10.0, 2.0);
    h.run(|cx| {
        assert!(!goal.can_use(cx));
        goal.start(cx);
        goal.tick(cx);
    });
    assert_eq!(
        h.world.context_ref().entities.get(h.id).unwrap().base.pos,
        AT,
        "an ownerless wolf never teleports"
    );
}

#[test]
fn m11d_wf_sit_when_ordered_sets_the_pose() {
    use crate::entity::ai::goal::tame::SitWhenOrderedToGoal;
    use crate::entity::ai::test_support::Harness;
    let mut h = Harness::new("minecraft:wolf", AT);
    if let Some(entity) = h.world.context().entities.get_mut(h.id) {
        entity.base.on_ground = true;
    }
    edit_wolf(&mut h.world, h.id, |wolf| {
        wolf.tame.tame = true;
        wolf.tame.sitting = true;
    });
    let mut goal = SitWhenOrderedToGoal::new();
    h.run(|cx| {
        assert!(goal.can_use(cx));
        goal.start(cx);
        assert!(goal.can_continue(cx));
    });
    assert!(wolf_of(&h.world, h.id).sitting_pose);
    h.run(|cx| goal.stop(cx));
    assert!(!wolf_of(&h.world, h.id).sitting_pose);
}

#[test]
fn m11d_wf_beg_goal_sets_the_interested_flag_and_draws_the_look() {
    use crate::entity::ai::goal::adjusted_tick_delay;
    use crate::entity::ai::goal::tame::BegGoal;
    use crate::entity::ai::test_support::Harness;
    let mut h = Harness::new("minecraft:wolf", AT);
    h.world
        .add_player(facts_at(item("minecraft:bone"), Vec3::new(11.5, 64.0, 8.5)));
    let mut goal = BegGoal::new(8.0);
    let mut expected_look = 0;
    h.run(|cx| {
        let mut expected = cx.mob.e().clone();
        let draw = expected.next_int(40);
        expected_look = adjusted_tick_delay(false, 40 + draw);
        assert!(goal.can_use(cx), "the player holds a bone");
        goal.start(cx);
    });
    assert_eq!(goal.look_time, expected_look);
    let interested = index(wolf_type(), "DATA_INTERESTED_ID").unwrap();
    assert_eq!(
        h.world
            .context_ref()
            .entities
            .get(h.id)
            .unwrap()
            .base
            .data
            .get(interested),
        Some(&DataValue::Boolean(true))
    );
    h.run(|cx| goal.stop(cx));
    assert_eq!(
        h.world
            .context_ref()
            .entities
            .get(h.id)
            .unwrap()
            .base
            .data
            .get(interested),
        None
    );
}

#[test]
fn m11d_wf_anger_starts_on_a_player_target_with_its_draw() {
    let (mut world, id) = world_with(ItemId::AIR);
    world.seed_randoms(123, 7, 9);
    let mut expected = JavaRandom::new(123);
    let ticks = expected.next_int(381) + 400;
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    cx.set_target(
        Some(EntityRef::Player(PLAYER)),
        crate::hooks::TargetReason::TargetAttackedEntity,
    );
    anger::update_persistent_anger(&mut cx, true);
    assert!(anger::is_angry(&cx));
    let anger = anger::anger(cx.mob()).unwrap();
    assert_eq!(anger.end_time, cx.game_time() + i64::from(ticks));
    assert_eq!(anger.angry_at, Some(u128::from(PLAYER.cast_unsigned())));
    // The anger ends when the timer runs out.
    if let EntityKind::Mob(mob) = &mut cx.world.context().entities.get_mut(id).unwrap().kind
        && let Species::Wolf(wolf) = &mut mob.species
    {
        wolf.anger.end_time = 0;
    }
    assert!(!anger::is_angry(&cx));
}

#[test]
fn m11d_wf_breeding_child_takes_a_parent_variant_and_the_owner() {
    use crate::entity::mob::breeding::BreedOffspring;
    let (mut world, parent) = world_with(ItemId::AIR);
    let partner = world.add_mob("minecraft:wolf", Vec3::new(3.5, 64.0, 0.5));
    edit_wolf(&mut world, parent, |wolf| {
        wolf.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        wolf.tame.tame = true;
        wolf.variant = "minecraft:spotted";
        wolf.collar = 11;
    });
    edit_wolf(&mut world, partner, |wolf| {
        wolf.variant = "minecraft:snowy";
        wolf.collar = 14;
    });
    world.seed_randoms(42, 7, 9);
    let mut expected_collar = world.context_ref().random.clone();
    let collar = crate::entity::mob::kinds::sheep::mixed_color(11, 14, &mut expected_collar);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: parent,
    };
    let BreedOffspring::Child(child) = get_breed_offspring(&mut cx, partner) else {
        panic!("a wolf child");
    };
    let EntityKind::Mob(child_mob) = &child.kind else {
        panic!("not a mob")
    };
    let Species::Wolf(child_wolf) = &child_mob.species else {
        panic!("not a wolf")
    };
    assert!(child_wolf.tame.tame);
    assert_eq!(
        child_wolf.tame.owner,
        Some(u128::from(PLAYER.cast_unsigned()))
    );
    assert_eq!(
        child_mob.living.health, 40.0,
        "setTame applies the side effects"
    );
    assert!(
        child_wolf.variant == "minecraft:spotted" || child_wolf.variant == "minecraft:snowy",
        "a parent's variant"
    );
    assert_eq!(child_wolf.collar, collar);
    assert!(WOLF_SOUND_VARIANTS.contains(&child_wolf.sound_variant));
}

#[test]
fn m11d_wf_navigation_line_matches_the_oracle() {
    use std::fmt::Write;

    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;
    use crate::entity::mob::tests::digest;
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let (world, id) = world_with(ItemId::AIR);
    let nav = &mob_of(&world, id).ai.as_ref().unwrap().navigation;
    let mut line = format!(
        "N wolf nav={} eval={} doors={}/{} float={} malus:",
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
    let expected = DIGEST
        .lines()
        .find(|entry| entry.starts_with("N wolf "))
        .and_then(|entry| entry.rsplit_once(' '))
        .map(|(_, hash)| hash)
        .expect("the N wolf line");
    assert_eq!(digest(&line), expected, "{line}");
}

#[test]
fn m11d_wf_tail_angle_by_state() {
    let (mut world, id) = world_with(ItemId::AIR);
    {
        let mut players = NoPlayers;
        let cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(
            (tail_angle(&cx) - std::f32::consts::PI / 5.0).abs() < f32::EPSILON,
            "wild"
        );
    }
    edit_wolf(&mut world, id, |wolf| wolf.tame.tame = true);
    {
        let mut players = NoPlayers;
        let cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(
            (tail_angle(&cx) - 0.55 * std::f32::consts::PI).abs() < 1.0e-6,
            "tame, full health"
        );
    }
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.living.health = mob.living.max_health() / 2.0;
    }
    let mut players = NoPlayers;
    let cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert!(
        (tail_angle(&cx) - 0.35 * std::f32::consts::PI).abs() < 1.0e-6,
        "half health"
    );
}

#[test]
fn m11d_wf_wet_shake_starts_and_draws_its_pitch() {
    let (mut world, id) = world_with(ItemId::AIR);
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.on_ground = true;
    }
    edit_wolf(&mut world, id, |wolf| wolf.is_wet = true);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        // The ai step starts the shake (event 8) without a draw.
        let mut expected = cx.e().clone();
        crate::entity::mob::kinds::ai_step(&mut cx);
        assert_eq!(
            cx.e().next_int(1000),
            expected.next_int(1000),
            "no draw at the start"
        );
    }
    assert!(wolf_of(&world, id).is_shaking);
    assert_eq!(entity_events_of(&world), vec![8]);
    // The post tick animates it; the first frame draws the sound pitch (two floats).
    edit_wolf(&mut world, id, |wolf| wolf.is_wet = false);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        let mut expected = cx.e().clone();
        expected.next_float();
        expected.next_float();
        post_tick(&mut cx);
        assert_eq!(cx.e().next_int(1000), expected.next_int(1000));
    }
    let wolf = wolf_of(&world, id);
    assert!((wolf.shake_anim - 0.05).abs() < 1.0e-6);
}

/// The entity event bytes queued in `world`.
fn entity_events_of(world: &MemoryWorld) -> Vec<i8> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::EntityEvent { event, .. } => Some(*event),
            _ => None,
        })
        .collect()
}

#[test]
fn m11d_wf_wolf_armor_equips_repairs_and_is_sheared_off() {
    use plank_items::components::equippable::EquipmentSlot;
    use plank_items::{ComponentType, ComponentValue};
    let armor = item("minecraft:wolf_armor");
    let (mut world, id) = world_with(armor);
    edit_wolf(&mut world, id, |wolf| {
        wolf.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        wolf.tame.tame = true;
    });
    assert_eq!(
        interact(&mut world, id, Hand::Main),
        InteractionResult::Success(SwingSource::Client)
    );
    let body = mob_of(&world, id)
        .mob
        .equipment
        .get(EquipmentSlot::Body)
        .clone();
    assert_eq!(body.item(), armor);
    // A damaged armor is repaired by an armadillo scute while sitting, a twelfth of its max.
    let mut damaged = body;
    damaged.set(ComponentType::DAMAGE, ComponentValue::Int(40));
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.mob.equipment.set(EquipmentSlot::Body, damaged);
    }
    edit_wolf(&mut world, id, |wolf| wolf.tame.sitting = true);
    world.set_players(vec![facts(item("minecraft:armadillo_scute"))]);
    assert_eq!(
        interact(&mut world, id, Hand::Main),
        InteractionResult::Success(SwingSource::Client)
    );
    let repaired = mob_of(&world, id).mob.equipment.get(EquipmentSlot::Body);
    assert_eq!(repaired.damage(), 40 - repaired.max_damage().unwrap() / 8);
    // Shears take it off.
    world.set_players(vec![facts(item("minecraft:shears"))]);
    let before = world.context_ref().entities.iter().count();
    assert_eq!(
        interact(&mut world, id, Hand::Main),
        InteractionResult::Success(SwingSource::Client)
    );
    assert!(
        mob_of(&world, id)
            .mob
            .equipment
            .get(EquipmentSlot::Body)
            .is_empty()
    );
    assert!(
        world.context_ref().entities.iter().count() > before,
        "the armor drops"
    );
}

#[test]
fn m11d_wf_wolf_armor_absorbs_a_hit() {
    use crate::living::damage::DamageSource;
    use plank_items::ItemStack;
    use plank_items::components::equippable::EquipmentSlot;
    let (mut world, id) = world_with(ItemId::AIR);
    edit_wolf(&mut world, id, |wolf| {
        wolf.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        wolf.tame.tame = true;
    });
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.mob.equipment.set(
            EquipmentSlot::Body,
            ItemStack::of(item("minecraft:wolf_armor"), 1),
        );
    }
    let health = mob_of(&world, id).living.health;
    let source = DamageSource::of("minecraft:mob_attack");
    let outcome = crate::entity::mob::living::hurt_stored(&mut world, id, &source, 5.0);
    assert!(
        outcome.hurt,
        "{outcome:?} health={} armor={}",
        mob_of(&world, id).living.health,
        mob_of(&world, id)
            .mob
            .equipment
            .get(EquipmentSlot::Body)
            .damage()
    );
    assert_eq!(
        mob_of(&world, id).living.health,
        health,
        "the armor took it"
    );
    assert_eq!(
        mob_of(&world, id)
            .mob
            .equipment
            .get(EquipmentSlot::Body)
            .damage(),
        5
    );
    // A source bypassing wolf armor leaves the armor and hurts the wolf.
    let bypass = DamageSource::of("minecraft:magic");
    assert!(bypass.is_tagged("minecraft:bypasses_wolf_armor"));
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.living.damage_cooldown = 0;
    }
    let outcome = crate::entity::mob::living::hurt_stored(&mut world, id, &bypass, 2.0);
    assert!(outcome.hurt);
    assert!(mob_of(&world, id).living.health < health);
}

#[test]
fn m11d_wf_trace_lines_match_the_oracle() {
    const DT_FLAT: &str = include_str!("../../../ai/testdata/dt_flat.fx");
    let expected = crate::entity::ai::oracle_d::trace_lines();
    // The pet `trace` cases match the oracle every tick checked so far. The `canuse` cases
    // (`U` lines: each goal's flags, canUse and next random) need a U-line harness the trace
    // module does not have yet; the fixture already carries their text.
    for (case, mob, want) in [(0usize, "wolf", 81), (1, "cat", 101), (2, "ocelot", 101)] {
        let actual = crate::entity::mob::trace::run_case_in(&[DT_FLAT], "dt_flat", case);
        let mut matched = 0;
        for (tick, line) in actual.iter().enumerate() {
            let key = format!("dt_flat:{mob}:{case}:{tick}");
            let Some(expected) = expected.get(&key) else {
                break;
            };
            assert_eq!(line, expected, "{key}");
            matched += 1;
        }
        assert_eq!(matched, want, "dt_flat:{mob}:{case}");
    }
    assert!(
        expected.contains_key("dt_flat:wolf:13:U:goal:1:FloatGoal#1"),
        "the canuse text parses with the digest's key"
    );
}
