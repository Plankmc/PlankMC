//! The steering tests (`m11d_rd_steer_*`): the boost draw, its tick and curve, the item use
//! (boost, durability, conversion to a fishing rod) and the controlling gates.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_types::Vec3;

use super::{BoostState, boost_factor, player_controls, use_on_a_stick};
use crate::entity::mount::mount_player;
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 100;
const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

/// A world with `PLAYER` (holding `hand` in its main hand) riding a saddled `mob` of
/// `type_name`.
fn ridden_world(type_name: &str, hand: ItemId) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts {
        team: None,
        hands: [hand, ItemId::AIR],
        ..PlayerFacts::standing(PLAYER, AT)
    });
    let mob = world.add_mob(type_name, AT);
    mob_mut_of(&mut world, mob).mob.equipment.set(
        EquipmentSlot::Saddle,
        ItemStack::of(item("minecraft:saddle"), 1),
    );
    let mut players = world.memory_players().clone();
    assert!(mount_player(&mut world, &mut players, PLAYER, mob));
    *world.memory_players_mut() = players;
    (world, mob)
}

fn boost_of(world: &MemoryWorld, mob: i32) -> BoostState {
    *super::boost_state(mob_of(world, mob)).unwrap()
}

fn mob_of(world: &MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob,
        _ => panic!("a mob"),
    }
}

fn mob_mut_of(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob,
        _ => panic!("a mob"),
    }
}

#[test]
fn m11d_rd_steer_boost_draws_140_to_980_from_the_entity_random() {
    let mut random = JavaRandom::new(42);
    let mut state = BoostState::default();
    assert!(state.boost(&mut random));
    assert!(state.boosting);
    assert_eq!(state.boost_time, 0);
    let mut expected = JavaRandom::new(42);
    assert_eq!(state.boost_time_total, expected.next_int(841) + 140);
    assert!((140..=980).contains(&state.boost_time_total));
    // A running boost is not restarted.
    assert!(!state.boost(&mut random));
    // 26.4 draws `nextIntBetweenInclusive(140, 700)`: the range shrinks to 561 values.
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut random = JavaRandom::new(42);
        let mut state = BoostState::default();
        assert!(state.boost(&mut random));
        let mut expected = JavaRandom::new(42);
        assert_eq!(state.boost_time_total, expected.next_int(561) + 140);
        assert!((140..=700).contains(&state.boost_time_total));
    });
}

#[test]
fn m11d_rd_steer_tick_stops_after_the_total() {
    let mut state = BoostState {
        boosting: true,
        boost_time: 0,
        boost_time_total: 3,
    };
    for _ in 0..4 {
        state.tick();
        assert!(state.boosting);
    }
    assert_eq!(state.boost_time, 4);
    // The comparison is on the value before the increment: the fifth tick stops it.
    state.tick();
    assert!(!state.boosting);
    assert_eq!(state.boost_time, 5);
    assert_eq!(state.boost_time_total, 3, "26.3 keeps the total");
    // A stopped boost does not tick on.
    state.tick();
    assert_eq!(state.boost_time, 5);
    // 26.4 clears the synched total when the boost stops.
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut state = BoostState {
            boosting: true,
            boost_time: 4,
            boost_time_total: 3,
        };
        state.tick();
        assert!(!state.boosting);
        assert_eq!(state.boost_time_total, 0);
    });
}

/// The `item_based_steering` child is saved and loaded in 26.4 only; a non-boosting state
/// loads a zero total.
#[test]
fn mv_b2_steering_boost_state_saves_in_26_4_only() {
    use plank_data::{GameVersion, game_data};
    use plank_nbt::Compound;

    let state = BoostState {
        boosting: true,
        boost_time: 3,
        boost_time_total: 200,
    };
    let mut out = Compound::new();
    super::save(&state, &mut out);
    assert!(out.compound("item_based_steering").is_none(), "26.3");

    let mut out = Compound::new();
    game_data::with_version(GameVersion::V26_4, || super::save(&state, &mut out));
    let child = out.compound("item_based_steering").unwrap();
    assert_eq!(child.boolean("boosting"), Some(true));
    assert_eq!(child.int("boost_time"), Some(3));
    assert_eq!(child.int("boost_time_total"), Some(200));

    let mut loaded = BoostState::default();
    game_data::with_version(GameVersion::V26_4, || super::load(&mut loaded, &out));
    assert_eq!(loaded, state);

    // A saved non-boosting state loads with its total cleared.
    let stopped = BoostState {
        boosting: false,
        boost_time: 5,
        boost_time_total: 200,
    };
    let mut out = Compound::new();
    game_data::with_version(GameVersion::V26_4, || super::save(&stopped, &mut out));
    let mut loaded = BoostState::default();
    game_data::with_version(GameVersion::V26_4, || super::load(&mut loaded, &out));
    assert_eq!(
        loaded,
        BoostState {
            boosting: false,
            boost_time: 5,
            boost_time_total: 0,
        }
    );

    // 26.3 leaves the state alone.
    let mut loaded = BoostState::default();
    super::load(&mut loaded, &out);
    assert_eq!(loaded, BoostState::default());
}

#[test]
fn m11d_rd_steer_boost_factor_is_the_vanilla_curve() {
    let mut state = BoostState::default();
    assert_eq!(state.factor(), 1.0);
    state = BoostState {
        boosting: true,
        boost_time: 0,
        boost_time_total: 4,
    };
    assert_eq!(state.factor(), 1.0);
    // Halfway: sin(pi / 2) = 1.
    state.boost_time = 2;
    assert!((state.factor() - 2.15).abs() < 1.0e-6);
}

