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
    plank_mojang::testing::install_registries().expect("official server jar");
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

fn sound_events(world: &MemoryWorld) -> Vec<(u32, f32, f32)> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::Sound {
                sound,
                volume,
                pitch,
                ..
            } => Some((*sound, *volume, *pitch)),
            _ => None,
        })
        .collect()
}

/// The world outbox's particle events: particle, count, position, spread and speed.
#[allow(
    clippy::type_complexity,
    reason = "one flat tuple of the event's fields"
)]
fn particle_events(
    world: &MemoryWorld,
) -> Vec<(
    crate::world::events::Particle,
    i32,
    [f64; 3],
    [f32; 3],
    [f32; 3],
)> {
    world
        .context_ref()
        .events
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::world::events::WorldEvent::Particles {
                particle,
                count,
                pos,
                dist,
                max_speed,
                ..
            } => Some((*particle, *count, *pos, *dist, *max_speed)),
            _ => None,
        })
        .collect()
}

/// Clears the hurt gate so the next hit on `id` lands.
fn clear_hurt_gate(world: &mut MemoryWorld, id: i32) {
    let entity = world.context().entities.get_mut(id).unwrap();
    entity.base.invulnerable_time = 0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.living.invulnerable_time = 0;
        mob.living.damage_cooldown = 0;
    }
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
    assert!(wolf.tame.sitting, "a freshly tamed wolf is ordered to sit");
    assert!(!wolf.sitting_pose, "the pose waits for the sit goal");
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
    assert_eq!(
        result,
        InteractionResult::SuccessWithoutItem(SwingSource::Client)
    );
    assert!(wolf_of(&world, id).tame.sitting);
    assert!(!wolf_of(&world, id).sitting_pose, "a click sets no pose");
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

/// A full-health owned wolf on its breeding cooldown, clicked with beef: the sitting
/// toggle answers without using the item (`SUCCESS.withoutItem`), so the hand keeps it.
#[test]
fn m11d_wf_sitting_toggle_with_food_keeps_the_item() {
    let (mut world, id) = world_with(item("minecraft:beef"));
    edit_wolf(&mut world, id, |wolf| {
        wolf.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        wolf.tame.tame = true;
    });
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    if let Some(ageable) = &mut mob.mob.ageable {
        ageable.age = 6000;
    }
    let result = interact(&mut world, id, Hand::Main);
    assert_eq!(
        result,
        InteractionResult::SuccessWithoutItem(SwingSource::Client),
        "the toggle does not use the beef"
    );
    assert!(wolf_of(&world, id).tame.sitting, "the sit toggle ran");
}

/// The `except` of every dye-use sound event queued in `world`.
fn dye_sounds(world: &MemoryWorld) -> Vec<Option<i32>> {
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

fn tame_wolf(world: &mut MemoryWorld, id: i32) {
    edit_wolf(world, id, |wolf| {
        wolf.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        wolf.tame.tame = true;
    });
}

#[test]
fn m11d_wf_a_collar_dye_changes_the_collar() {
    // 26.3 recolours silently.
    let (mut world, id) = world_with(item("minecraft:blue_dye"));
    tame_wolf(&mut world, id);
    let result = interact(&mut world, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert_eq!(wolf_of(&world, id).collar, 11, "blue");
    assert!(dye_sounds(&world).is_empty(), "26.3 has no dye sound");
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

    // 26.4 plays `item.dye.use` for everyone but the player.
    let (mut world, id) = world_with(item("minecraft:blue_dye"));
    tame_wolf(&mut world, id);
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        assert_eq!(
            interact(&mut world, id, Hand::Main),
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(dye_sounds(&world), vec![Some(PLAYER)]);
    });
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

/// Feeding a tame wolf (`TamableAnimal.feed`) heals it and plays nothing:
/// `Animal.playEatingSound` is empty, `Wolf` does not override it, and neither the
/// consumed item nor its use plays a sound there. No voice-pitch draws either.
#[test]
fn feeding_a_tamed_wolf_plays_no_eating_sound() {
    let (mut world, id) = world_with(item("minecraft:beef"));
    edit_wolf(&mut world, id, |wolf| {
        wolf.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        wolf.tame.tame = true;
    });
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.living.health = 4.0;
    }
    world.context().entity_random.set_seed(42);
    let result = interact(&mut world, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Client));
    assert!(
        mob_of(&world, id).living.health > 4.0,
        "the feeding still heals"
    );
    let events = world.context_ref().events.entities.events().to_vec();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, crate::entity::events::EntityEvent::Sound { .. })),
        "no sound when a tame wolf is fed: {events:?}"
    );
    let mut reference = JavaRandom::new(42);
    assert_eq!(
        world.context().entity_random.next_int_unbounded(),
        reference.next_int_unbounded(),
        "feeding draws no voice pitch"
    );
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

