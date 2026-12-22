//! `/tick freeze` and entities that carry a player (`TickRateManager.isEntityFrozen`): while
//! the game does not run normally, an entity is frozen unless it is a player or carries one,
//! however deep. The vehicle tree of such an entity ticks as usual; everything else stays.

use std::time::Instant;

use plank_game::entity::mount;
use plank_game::world::BlockWorld as _;
use plank_game::world::flags::UpdateFlags;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::super::ServerState;
use super::tests::ready;

/// The `tickCount` of the stored entity `id`: it counts the entity's own ticks.
fn ticks(state: &ServerState, id: i32) -> i32 {
    state
        .block_changes
        .context
        .entities
        .get(id)
        .unwrap()
        .base
        .tick_count
}

fn pos(state: &ServerState, id: i32) -> Vec3 {
    state
        .block_changes
        .context
        .entities
        .get(id)
        .unwrap()
        .base
        .pos
}

/// Summons `type_name` `dx` blocks east of player 1.
fn summon(state: &mut ServerState, type_name: &str, dx: f64) -> i32 {
    let at = state.players[&1].pos();
    state
        .summon_entity(type_name, Vec3::new(at.x + dx, at.y, at.z), None)
        .unwrap()
}

/// Mounts player 1 on `vehicle` through the port, without a tick.
fn board(state: &mut ServerState, vehicle: i32) {
    let player = state.players[&1].entity_id();
    let (mut world, mut players) = state.entity_phase_parts();
    assert!(mount::mount_player(
        &mut world,
        &mut players,
        player,
        vehicle
    ));
}

fn run(state: &mut ServerState, n: i32) {
    for _ in 0..n {
        state.tick(Instant::now());
    }
}

/// Freezes the game, runs `n` game ticks and returns how often each of `ids` ticked.
fn frozen_ticks(state: &mut ServerState, ids: &[i32], n: i32) -> Vec<i32> {
    state.tick_rate.freeze_command(true);
    let before: Vec<i32> = ids.iter().map(|&id| ticks(state, id)).collect();
    run(state, n);
    ids.iter()
        .zip(before)
        .map(|(&id, before)| ticks(state, id) - before)
        .collect()
}

/// Ridden mobs, carts and boats go on; the same kinds without a rider stay frozen.
fn assert_only_the_ridden_ticks(kind: &str) {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let ridden = summon(&mut state, kind, 0.0);
    let free = summon(&mut state, kind, 8.0);
    let item = summon(&mut state, "minecraft:experience_orb", -8.0);
    board(&mut state, ridden);
    run(&mut state, 2);
    assert_eq!(
        frozen_ticks(&mut state, &[ridden, free, item], 5),
        [5, 0, 0]
    );
}

#[test]
fn a_ridden_minecart_is_not_frozen() {
    assert_only_the_ridden_ticks("minecraft:minecart");
}

#[test]
fn a_ridden_boat_is_not_frozen() {
    assert_only_the_ridden_ticks("minecraft:oak_boat");
}

#[test]
fn a_ridden_horse_is_not_frozen() {
    assert_only_the_ridden_ticks("minecraft:horse");
}

#[test]
fn a_ridden_pig_is_not_frozen() {
    assert_only_the_ridden_ticks("minecraft:pig");
}

/// A mob the player steers is moved by the player's client alone: the frozen game neither
/// drops it nor runs its travel. A mob the player only sits on goes on.
#[test]
fn a_steered_mob_stays_where_the_client_left_it() {
    let saddle = Compound::new()
        .with("id", "minecraft:saddle")
        .with("count", 1);
    let saddled = Compound::new().with("equipment", Compound::new().with("saddle", saddle));
    for (nbt, falls) in [(Some(&saddled), false), (None, true)] {
        let (mut state, _storage, _channel, _recorder) = ready(|_| {});
        let at = state.players[&1].pos();
        state.tick_rate.freeze_command(true);
        run(&mut state, 1);
        let horse = state
            .summon_entity("minecraft:horse", Vec3::new(at.x, at.y + 4.0, at.z), nbt)
            .unwrap();
        board(&mut state, horse);
        let before = pos(&state, horse);
        run(&mut state, 5);
        assert_eq!(
            pos(&state, horse).y < before.y,
            falls,
            "saddled: {}",
            !falls
        );
    }
}