#[test]
fn m11d_rd_steer_boost_state_is_per_species() {
    for type_name in ["minecraft:pig", "minecraft:strider"] {
        let (world, mob) = ridden_world(type_name, item("minecraft:carrot_on_a_stick"));
        assert_eq!(boost_of(&world, mob), BoostState::default(), "{type_name}");
    }
    let (world, mob) = ridden_world("minecraft:pig", item("minecraft:carrot_on_a_stick"));
    assert_eq!(boost_factor(mob_of(&world, mob)), 1.0);
}

#[test]
fn m11d_rd_steer_use_on_a_stick_boosts_and_wears_the_pig() {
    let stick = item("minecraft:carrot_on_a_stick");
    let (mut world, mob) = ridden_world("minecraft:pig", stick);
    world.context().entity_random = JavaRandom::new(7);
    let mut stack = ItemStack::of(stick, 1);
    let mut players = world.memory_players().clone();
    assert!(use_on_a_stick(
        &mut world,
        &mut players,
        PLAYER,
        &mut stack,
        false
    ));
    let boost = boost_of(&world, mob);
    assert!(boost.boosting);
    let mut expected = JavaRandom::new(7);
    assert_eq!(boost.boost_time_total, expected.next_int(841) + 140);
    assert_eq!(stack.damage(), 7);
    // A running boost is not restarted and the item is not worn again.
    assert!(!use_on_a_stick(
        &mut world,
        &mut players,
        PLAYER,
        &mut stack,
        false
    ));
    assert_eq!(stack.damage(), 7);
    // A creative player's stick is spared.
    let mut creative = ItemStack::of(stick, 1);
    // Finish the running boost first.
    let total = boost.boost_time_total;
    for _ in 0..=total + 2 {
        super::boost_state_mut(mob_mut_of(&mut world, mob))
            .unwrap()
            .tick();
    }
    assert!(use_on_a_stick(
        &mut world,
        &mut players,
        PLAYER,
        &mut creative,
        true
    ));
    assert_eq!(creative.damage(), 0);
}

#[test]
fn m11d_rd_steer_use_on_a_stick_converts_a_broken_stick_to_a_fishing_rod() {
    let stick = item("minecraft:carrot_on_a_stick");
    let (mut world, _mob) = ridden_world("minecraft:pig", stick);
    let mut stack = ItemStack::of(stick, 1);
    let max = stack.max_damage().unwrap();
    stack.set(
        plank_items::ComponentType::DAMAGE,
        plank_items::ComponentValue::Int(max - 1),
    );
    let mut players = world.memory_players().clone();
    assert!(use_on_a_stick(
        &mut world,
        &mut players,
        PLAYER,
        &mut stack,
        false
    ));
    assert_eq!(stack.item().name(), "minecraft:fishing_rod");
    assert_eq!(stack.count(), 1);
    assert_eq!(stack.damage(), 0);
}

#[test]
fn m11d_rd_steer_use_on_a_stick_needs_the_matching_item() {
    let (mut world, _mob) =
        ridden_world("minecraft:pig", item("minecraft:warped_fungus_on_a_stick"));
    let mut stack = ItemStack::of(item("minecraft:warped_fungus_on_a_stick"), 1);
    let mut players = world.memory_players().clone();
    assert!(!use_on_a_stick(
        &mut world,
        &mut players,
        PLAYER,
        &mut stack,
        false
    ));
    assert_eq!(stack.damage(), 0);
}

#[test]
fn m11d_rd_steer_strider_cold_speed_and_gate() {
    let fungus = item("minecraft:warped_fungus_on_a_stick");
    let (mut world, strider) = ridden_world("minecraft:strider", fungus);
    let speed = mob_of(&world, strider)
        .living
        .attributes
        .value("minecraft:movement_speed");
    #[allow(clippy::cast_possible_truncation, reason = "the hook returns f32")]
    {
        assert!(
            (crate::entity::mob::kinds::ridden_speed(mob_of(&world, strider), false)
                - (speed * 0.55) as f32)
                .abs()
                < 1.0e-6
        );
    }
    if let crate::entity::mob::species::Species::Strider(data) =
        &mut mob_mut_of(&mut world, strider).species
    {
        data.suffocating = true;
    }
    #[allow(clippy::cast_possible_truncation, reason = "the hook returns f32")]
    {
        assert!(
            (crate::entity::mob::kinds::ridden_speed(mob_of(&world, strider), false)
                - (speed * 0.35) as f32)
                .abs()
                < 1.0e-6
        );
    }
    // The gate needs the saddle and the warped fungus on a stick.
    assert!(player_controls(
        mob_of(&world, strider),
        &[fungus, ItemId::AIR]
    ));
    assert!(!player_controls(
        mob_of(&world, strider),
        &[item("minecraft:carrot_on_a_stick"), ItemId::AIR]
    ));
}

#[test]
fn m11d_rd_steer_player_controls_needs_the_saddle_and_the_item() {
    let (mut world, pig) = ridden_world("minecraft:pig", item("minecraft:carrot_on_a_stick"));
    let hands = [item("minecraft:carrot_on_a_stick"), ItemId::AIR];
    assert!(player_controls(mob_of(&world, pig), &hands));
    assert!(!player_controls(
        mob_of(&world, pig),
        &[ItemId::AIR, ItemId::AIR]
    ));
    // Without a saddle, even the item does not help.
    mob_mut_of(&mut world, pig)
        .mob
        .equipment
        .set(EquipmentSlot::Saddle, ItemStack::EMPTY);
    assert!(!player_controls(mob_of(&world, pig), &hands));
}