/// An ordered wolf stays up while its owner within 12 blocks was recently hurt.
#[test]
fn an_ordered_wolf_does_not_sit_while_its_owner_is_attacked_nearby() {
    use crate::entity::ai::goal::tame::SitWhenOrderedToGoal;
    use crate::entity::ai::test_support::Harness;
    let owner: i32 = 100;
    for (distance, hurt, sits) in [(5.0, false, true), (5.0, true, false), (13.0, true, true)] {
        let mut h = Harness::new("minecraft:wolf", AT);
        if let Some(entity) = h.world.context().entities.get_mut(h.id) {
            entity.base.on_ground = true;
        }
        edit_wolf(&mut h.world, h.id, |wolf| {
            wolf.tame.set_owner(Some(u128::from(owner.unsigned_abs())));
            wolf.tame.tame = true;
            wolf.tame.sitting = true;
        });
        let facts = PlayerFacts::standing(owner, Vec3::new(AT.x + distance, AT.y, AT.z));
        h.world.add_player(facts);
        let mut players = crate::world::memory::MemoryPlayers::new();
        players.add(facts);
        if hurt {
            players.get_mut(owner).unwrap().last_hurt_by =
                Some((crate::entity::EntityRef::Stored(h.id), 1));
        }
        let mut mob = MobCtx {
            world: &mut h.world,
            players: &mut players,
            id: h.id,
        };
        let mut cx = crate::entity::ai::AiCx {
            mob: &mut mob,
            nav: &mut h.nav,
            moves: &mut h.moves,
            look: &mut h.look,
            jump: &mut h.jump,
            sensing: &mut h.sensing,
        };
        assert_eq!(
            SitWhenOrderedToGoal::new().can_use(&mut cx),
            sits,
            "distance {distance}, hurt {hurt}"
        );
    }
}