/// A mob beside the player carries no player itself, yet `tickPassenger` ticks every
/// passenger of a ticking vehicle. A mob on a vehicle without a player stays frozen.
#[test]
fn a_mob_beside_the_player_rides_on_and_a_jockey_without_a_player_stays() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let boat = summon(&mut state, "minecraft:oak_boat", 0.0);
    board(&mut state, boat);
    let cow = summon(&mut state, "minecraft:cow", 0.0);
    assert!(mount::mount(&mut state.level_blocks(), cow, boat));
    let chicken = summon(&mut state, "minecraft:chicken", 8.0);
    let zombie = summon(&mut state, "minecraft:zombie", 8.0);
    assert!(mount::mount(&mut state.level_blocks(), zombie, chicken));
    run(&mut state, 2);
    assert_eq!(
        frozen_ticks(&mut state, &[boat, cow, chicken, zombie], 5),
        [5, 5, 0, 0]
    );
}

/// The passengers count indirectly (`countPlayerPassengers`): a player on a cow in a cart
/// keeps the cart going, and the cow with it.
#[test]
fn a_player_two_seats_up_keeps_the_whole_stack_going() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let cart = summon(&mut state, "minecraft:minecart", 0.0);
    let cow = summon(&mut state, "minecraft:cow", 0.0);
    assert!(mount::mount(&mut state.level_blocks(), cow, cart));
    board(&mut state, cow);
    run(&mut state, 2);
    assert_eq!(frozen_ticks(&mut state, &[cart, cow], 5), [5, 5]);
}

/// Once the rider is off, the vehicle is frozen like any other entity.
#[test]
fn a_vehicle_the_player_left_is_frozen_again() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let cart = summon(&mut state, "minecraft:minecart", 0.0);
    board(&mut state, cart);
    run(&mut state, 2);
    assert_eq!(frozen_ticks(&mut state, &[cart], 3), [3]);
    let player = state.players[&1].entity_id();
    let (mut world, mut players) = state.entity_phase_parts();
    mount::dismount_player(&mut world, &mut players, player);
    assert_eq!(frozen_ticks(&mut state, &[cart], 3), [0]);
}

/// A cart with motion on a rail really moves while the game is frozen, and its rider with
/// it.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "fixture coordinates near spawn"
)]
fn a_ridden_cart_rolls_along_its_rail_while_frozen() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let start = BlockPos::new(
        at.x.floor() as i32 + 2,
        at.y.floor() as i32,
        at.z.floor() as i32,
    );
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let rail = plank_data::blocks::block("minecraft:rail")
        .unwrap()
        .state_with(&[("shape", "east_west")])
        .unwrap();
    for dx in 0..10 {
        let below = BlockPos::new(start.x + dx, start.y - 1, start.z);
        assert!(
            state
                .level_blocks()
                .set_block_default(below, stone, UpdateFlags::CLIENTS)
        );
        let on = BlockPos::new(start.x + dx, start.y, start.z);
        assert!(
            state
                .level_blocks()
                .set_block_default(on, rail, UpdateFlags::CLIENTS)
        );
    }
    let motion = Compound::new().with(
        "Motion",
        Tag::List(vec![Tag::Double(0.3), Tag::Double(0.0), Tag::Double(0.0)]),
    );
    let spot = Vec3::new(
        f64::from(start.x) + 0.5,
        f64::from(start.y) + 0.0625,
        f64::from(start.z) + 0.5,
    );
    state.tick_rate.freeze_command(true);
    run(&mut state, 1);
    let cart = state
        .summon_entity("minecraft:minecart", spot, Some(&motion))
        .unwrap();
    run(&mut state, 3);
    assert_eq!(pos(&state, cart), spot, "nobody aboard");
    board(&mut state, cart);
    run(&mut state, 5);
    let rolled = pos(&state, cart);
    assert!(rolled.x > spot.x + 0.5, "{rolled:?}");
    let rider = state.players[&1].pos();
    assert!((rider.x - rolled.x).abs() < 1e-9, "{rider:?} {rolled:?}");
}