#[test]
fn a_sitting_wolf_raises_its_head_less() {
    let (mut world, id) = world_with(ItemId::AIR);
    let pitch = |world: &MemoryWorld| kinds::max_head_pitch(mob_of(world, id));
    assert!((pitch(&world) - 40.0).abs() < f32::EPSILON);
    edit_wolf(&mut world, id, |wolf| wolf.sitting_pose = true);
    assert!((pitch(&world) - 20.0).abs() < f32::EPSILON);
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
    edit_wolf(&mut world, id, |wolf| {
        wolf.tame.sitting = true;
        wolf.sitting_pose = true;
    });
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

/// `Wolf.actuallyHurt` plays `item.wolf_armor.crack` when the hit changes the armor's crack
/// stage, and `Wolf.mobInteract` plays `item.wolf_armor.repair` when a scute repairs it;
/// both are `playSound` at the wolf, so a silent wolf plays neither.
#[test]
fn m11d_wf_wolf_armor_crack_and_repair_sounds() {
    use crate::entity::mob::sounds::sound_id;
    use crate::living::damage::DamageSource;
    use plank_items::ItemStack;
    use plank_items::components::equippable::EquipmentSlot;
    let crack = sound_id("minecraft:item.wolf_armor.crack").unwrap();
    let repair = sound_id("minecraft:item.wolf_armor.repair").unwrap();
    let (mut world, id) = world_with(ItemId::AIR);
    edit_wolf(&mut world, id, |wolf| {
        wolf.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        wolf.tame.tame = true;
    });
    let armor = ItemStack::of(item("minecraft:wolf_armor"), 1);
    let max = armor.max_damage().unwrap();
    assert_eq!(max, 64);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.mob.equipment.set(EquipmentSlot::Body, armor);
    }
    let source = DamageSource::of("minecraft:mob_attack");
    // 5 of 64: the fraction 59/64 crosses the 0.95 stage.
    assert!(crate::entity::mob::living::hurt_stored(&mut world, id, &source, 5.0).hurt);
    assert_eq!(
        sound_events(&world)
            .iter()
            .filter(|(sound, ..)| *sound == crack)
            .count(),
        1
    );
    // The crack also sends 20 armadillo scute item particles one block above the wolf.
    let scute = plank_items::ItemId::from_name("minecraft:armadillo_scute").unwrap();
    assert_eq!(
        particle_events(&world),
        [(
            crate::world::events::Particle::Item(scute),
            20,
            [AT.x, AT.y + 1.0, AT.z],
            [0.2, 0.1, 0.2],
            [0.1, 0.1, 0.1]
        )]
    );
    // One more point stays inside the same stage: no second crack.
    clear_hurt_gate(&mut world, id);
    assert!(crate::entity::mob::living::hurt_stored(&mut world, id, &source, 1.0).hurt);
    assert_eq!(
        sound_events(&world)
            .iter()
            .filter(|(sound, ..)| *sound == crack)
            .count(),
        1,
        "an unchanged crack stage is quiet"
    );
    assert_eq!(particle_events(&world).len(), 1, "and sends no particles");
    // A silent wolf plays neither the crack ...
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.living.invulnerable_time = 0;
        mob.living.damage_cooldown = 0;
    }
    world.context().entities.get_mut(id).unwrap().base.silent = true;
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .invulnerable_time = 0;
    // 26 more points: 32/64 crosses into the medium stage.
    assert!(crate::entity::mob::living::hurt_stored(&mut world, id, &source, 26.0).hurt);
    assert_eq!(
        sound_events(&world)
            .iter()
            .filter(|(sound, ..)| *sound == crack)
            .count(),
        1,
        "a silent wolf cracks silently"
    );
    // The particles are not silence-gated (the official sends them after playSound).
    assert_eq!(
        particle_events(&world).len(),
        2,
        "the stage change still bursts"
    );
    // ... nor the repair.
    edit_wolf(&mut world, id, |wolf| {
        wolf.tame.sitting = true;
        wolf.sitting_pose = true;
    });
    world.set_players(vec![facts(item("minecraft:armadillo_scute"))]);
    assert_eq!(
        interact(&mut world, id, Hand::Main),
        InteractionResult::Success(SwingSource::Client)
    );
    assert!(
        !sound_events(&world)
            .iter()
            .any(|(sound, ..)| *sound == repair),
        "a silent wolf repairs silently"
    );
    // An audible wolf repairs with the cue, at unit volume and pitch.
    world.context().entities.get_mut(id).unwrap().base.silent = false;
    assert_eq!(
        interact(&mut world, id, Hand::Main),
        InteractionResult::Success(SwingSource::Client)
    );
    assert!(
        sound_events(&world)
            .iter()
            .any(|(sound, volume, pitch)| *sound == repair
                && (*volume - 1.0).abs() < f32::EPSILON
                && (*pitch - 1.0).abs() < f32::EPSILON)
    );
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

/// The oracle's child fields of `breed.digest`'s `wolf:<seed>` cases except the `R` line's
/// `ar`/`br`: `(seed, child variant index, child collar, child sound index, first parent
/// tame, the level random's next long)`. `ar`/`br` shift by design: the child constructor
/// draws the child's UUID and yaw from the shared `E` (design D5) where the official jar's
/// child uses its own random, and the experience orb's `Value` follows those shifted draws;
/// `lr` is checked because only the collar mix draws from the level random.
#[allow(clippy::unreadable_literal)]
const WOLF_BREED: [(i64, usize, u8, usize, bool, u64); 64] = [
    (0, 8, 0, 5, true, 0xb1df63375e46e37au64),
    (1, 1, 14, 5, false, 0x8298c9f013e56eeau64),
    (2, 2, 3, 6, true, 0x9317925f9e7295d3u64),
    (3, 3, 14, 0, false, 0x5b0fe4705c57d105u64),
    (4, 4, 4, 1, true, 0x6654b5a67223e092u64),
    (5, 5, 14, 5, false, 0xdfc450320f69f79au64),
    (6, 6, 7, 4, true, 0x130e4f44b4e5f4adu64),
    (7, 6, 14, 2, false, 0x7c245cfeb7f32e80u64),
    (8, 7, 9, 0, true, 0xf7dd41a3dc4ff1d6u64),
    (9, 8, 14, 3, false, 0x4541c0675db9d731u64),
    (10, 1, 11, 3, true, 0x55f3767f0b40e2ffu64),
    (11, 1, 14, 3, false, 0xe1fbe7da01b239u64),
    (12, 3, 12, 0, true, 0x7b006303664b6525u64),
    (13, 4, 14, 1, false, 0x533ca8757fc357c7u64),
    (14, 4, 14, 5, true, 0x31d222a4cf673cfau64),
    (15, 5, 14, 2, false, 0xd09cb07486dd6479u64),
    (16, 7, 1, 1, true, 0xff4fc629e3feb632u64),
    (17, 7, 14, 3, false, 0x7cc854e295b45ec4u64),
    (18, 0, 3, 2, true, 0x79dc7cc7fd5ed670u64),
    (19, 0, 14, 1, false, 0x6e7fd760230306abu64),
    (20, 1, 4, 2, true, 0x8033d6cd476611a4u64),
    (21, 3, 14, 1, false, 0xf87c36b6e8bdb84du64),
    (22, 4, 7, 6, true, 0x54d7f754c2290864u64),
    (23, 5, 14, 4, false, 0xa30daeb290b18bf8u64),
    (24, 5, 8, 2, true, 0x6823bffe7244d4bau64),
    (25, 6, 14, 2, false, 0xd6a5b9b2a880f39u64),
    (26, 7, 11, 2, true, 0x48b4688ba3f17699u64),
    (27, 8, 14, 3, false, 0x912ff124ac75000cu64),
    (28, 0, 13, 0, true, 0x70870573fa86c125u64),
    (29, 1, 14, 2, false, 0xf8795771f642240du64),
    (30, 3, 14, 5, true, 0x53e09212b5ad25b4u64),
    (31, 4, 14, 4, false, 0x6386fca617d62698u64),
    (32, 4, 0, 2, true, 0x254edf95a66d1495u64),
    (33, 6, 14, 3, false, 0xa0b9baf3e932c323u64),
    (34, 6, 3, 0, true, 0xd48719cf53e693d3u64),
    (35, 7, 14, 1, false, 0xd8f03ec01ef34a03u64),
    (36, 0, 4, 1, true, 0x4a86689d4f17b1d9u64),
    (37, 1, 14, 1, false, 0xd6002e16986ae11u64),
    (38, 1, 6, 0, true, 0x970f739c79cd6d35u64),
    (39, 2, 14, 6, false, 0x90899b4fcb13a362u64),
    (40, 4, 9, 3, true, 0x6fc0c326df68aa47u64),
    (41, 4, 14, 3, false, 0x7c672bae7f85f62du64),
    (42, 6, 10, 6, true, 0x919fe731990157u64),
    (43, 7, 14, 6, false, 0x5b781d5fd3651a34u64),
    (44, 7, 12, 6, true, 0xabed86315d4edbe2u64),
    (45, 0, 14, 2, false, 0x1b6bbf7f3637940u64),
    (46, 0, 15, 1, true, 0x9fe9925ffb19691u64),
    (47, 0, 14, 0, false, 0x4d18547e837bb41du64),
    (48, 1, 1, 4, true, 0x6870c3b99945de5au64),
    (49, 4, 14, 3, false, 0xfb908e5d6facd854u64),
    (50, 3, 3, 4, true, 0x65ee9f03109c1199u64),
    (51, 6, 14, 2, false, 0xfebe387a5910d214u64),
    (52, 7, 5, 1, true, 0x36ca0438b010f161u64),
    (53, 8, 14, 2, false, 0x81c6796bf98975dau64),
    (54, 0, 7, 2, true, 0x7dad9b502dbf941eu64),
    (55, 1, 14, 5, false, 0x5265ec38a508bcfau64),
    (56, 0, 9, 2, true, 0x8750c10c40a9099du64),
    (57, 3, 14, 5, false, 0xd50a8f354e90681cu64),
    (58, 4, 10, 5, true, 0x1831d687a8675b76u64),
    (59, 5, 14, 2, false, 0x9f00abe38b4e613u64),
    (60, 4, 13, 0, true, 0x41abacabacc931cdu64),
    (61, 5, 14, 5, false, 0xdedb85029e9ccdbau64),
    (62, 6, 15, 5, true, 0x1f44711c6b1382c4u64),
    (63, 0, 14, 5, false, 0x325b3cc95e58af6du64),
];

/// The oracle's child fields for all 64 wolf breed seeds: the variant from `E.nextBoolean`,
/// the mixed collar from `L` (only for a tame first parent), the sound variant and the owner
/// it passes on.
#[test]
fn m11d_wf_breed_fields_match_the_oracle() {
    use crate::entity::mob::breeding;
    use crate::loot::random::LegacyRandom;
    use crate::util::java_random::JavaRandom;

    for (seed, variant, collar, sound, tame, expected_lr) in WOLF_BREED {
        let mut world = MemoryWorld::new();
        let a = world.add_mob("minecraft:wolf", Vec3::new(72.5, 64.0, 72.5));
        let b = world.add_mob("minecraft:wolf", Vec3::new(74.5, 64.0, 72.5));
        for (id, first) in [(a, true), (b, false)] {
            let k = usize::try_from((seed + if first { 0 } else { 17 }).rem_euclid(64)).unwrap();
            let entity = world.context().entities.get_mut(id).unwrap();
            let EntityKind::Mob(mob) = &mut entity.kind else {
                unreachable!()
            };
            let Species::Wolf(data) = &mut mob.species else {
                unreachable!()
            };
            data.variant = WOLF_VARIANTS[k % WOLF_VARIANTS.len()];
            if tame {
                let owner = (0x51_504C_4B4Du128 + u128::try_from(seed).unwrap()) << 64
                    | if first { 0xA1 } else { 0xB2 };
                data.tame.owner = Some(owner);
                data.tame.tame = true;
                data.collar = u8::try_from(k % 16).unwrap();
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
        let Species::Wolf(data) = &child.species else {
            unreachable!()
        };
        assert_eq!(data.variant, WOLF_VARIANTS[variant], "seed {seed}");
        assert_eq!(data.collar, collar, "seed {seed}");
        assert_eq!(
            data.sound_variant, WOLF_SOUND_VARIANTS[sound],
            "seed {seed}"
        );
        if tame {
            let owner = (0x51_504C_4B4Du128 + u128::try_from(seed).unwrap()) << 64 | 0xA1;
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

/// Sets the tame and sitting fields of the stored wolf `id`.
fn set_wolf(world: &mut MemoryWorld, id: i32, tame: bool, sitting: bool) {
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    let Species::Wolf(data) = &mut mob.species else {
        panic!("not a wolf");
    };
    data.tame.tame = tame;
    data.tame.sitting = sitting;
    data.sitting_pose = sitting;
}

/// `Wolf.canMate`: a tamed wolf only, a tamed partner only, and never with a
/// sitting partner.
#[test]
fn m11d_wf_can_mate_needs_a_tamed_wolf_and_a_standing_partner() {
    let mut world = MemoryWorld::new();
    world.add_player(facts(ItemId::AIR));
    let me = world.add_mob("minecraft:wolf", AT);
    let partner = world.add_mob("minecraft:wolf", Vec3::new(AT.x + 1.0, AT.y, AT.z));
    let mut players = NoPlayers;
    set_wolf(&mut world, me, true, false);
    set_wolf(&mut world, partner, true, false);
    {
        let cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: me,
        };
        assert!(mate_allowed(&cx, partner), "two standing tamed wolves");
    }
    set_wolf(&mut world, partner, true, true);
    {
        let cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: me,
        };
        assert!(!mate_allowed(&cx, partner), "a sitting partner");
    }
    set_wolf(&mut world, me, false, false);
    set_wolf(&mut world, partner, true, false);
    {
        let cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: me,
        };
        assert!(!mate_allowed(&cx, partner), "an untamed wolf");
    }
    set_wolf(&mut world, me, true, false);
    set_wolf(&mut world, partner, false, false);
    {
        let cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: me,
        };
        assert!(!mate_allowed(&cx, partner), "a wild partner");
    }
}

/// Gates audit: a dye of the colour the collar already has does nothing in 26.3; in 26.4 the
/// click goes on to the sitting toggle (`Wolf.mobInteract`).
#[test]
fn gates_a_dye_of_the_collar_colour_toggles_sitting_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let sits = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
        game_data::with_version(version, || {
            let (mut world, id) = world_with(item("minecraft:blue_dye"));
            tame_wolf(&mut world, id);
            edit_wolf(&mut world, id, |wolf| wolf.collar = 11);
            interact(&mut world, id, Hand::Main);
            wolf_of(&world, id).tame.sitting
        })
    });
    assert_eq!(sits, [false, true], "sits after the click (26.3, 26.4)");
}

#[test]
fn sound_names_follow_both_version_data_sets() {
    use plank_data::{GameVersion, game_data};
    plank_mojang::testing::install_registries().expect("official server jar");

    let names = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
        game_data::with_version(version, || {
            plank_data::registry::registry_data("minecraft:wolf_sound_variant")
                .unwrap()
                .iter()
                .map(|(name, _)| {
                    (
                        (*name).to_owned(),
                        sound_names(name, false),
                        sound_names(name, true),
                    )
                })
                .collect::<Vec<_>>()
        })
    });
    assert_eq!(names[0], names[1]);
    assert!(!names[0].is_empty());
}

/// The tail angle's pinned order: angry outranks a tame wolf (it is decided before
/// the health ratio), and the tame value keeps its exact float arithmetic.
#[test]
fn tail_angry_wins_over_tame_and_the_ratio_bits() {
    let (mut world, id) = world_with(ItemId::AIR);
    edit_wolf(&mut world, id, |wolf| {
        wolf.tame.tame = true;
        wolf.anger.end_time = 1_000_000;
    });
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.living.health = mob.living.max_health() / 2.0;
    }
    {
        let mut players = NoPlayers;
        let cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert_eq!(
            tail_angle(&cx).to_bits(),
            1.539_380_4_f32.to_bits(),
            "angry first"
        );
    }
    // Not angry any more: (max − health) / max, then (0.55 − ratio × 0.4) × π, bit-exact.
    edit_wolf(&mut world, id, |wolf| wolf.anger.end_time = 0);
    let (max, health) = {
        let mob = mob_of(&world, id);
        (mob.living.max_health(), mob.living.health)
    };
    let damage_ratio = (max - health) / max;
    let expected = (0.55 - damage_ratio * 0.4) * std::f32::consts::PI;
    {
        let mut players = NoPlayers;
        let cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert_eq!(
            tail_angle(&cx).to_bits(),
            expected.to_bits(),
            "tame half health"
        );
    }
    // Wild: the resting fifth of π, bit-exact.
    edit_wolf(&mut world, id, |wolf| wolf.tame.tame = false);
    let mut players = NoPlayers;
    let cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert_eq!(
        tail_angle(&cx).to_bits(),
        (std::f32::consts::PI / 5.0).to_bits(),
        "wild rest"
    );
}

/// The ambient sound's draw discipline: angry never draws; otherwise exactly one
/// `nextInt(3)`, and zero splits into the whine (tame, health below 20) and the pant.
#[test]
fn ambient_sound_angry_never_draws_and_zero_splits() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let voices = sound_names("minecraft:classic", false);
    let hurt_tame = WolfAmbient {
        angry: false,
        tame: true,
        health: 19.0,
        baby: false,
        sound_variant: "minecraft:classic",
    };
    let zero_seed = (0..10_000)
        .find(|&seed| JavaRandom::new(seed).next_int(3) == 0)
        .unwrap();
    let nonzero_seed = (0..10_000)
        .find(|&seed| JavaRandom::new(seed).next_int(3) != 0)
        .unwrap();

    let mut angry_draw = JavaRandom::new(zero_seed);
    assert_eq!(
        ambient_sound(
            WolfAmbient {
                angry: true,
                ..hurt_tame
            },
            &mut angry_draw
        ),
        voices.growl
    );
    assert_eq!(angry_draw.next_int(3), 0, "the angry path drew nothing");

    let mut whine_draw = JavaRandom::new(zero_seed);
    assert_eq!(ambient_sound(hurt_tame, &mut whine_draw), voices.whine);

    let mut pant_draw = JavaRandom::new(zero_seed);
    assert_eq!(
        ambient_sound(
            WolfAmbient {
                tame: false,
                ..hurt_tame
            },
            &mut pant_draw
        ),
        voices.pant
    );

    let mut pant_at_full = JavaRandom::new(zero_seed);
    assert_eq!(
        ambient_sound(
            WolfAmbient {
                health: 20.0,
                ..hurt_tame
            },
            &mut pant_at_full
        ),
        voices.pant,
        "health 20 is not below the limit"
    );

    let mut ambient_draw = JavaRandom::new(nonzero_seed);
    assert_eq!(ambient_sound(hurt_tame, &mut ambient_draw), voices.ambient);
    let mut mirror = JavaRandom::new(nonzero_seed);
    mirror.next_int(3);
    assert_eq!(
        ambient_draw.next_long(),
        mirror.next_long(),
        "exactly one draw"
    );
}

/// The wet shake starts only wet, unshaken and on the ground: airborne or already
/// shaking wolves keep their counters and emit no event.
#[test]
fn wet_shake_needs_the_ground_and_an_unshaken_wolf() {
    let (mut world, id) = world_with(ItemId::AIR);
    edit_wolf(&mut world, id, |wolf| wolf.is_wet = true);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        crate::entity::mob::kinds::ai_step(&mut cx);
    }
    assert!(!wolf_of(&world, id).is_shaking, "airborne: no shake");
    assert!(entity_events_of(&world).is_empty(), "airborne: no event");

    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.on_ground = true;
    }
    edit_wolf(&mut world, id, |wolf| {
        wolf.is_shaking = true;
        wolf.shake_anim = 0.7;
        wolf.shake_anim_o = 0.6;
    });
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        crate::entity::mob::kinds::ai_step(&mut cx);
    }
    let wolf = wolf_of(&world, id);
    assert_eq!(wolf.shake_anim, 0.7, "already shaking: counter untouched");
    assert_eq!(
        wolf.shake_anim_o, 0.6,
        "already shaking: old counter untouched"
    );
    assert!(
        entity_events_of(&world).is_empty(),
        "already shaking: no event"
    );
}

/// Mating needs a wolf partner: a pig or a missing partner is refused outright.
#[test]
fn mate_rejected_for_a_non_wolf_or_missing_partner() {
    let mut world = MemoryWorld::new();
    world.add_player(facts(ItemId::AIR));
    let me = world.add_mob("minecraft:wolf", AT);
    let pig = world.add_mob("minecraft:pig", Vec3::new(AT.x + 1.0, AT.y, AT.z));
    set_wolf(&mut world, me, true, false);
    let mut players = NoPlayers;
    let cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: me,
    };
    assert!(!mate_allowed(&cx, pig), "a pig is not a wolf");
    assert!(!mate_allowed(&cx, 999_999), "no such partner");
}

/// The registered goals: a wild wolf drops its quarry and runs from a strong llama, a tamed
/// one stays on it.
#[test]
fn a_wild_wolf_flees_a_strong_llama() {
    for tame in [false, true] {
        let mut world = MemoryWorld::new();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for x in -32..24 {
            for z in -16..16 {
                world.put(plank_types::BlockPos::new(x, 63, z), stone);
            }
        }
        world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(0.5, 64.0, 12.5)));
        let wolf = world.add_mob("minecraft:wolf", Vec3::new(0.5, 64.0, 0.5));
        let llama = world.add_mob("minecraft:llama", Vec3::new(5.5, 64.0, 0.5));
        let cow = world.add_mob("minecraft:cow", Vec3::new(-6.5, 64.0, 0.5));
        for id in [llama, cow] {
            if let Some(EntityKind::Mob(mob)) = world
                .context()
                .entities
                .get_mut(id)
                .map(|entity| &mut entity.kind)
            {
                mob.mob.no_ai = true;
                if let Species::Llama(data) = &mut mob.species {
                    data.set_strength(5);
                }
            }
        }
        edit_wolf(&mut world, wolf, |data| data.tame.tame = tame);
        if let Some(EntityKind::Mob(mob)) = world
            .context()
            .entities
            .get_mut(wolf)
            .map(|entity| &mut entity.kind)
        {
            mob.mob.target = Some(crate::entity::EntityRef::Stored(cow));
        }
        let x = |world: &MemoryWorld| world.context_ref().entities.get(wolf).unwrap().base.pos.x;
        let mut players = world.memory_players().clone();
        for time in 1..=6 {
            world.set_game_time(time);
            crate::entity::tick_entities(&mut world, &mut players);
        }
        let target = mob_of(&world, wolf).mob.target;
        if tame {
            assert_eq!(target, Some(crate::entity::EntityRef::Stored(cow)));
            continue;
        }
        assert_eq!(target, None, "the flight forgets the quarry");
        for time in 7..=30 {
            world.set_game_time(time);
            crate::entity::tick_entities(&mut world, &mut players);
        }
        assert!(x(&world) < -1.0, "ran from the llama: {}", x(&world));
    }
}
