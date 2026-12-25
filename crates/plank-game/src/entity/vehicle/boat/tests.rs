//! The BT boat tests (`m11d_bt_boat_*`): the status machine, buoyancy, steering, the two
//! seats, the chest boat's single seat, the eye-in-water rule and the tick.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_data::shapes::Aabb;
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::{
    BoatData, BoatStatus, CHEST_MAX_PASSENGERS, MAX_PASSENGERS, PADDLE_SPEED, VehicleCtx,
    can_add_passenger, control_boat, float_boat, get_status, paddle_step, passenger_attachment,
    push_and_board,
};
use crate::entity::mount::{mount, mount_player};
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, mount, vehicle};
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

/// The boat box at `pos` (1.375 by 0.5625).
fn box_at(pos: Vec3) -> Aabb {
    let half = 1.375_f64 / 2.0;
    [
        pos.x - half,
        pos.y,
        pos.z - half,
        pos.x + half,
        pos.y + 0.5625,
        pos.z + half,
    ]
}

/// Adds a stored boat of `name` at `pos` through the live disk dispatch, returning its id.
fn spawn(world: &mut MemoryWorld, name: &str, pos: Vec3) -> i32 {
    let stored = Compound::new()
        .with("id", name)
        .with(
            "Pos",
            plank_nbt::Tag::List(vec![
                plank_nbt::Tag::Double(pos.x),
                plank_nbt::Tag::Double(pos.y),
                plank_nbt::Tag::Double(pos.z),
            ]),
        )
        .with("UUID", plank_nbt::Tag::IntArray(vec![1, 2, 3, 4]));
    let crate::entity::nbt::Decoded::Record(record) = crate::entity::nbt::decode(&stored) else {
        panic!("a record: {stored:?}");
    };
    let mut entity = *record;
    entity.base.id = world.context().entity_ids.next();
    world.context().entities.add(entity)
}

/// Fills the column under the boat with `state` at `y`.
fn fill(world: &mut MemoryWorld, y: i32, state: u16) {
    for x in 6..12 {
        for z in 6..12 {
            world.put(BlockPos::new(x, y, z), state);
        }
    }
}

fn stone() -> u16 {
    plank_data::blocks::default_state("minecraft:stone").unwrap()
}

fn water() -> u16 {
    plank_data::blocks::default_state("minecraft:water").unwrap()
}

fn boat_data(world: &MemoryWorld, id: i32) -> BoatData {
    super::boat(world, id).unwrap().clone()
}

fn set_boat_data(world: &mut MemoryWorld, id: i32, data: BoatData) {
    *super::boat_mut(world, id).unwrap() = data;
}

fn base(world: &MemoryWorld, id: i32) -> crate::entity::EntityBase {
    world.context_ref().entities.get(id).unwrap().base.clone()
}

// =============================================================================================
// The status machine
// =============================================================================================

/// In the air nothing is below; on stone the ground friction is the mean block friction; in
/// water the water level decides `IN_WATER`, and a box top under the water top is `UNDER_WATER`
/// (a flowing block `UNDER_FLOWING_WATER`).
#[test]
fn m11d_bt_boat_status_water_land_and_air() {
    let mut world = MemoryWorld::new();
    let mut data = BoatData::default();
    let high = box_at(Vec3::new(8.5, 64.0, 8.5));
    assert_eq!(get_status(&world, &mut data, &high), BoatStatus::InAir);

    fill(&mut world, 63, stone());
    let under = BlockPos::new(7, 63, 7);
    let state = world.state(under);
    let friction = super::ground_friction(&world, &high);
    assert!(
        friction > 0.0,
        "friction={friction} state={state} block={:?} meets={}",
        plank_data::blocks::block_of_state(state).map(|b| b.name),
        super::shape_meets(
            &world,
            state,
            under,
            &[high[0], high[1] - 0.001, high[2], high[3], high[1], high[5]]
        )
    );
    assert_eq!(get_status(&world, &mut data, &high), BoatStatus::OnLand);
    assert!((data.land_friction - 0.6).abs() < 1.0e-6);

    let mut wet = MemoryWorld::new();
    fill(&mut wet, 63, water());
    let floating = box_at(Vec3::new(8.5, 63.5, 8.5));
    assert_eq!(get_status(&wet, &mut data, &floating), BoatStatus::InWater);
    // A lone water source is 8/9 high; Java sums the block Y and it as floats.
    assert_eq!(data.water_level, f64::from(63.0_f32 + 8.0_f32 / 9.0));

    let submerged = box_at(Vec3::new(8.5, 63.0, 8.5));
    assert_eq!(
        get_status(&wet, &mut data, &submerged),
        BoatStatus::UnderWater
    );

    let mut flowing = MemoryWorld::new();
    let flowing_state = crate::blocks::families::state::with_int(water(), "level", 1);
    fill(&mut flowing, 63, flowing_state);
    assert_eq!(
        get_status(&flowing, &mut data, &submerged),
        BoatStatus::UnderFlowingWater
    );

    // An ice floor is ON_LAND with the ice friction.
    let mut icy = MemoryWorld::new();
    fill(
        &mut icy,
        63,
        plank_data::blocks::default_state("minecraft:ice").unwrap(),
    );
    assert_eq!(get_status(&icy, &mut data, &high), BoatStatus::OnLand);
    assert!((data.land_friction - 0.98).abs() < 1.0e-6);
}

// =============================================================================================
// Float
// =============================================================================================

/// In the air the boat keeps 0.9 of its lateral motion and gravity pulls it down; on water the
/// buoyancy lift is `(waterLevel − y) / height` and the motion is 0.9 damped.
#[test]
fn m11d_bt_boat_float_gravity_and_buoyancy() {
    let mut world = MemoryWorld::new();
    let id = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 64.0, 8.5));
    {
        let base = world.context().entities.get_mut(id).unwrap();
        base.base.motion = Vec3::new(0.2, 0.0, 0.1);
    }
    let mut data = boat_data(&world, id);
    data.status = Some(BoatStatus::InAir);
    set_boat_data(&mut world, id, data);
    float_boat(&mut world, id, false);
    let motion = base(&world, id).motion;
    let friction = f64::from(0.9_f32);
    assert_eq!(motion.x, 0.2 * friction);
    assert_eq!(motion.z, 0.1 * friction);
    assert_eq!(motion.y, -0.04);

    let mut wet = MemoryWorld::new();
    fill(&mut wet, 63, water());
    let id = spawn(&mut wet, "minecraft:oak_boat", Vec3::new(8.5, 63.5, 8.5));
    let aabb = box_at(Vec3::new(8.5, 63.5, 8.5));
    let mut data = boat_data(&wet, id);
    data.status = Some(get_status(&wet, &mut data, &aabb));
    assert_eq!(
        data.status,
        Some(BoatStatus::InWater),
        "water_level={}",
        data.water_level
    );
    // Already floating: the buoyancy branch, not the AIR -> water snap.
    data.old_status = Some(BoatStatus::InWater);
    set_boat_data(&mut wet, id, data.clone());
    float_boat(&mut wet, id, false);
    let motion = base(&wet, id).motion;
    let height = base(&wet, id).height;
    assert_eq!(height, 0.5625, "the boat's height");
    let buoyancy = (data.water_level - 63.5) / f64::from(height);
    // The gravity term stays: buoyancy is added on top of `motion.y + vspeed`.
    let expected = (-0.04 + buoyancy * (0.04 / 0.65)) * 0.75;
    assert_eq!(
        motion.y, expected,
        "height={height} water_level={} buoyancy={buoyancy}",
        data.water_level
    );
}

/// A player-controlled boat on land halves its stored land friction for the next tick but
/// uses the whole value this tick.
#[test]
fn m11d_bt_boat_land_friction_halves_under_a_player() {
    let mut world = MemoryWorld::new();
    fill(&mut world, 63, stone());
    let id = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 64.0, 8.5));
    let aabb = box_at(Vec3::new(8.5, 64.0, 8.5));
    let mut data = boat_data(&world, id);
    data.status = Some(get_status(&world, &mut data, &aabb));
    assert_eq!(data.status, Some(BoatStatus::OnLand));
    let friction = data.land_friction;
    set_boat_data(&mut world, id, data);
    float_boat(&mut world, id, true);
    assert!((boat_data(&world, id).land_friction - friction / 2.0).abs() < 1.0e-7);
}

// =============================================================================================
// Steering
// =============================================================================================

/// Forward accelerates 0.04 along the facing; a lone left key turns −1 degree and accelerates
/// 0.005 sideways; the paddles follow the input.
#[test]
fn m11d_bt_boat_steering_constants() {
    let mut world = MemoryWorld::new();
    fill(&mut world, 63, stone());
    let id = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 64.0, 8.5));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 8.5));
    assert!(mount(&mut world, zombie, id));

    let mut data = boat_data(&world, id);
    data.input_up = true;
    set_boat_data(&mut world, id, data);
    control_boat(&mut world, id);
    let after = base(&world, id);
    let radians = 0.0_f32;
    assert_eq!(
        after.motion.z,
        f64::from(0.04_f32 * crate::util::mth::cos(radians))
    );
    assert_eq!(
        after.motion.x,
        f64::from(0.04_f32 * crate::util::mth::sin(-radians))
    );
    let data = boat_data(&world, id);
    assert!(data.paddle_left && data.paddle_right);
    assert!(after.needs_sync);

    let mut data = boat_data(&world, id);
    data.input_up = false;
    data.input_left = true;
    data.delta_rotation = 0.0;
    set_boat_data(&mut world, id, data);
    control_boat(&mut world, id);
    let after = base(&world, id);
    let yaw = -1.0_f32;
    let radians = yaw * (std::f32::consts::PI / 180.0);
    assert_eq!(after.yaw, yaw);
    assert_eq!(
        after.motion.x,
        f64::from(0.04_f32 * crate::util::mth::sin(0.0))
            + f64::from(0.005_f32 * crate::util::mth::sin(-radians))
    );
    assert_eq!(
        after.motion.z,
        f64::from(0.04_f32 * crate::util::mth::cos(0.0))
            + f64::from(0.005_f32 * crate::util::mth::cos(radians))
    );
    let data = boat_data(&world, id);
    assert!(!data.paddle_left && data.paddle_right);
}

// =============================================================================================
// Seats
// =============================================================================================

/// A boat takes two passengers, a chest boat one; the seats sit at 0.2 and −0.6 (the chest
/// boat's at 0.15) and `rideHeight` is a third of the boat's height, rotated by its yaw.
#[test]
fn m11d_bt_boat_two_seats_and_chest_capacity() {
    let mut world = MemoryWorld::new();
    fill(&mut world, 63, stone());
    assert_eq!(MAX_PASSENGERS, 2);
    assert_eq!(CHEST_MAX_PASSENGERS, 1);
    let boat = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 64.0, 8.5));
    let one = world.add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 8.5));
    let two = world.add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 8.5));
    let three = world.add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 8.5));
    assert!(mount(&mut world, one, boat));
    assert!(mount(&mut world, two, boat));
    assert!(!mount(&mut world, three, boat), "a third rider is refused");
    mount::position_rider(&mut world, boat, one);
    mount::position_rider(&mut world, boat, two);
    let zombie_offset = f64::from(0.7_f32);
    let ride_height = f64::from(0.5625_f32 / 3.0);
    let front = base(&world, one);
    assert_eq!(front.pos.y, 64.0 + ride_height - zombie_offset);
    assert_eq!(front.pos.z, 8.5 + f64::from(0.2_f32));
    let back = base(&world, two);
    assert_eq!(back.pos.z, 8.5 + f64::from(-0.6_f32));

    let chest = spawn(
        &mut world,
        "minecraft:oak_chest_boat",
        Vec3::new(8.5, 64.0, 8.5),
    );
    let four = world.add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 8.5));
    let five = world.add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 8.5));
    assert!(mount(&mut world, four, chest));
    assert!(!mount(&mut world, five, chest), "a chest boat takes one");
    mount::position_rider(&mut world, chest, four);
    assert_eq!(base(&world, four).pos.z, 8.5 + f64::from(0.15_f32));

    // The attachment helper itself: a two-rider boat, an animal 0.2 further forward.
    let entity = world.context_ref().entities.get(boat).unwrap();
    let seat = passenger_attachment(entity, 0, 2, false).unwrap();
    assert_eq!(seat, Vec3::new(0.0, ride_height, f64::from(0.2_f32)));
    let animal = passenger_attachment(entity, 1, 2, true).unwrap();
    assert_eq!(animal.z, f64::from(-0.6_f32 + 0.2_f32));
}

/// A boat whose eye is inside water refuses passengers; a dry one accepts them.
#[test]
fn m11d_bt_boat_eye_in_water_refuses_a_passenger() {
    let mut world = MemoryWorld::new();
    fill(&mut world, 63, water());
    fill(&mut world, 64, water());
    let wet = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 63.5, 8.5));
    let rider = world.add_mob("minecraft:zombie", Vec3::new(8.5, 63.5, 8.5));
    let entity = world.context_ref().entities.get(wet).unwrap();
    assert_eq!(can_add_passenger(&world, entity), Some(false));
    assert!(!mount(&mut world, rider, wet));

    let dry = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 70.0, 8.5));
    let entity = world.context_ref().entities.get(dry).unwrap();
    assert_eq!(can_add_passenger(&world, entity), Some(true));
}

/// A boat over a bubble column counts its bubble time down; at the end the up column boosts
/// it (event 72) and the down column pulls it down (event 71).
#[test]
fn m11d_bt_boat_bubble_column_boosts_and_pulls() {
    let mut world = MemoryWorld::new();
    let column = plank_data::blocks::default_state("minecraft:bubble_column").unwrap();
    world.put(
        BlockPos::new(8, 64, 8),
        crate::blocks::families::state::with_bool(column, "drag", false),
    );
    let id = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 64.0, 8.5));
    let mut players = NoPlayers;
    for tick in 1..=60 {
        let mut cx = VehicleCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        super::bubble_step(&mut cx);
        if tick < 60 {
            assert_eq!(boat_data(&world, id).bubble_time, 60 - tick);
        }
    }
    assert_eq!(boat_data(&world, id).bubble_time, 0);
    assert_eq!(base(&world, id).motion.y, 0.6);
    let events = world.context_ref().events.entities.events().to_vec();
    assert!(events.iter().any(|e| matches!(
        e,
        crate::entity::events::EntityEvent::EntityEvent { event: 72, .. }
    )));

    let mut world = MemoryWorld::new();
    let drag = crate::blocks::families::state::with_bool(column, "drag", true);
    world.put(BlockPos::new(8, 64, 8), drag);
    let id = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 64.0, 8.5));
    for _ in 0..60 {
        let mut cx = VehicleCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        super::bubble_step(&mut cx);
    }
    assert_eq!(base(&world, id).motion.y, -0.7);
    let events = world.context_ref().events.entities.events().to_vec();
    assert!(events.iter().any(|e| matches!(
        e,
        crate::entity::events::EntityEvent::EntityEvent { event: 71, .. }
    )));
}

// =============================================================================================
// The tick
// =============================================================================================

/// The vehicle tick of a boat: in the air it falls; on water it floats up; a long fall
/// accumulates the fall distance but never hurts the boat.
#[test]
fn m11d_bt_boat_tick_floats_and_falls() {
    let mut world = MemoryWorld::new();
    let falling = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 70.0, 8.5));
    let mut players = NoPlayers;
    for _ in 0..5 {
        vehicle::tick::tick(&mut world, &mut players, falling);
    }
    let after = base(&world, falling);
    assert!(after.pos.y < 70.0);
    assert!(after.fall_distance > 0.0);
    let entity = world.context_ref().entities.get(falling).unwrap();
    let EntityKind::Vehicle(v) = &entity.kind else {
        panic!("a vehicle")
    };
    assert_eq!(v.damage, 0.0, "boats take no fall damage");
    assert!(entity.base.is_alive());

    let mut wet = MemoryWorld::new();
    fill(&mut wet, 63, water());
    let floating = spawn(&mut wet, "minecraft:oak_boat", Vec3::new(8.5, 63.5, 8.5));
    // The first tick: no old status, so the buoyancy applies (no AIR -> water snap).
    vehicle::tick::tick(&mut wet, &mut players, floating);
    let data = boat_data(&wet, floating);
    assert_eq!(data.status, Some(BoatStatus::InWater));
    assert!(base(&wet, floating).motion.y > 0.0);
    assert!(base(&wet, floating).pos.y > 63.5);
    // The next tick: same medium, buoyancy again over the (8/9) water surface.
    let before = base(&wet, floating).pos.y;
    let motion_before = base(&wet, floating).motion.y;
    vehicle::tick::tick(&mut wet, &mut players, floating);
    let surface = f64::from(63.0_f32 + 8.0_f32 / 9.0);
    let buoyancy = (surface - before) / 0.5625;
    let expected = (motion_before - 0.04 + buoyancy * (0.04 / 0.65)) * 0.75;
    assert_eq!(base(&wet, floating).motion.y, expected);
}

/// A boat a player steers is client-authoritative: the server tick neither floats,
/// steers nor moves it (its motion and turn are zeroed; the client moves it and reports
/// the position with `move_vehicle`). A mob-ridden boat stays server-authoritative:
/// its paddles clear and it floats.
#[test]
fn play_gaps_player_driven_boat_stays_put_in_the_server_tick() {
    use crate::entity::players::PlayerPort as _;
    use crate::entity::riding::RideInput;

    let mut world = MemoryWorld::new();
    fill(&mut world, 63, water());
    let start = Vec3::new(8.5, 63.5, 8.5);
    let id = spawn(&mut world, "minecraft:oak_boat", start);
    world.add_player(crate::world::PlayerFacts::standing(5, start));
    let mut players = world.memory_players().clone();
    assert!(mount_player(&mut world, &mut players, 5, id));
    players.set_ride_input(
        5,
        RideInput {
            forward: true,
            left: true,
            ..RideInput::default()
        },
    );
    {
        let base = world.context().entities.get_mut(id).unwrap();
        base.base.motion = Vec3::new(0.1, 0.05, 0.2);
        base.base.yaw = 30.0;
    }
    let mut data = boat_data(&world, id);
    data.paddle_left = true;
    data.delta_rotation = 2.0;
    set_boat_data(&mut world, id, data);
    for _ in 0..3 {
        vehicle::tick::tick(&mut world, &mut players, id);
    }
    let after = base(&world, id);
    assert_eq!(after.pos, start, "the server moved a player-driven boat");
    assert_eq!(after.yaw, 30.0, "the server turned a player-driven boat");
    assert_eq!(after.motion, Vec3::ZERO, "the motion is not zeroed");
    let data = boat_data(&world, id);
    assert_eq!(data.delta_rotation, 0.0);
    assert!(data.paddle_left, "the packet-set paddle was cleared");

    // The mob-ridden boat is the server's to move.
    let mut wet = MemoryWorld::new();
    fill(&mut wet, 63, water());
    let mob_boat = spawn(&mut wet, "minecraft:oak_boat", start);
    let zombie = wet.add_mob("minecraft:zombie", start);
    assert!(mount(&mut wet, zombie, mob_boat));
    let mut data = boat_data(&wet, mob_boat);
    data.paddle_left = true;
    set_boat_data(&mut wet, mob_boat, data);
    let mut nobody = NoPlayers;
    vehicle::tick::tick(&mut wet, &mut nobody, mob_boat);
    assert!(
        base(&wet, mob_boat).pos.y > start.y,
        "a mob-ridden boat no longer floats"
    );
    let data = boat_data(&wet, mob_boat);
    assert!(
        !data.paddle_left && !data.paddle_right,
        "the paddles were not cleared"
    );
}

// =============================================================================================
// Passenger rotation, paddles, push and boarding
// =============================================================================================

/// The passenger rotation clamp: the boat's delta rotation turns the rider, its body yaw
/// becomes the boat's, and the head stays within the mob's limit; an animal in a full boat
/// is seated sideways by its id parity.
#[test]
fn m11d_bt_boat_passenger_rotation_clamp() {
    let mut world = MemoryWorld::new();
    fill(&mut world, 63, stone());
    let id = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 64.0, 8.5));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 8.5));
    assert!(mount(&mut world, zombie, id));
    world.context().entities.get_mut(id).unwrap().base.yaw = 90.0;
    let mut data = boat_data(&world, id);
    data.delta_rotation = 4.0;
    set_boat_data(&mut world, id, data);
    mount::position_rider(&mut world, id, zombie);
    assert_eq!(base(&world, zombie).yaw, 90.0, "the body yaw is the boat's");
    let entity = world.context_ref().entities.get(zombie).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("a mob")
    };
    assert_eq!(mob.mob.body.body_yaw, 90.0);
    let limit = crate::entity::mob::kinds::max_head_yaw(mob);
    assert!(
        (mob.mob.body.head_yaw - (90.0 - limit)).abs() < 1.0e-4,
        "turned 4 then clamped to {limit}: {}",
        mob.mob.body.head_yaw
    );

    // A full boat of animals: the sideways seat by the passenger's id parity.
    let full = spawn(&mut world, "minecraft:oak_boat", Vec3::new(20.5, 64.0, 8.5));
    let first = world.add_mob("minecraft:pig", Vec3::new(20.5, 64.0, 8.5));
    let second = world.add_mob("minecraft:pig", Vec3::new(20.5, 64.0, 8.5));
    assert!(mount(&mut world, first, full));
    assert!(mount(&mut world, second, full));
    world.context().entities.get_mut(full).unwrap().base.yaw = 10.0;
    mount::position_rider(&mut world, full, first);
    mount::position_rider(&mut world, full, second);
    for pig in [first, second] {
        let entity = world.context_ref().entities.get(pig).unwrap();
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("a mob")
        };
        let expected = 10.0 + if pig % 2 == 0 { 90.0 } else { 270.0 };
        assert_eq!(mob.mob.body.body_yaw, expected, "pig {pig}");
    }
}

/// A player rider is turned and clamped through the port: its yaw turns with the boat and
/// stays within 105 degrees of the boat's yaw.
#[test]
fn m11d_bt_boat_player_rider_rotation_clamp() {
    let mut world = MemoryWorld::new();
    fill(&mut world, 63, stone());
    let id = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 64.0, 8.5));
    world.add_player(crate::world::PlayerFacts::standing(
        5,
        Vec3::new(8.5, 64.0, 8.5),
    ));
    let mut players = world.memory_players().clone();
    assert!(mount_player(&mut world, &mut players, 5, id));
    world.context().entities.get_mut(id).unwrap().base.yaw = 0.0;
    let mut data = boat_data(&world, id);
    data.delta_rotation = 30.0;
    set_boat_data(&mut world, id, data);
    if let Some(player) = players.get_mut(5) {
        player.yaw = 170.0;
    }
    mount::position_player_rider(&mut world, &mut players, id, 5);
    // 170 + 30 = 200, which wraps to -160 around the body yaw (0), clamps to -105 and so
    // ends at 200 - 105 + 160 = 255.
    assert_eq!(players.get(5).unwrap().yaw, 255.0);
}

/// Each paddling side sweeps a eighth turn a tick and plays its sound at the quarter
/// turn, at the side of the boat, with a pitch drawn from the entity random; a boat with no
/// controlling player is silent and draws nothing.
#[test]
fn m11d_bt_boat_paddle_sounds_at_the_quarter_turn() {
    let mut world = MemoryWorld::new();
    fill(&mut world, 63, water());
    let id = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 63.5, 8.5));
    world.add_player(crate::world::PlayerFacts::standing(
        5,
        Vec3::new(8.5, 63.5, 8.5),
    ));
    let mut players = world.memory_players().clone();
    assert!(mount_player(&mut world, &mut players, 5, id));
    world.seed_randoms(42, 0, 0);
    let mut data = boat_data(&world, id);
    data.status = Some(BoatStatus::InWater);
    data.paddle_left = true;
    set_boat_data(&mut world, id, data);
    {
        let mut cx = VehicleCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        paddle_step(&mut cx);
    }
    assert_eq!(boat_data(&world, id).paddle_positions[0], PADDLE_SPEED);
    assert!(
        sounds(&world).is_empty(),
        "no sound before the quarter turn"
    );
    {
        let mut cx = VehicleCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        paddle_step(&mut cx);
    }
    assert_eq!(
        boat_data(&world, id).paddle_positions[0],
        PADDLE_SPEED * 2.0
    );
    let events = sounds(&world);
    assert_eq!(events.len(), 1);
    let crate::entity::events::EntityEvent::Sound {
        sound,
        source,
        pos,
        volume,
        pitch,
        ..
    } = events[0].clone()
    else {
        panic!("a sound: {events:?}")
    };
    let water = plank_items::registry::id_of(
        "minecraft:sound_event",
        "minecraft:entity.boat.paddle_water",
    )
    .unwrap();
    assert_eq!(sound, water);
    assert_eq!(source, crate::world::events::SoundSource::Neutral);
    assert_eq!(volume, 1.0);
    assert_eq!(pos, Vec3::new(9.5, 63.5, 8.5));
    let expected = 0.8 + 0.4 * crate::util::java_random::JavaRandom::new(42).next_float();
    assert_eq!(pitch, expected);

    // No controlling player: the paddles clear and the random is not drawn.
    let mut lonely = MemoryWorld::new();
    let id = spawn(&mut lonely, "minecraft:oak_boat", Vec3::new(8.5, 63.5, 8.5));
    lonely.seed_randoms(42, 0, 0);
    let mut data = boat_data(&lonely, id);
    data.status = Some(BoatStatus::InWater);
    data.paddle_left = true;
    set_boat_data(&mut lonely, id, data);
    let mut players = NoPlayers;
    for _ in 0..2 {
        let mut cx = VehicleCtx {
            world: &mut lonely,
            players: &mut players,
            id,
        };
        paddle_step(&mut cx);
    }
    assert!(sounds(&lonely).is_empty());
    assert_eq!(boat_data(&lonely, id).paddle_positions[0], 0.0);
}

/// A mob that the boat runs into boards it, and another boat beside it is pushed away;
/// a non-boat entity above the boat's floor is not.
#[test]
fn m11d_bt_boat_boards_a_mob_and_pushes_boats() {
    let mut world = MemoryWorld::new();
    fill(&mut world, 63, stone());
    let id = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 64.0, 8.5));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(8.9, 64.0, 8.5));
    let beside = spawn(&mut world, "minecraft:oak_boat", Vec3::new(10.0, 64.0, 8.5));
    let above = spawn(&mut world, "minecraft:minecart", Vec3::new(8.5, 64.2, 8.5));
    let mut players = NoPlayers;
    let mut cx = VehicleCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    push_and_board(&mut cx);
    assert_eq!(
        base(&world, id).passenger_ids,
        [zombie],
        "the zombie boards"
    );
    let pushed = base(&world, beside).motion;
    assert!(pushed.x > 0.0, "the boat beside is pushed east: {pushed:?}");
    assert_eq!(
        base(&world, above).motion,
        Vec3::default(),
        "a minecart above the boat's floor is not pushed"
    );
}

/// `Entity.push` moves no side that carries a passenger: a ridden horse stays put when a
/// drifting boat touches it, and a ridden boat is not moved by what it pushes.
#[test]
fn a_push_moves_no_vehicle_with_a_passenger() {
    for (ridden_horse, ridden_boat) in [(true, false), (false, true)] {
        let mut world = MemoryWorld::new();
        fill(&mut world, 63, stone());
        let id = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 64.0, 8.5));
        let horse = world.add_mob("minecraft:horse", Vec3::new(9.3, 64.0, 8.5));
        if ridden_horse {
            let rider = world.add_mob("minecraft:zombie", Vec3::new(9.3, 64.0, 8.5));
            assert!(crate::entity::mount::mount(&mut world, rider, horse));
        }
        if ridden_boat {
            // Two zombies fill the boat, so the horse cannot board it.
            for _ in 0..2 {
                let rider = world.add_mob("minecraft:zombie", Vec3::new(8.5, 64.0, 8.5));
                assert!(crate::entity::mount::mount(&mut world, rider, id));
            }
        }
        let mut players = NoPlayers;
        let mut cx = VehicleCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        push_and_board(&mut cx);
        let (boat, pushed) = (base(&world, id).motion, base(&world, horse).motion);
        assert_eq!(pushed.x > 0.0, !ridden_horse, "horse {pushed:?}");
        assert_eq!(boat.x < 0.0, !ridden_boat, "boat {boat:?}");
    }
}

/// A destroyed chest boat scatters its contents (three level-random draws per slot, empty
/// ones included); an unloaded one drops nothing, and a pending loot table is rolled first.
#[test]
fn m11d_bt_boat_chest_contents_drop_on_destroy() {
    use crate::entity::RemovalReason;
    use crate::loot::random::{LegacyRandom, RandomSource};

    let boat_with_one_item = |world: &mut MemoryWorld, loot: bool| {
        let id = spawn(world, "minecraft:oak_chest_boat", Vec3::new(8.5, 64.0, 8.5));
        let mut entry = plank_items::ItemStack::of(
            plank_items::ItemId::from_name("minecraft:stone").unwrap(),
            3,
        )
        .to_nbt()
        .unwrap();
        entry.insert("Slot", plank_nbt::Tag::Byte(4));
        if let Some(container) = super::boat_mut(world, id).and_then(|d| d.container.as_mut()) {
            container.items = Some(plank_nbt::Tag::List(vec![plank_nbt::Tag::Compound(entry)]));
            if loot {
                container.loot_table = Some("minecraft:chests/simple_dungeon".to_owned());
            }
        }
        id
    };

    // Killed: the contents scatter and the random advances exactly as vanilla draws.
    let mut world = MemoryWorld::new();
    let id = boat_with_one_item(&mut world, false);
    world.seed_randoms(0, 7, 0);
    let mut expected = LegacyRandom::new(7);
    for slot in 0..27 {
        let _ = expected.next_double();
        let _ = expected.next_double();
        let _ = expected.next_double();
        if slot == 4 {
            let _ = expected.next_int_bounded(21);
            let _ = expected.triangle(0.0, 0.114_850_001_711_398_36);
            let _ = expected.triangle(0.2, 0.114_850_001_711_398_36);
            let _ = expected.triangle(0.0, 0.114_850_001_711_398_36);
        }
    }
    crate::entity::remove_entity(&mut world, id, RemovalReason::Killed);
    let drops: Vec<_> = world
        .context_ref()
        .events
        .events()
        .iter()
        .filter(|event| matches!(event, crate::world::events::WorldEvent::SpawnItem { .. }))
        .cloned()
        .collect();
    assert_eq!(drops.len(), 1, "{drops:?}");
    let crate::world::events::WorldEvent::SpawnItem { stack, .. } = &drops[0] else {
        unreachable!()
    };
    assert_eq!(stack.count(), 3);
    assert_eq!(world.context().random.next_long(), expected.next_long());

    // Unloaded: no drop, no draw.
    let mut world = MemoryWorld::new();
    let id = boat_with_one_item(&mut world, false);
    world.seed_randoms(0, 7, 0);
    crate::entity::remove_entity(&mut world, id, RemovalReason::UnloadedToChunk);
    assert!(
        world
            .context_ref()
            .events
            .events()
            .iter()
            .all(|event| !matches!(event, crate::world::events::WorldEvent::SpawnItem { .. }))
    );
    assert_eq!(
        world.context().random.next_long(),
        LegacyRandom::new(7).next_long()
    );

    // A pending loot table is rolled first (no player): its stacks drop with the stone.
    let mut world = MemoryWorld::new();
    let id = boat_with_one_item(&mut world, true);
    world.seed_randoms(0, 7, 0);
    crate::entity::remove_entity(&mut world, id, RemovalReason::Killed);
    let dropped = world
        .context_ref()
        .events
        .events()
        .iter()
        .filter(|event| matches!(event, crate::world::events::WorldEvent::SpawnItem { .. }))
        .count();
    // The dungeon table adds at least five stacks to the stone.
    assert!(dropped >= 6, "{dropped}");
}

/// The entity events of the world's outbox (sounds among them).
fn sounds(world: &MemoryWorld) -> Vec<crate::entity::events::EntityEvent> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter(|event| matches!(event, crate::entity::events::EntityEvent::Sound { .. }))
        .cloned()
        .collect()
}

/// 26.4 runs the boat's fall step in the first block effects call only (the second does not
/// accumulate), so a 10-block fall counts once, like 26.3.
#[test]
fn mv_b2_boat_fall_counts_once_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let fall = |version: GameVersion| {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            let id = spawn(&mut world, "minecraft:oak_boat", Vec3::new(8.5, 80.0, 8.5));
            let mut players = NoPlayers;
            for _ in 0..10 {
                vehicle::tick::tick(&mut world, &mut players, id);
            }
            base(&world, id).fall_distance
        })
    };
    let old = fall(GameVersion::V26_3);
    let new = fall(GameVersion::V26_4);
    assert!(old > 1.0, "the boat fell: {old}");
    assert!((old - new).abs() < 0.5, "26.3 {old}, 26.4 {new}");
}

// =============================================================================================
// The water scans
// =============================================================================================

fn flowing(level: i32) -> u16 {
    crate::blocks::families::state::with_int(water(), "level", level)
}

/// One covering flowing cell anywhere decides `UNDER_FLOWING_WATER`, whether the scan meets
/// sources before or after it.
#[test]
fn a_single_flowing_cell_outweighs_the_sources_over_a_boat() {
    let submerged = box_at(Vec3::new(8.5, 63.0, 8.5));
    for x in [7, 9] {
        let mut world = MemoryWorld::new();
        fill(&mut world, 63, water());
        fill(&mut world, 64, water());
        world.put(BlockPos::new(x, 63, 8), flowing(1));
        world.put(BlockPos::new(x, 64, 8), flowing(1));
        assert_eq!(
            super::is_underwater(&world, &submerged),
            Some(BoatStatus::UnderFlowingWater),
            "flowing at x={x}"
        );
    }
}

/// The water level is the highest surface among the cells, not the last one, and it forgets
/// the level of the tick before.
#[test]
fn the_water_level_is_the_highest_surface_under_the_boat() {
    let floating = box_at(Vec3::new(8.5, 63.5, 8.5));
    for low in [7, 9] {
        let mut world = MemoryWorld::new();
        fill(&mut world, 63, flowing(3));
        world.put(BlockPos::new(16 - low, 63, 8), water());
        let mut data = BoatData {
            water_level: 1000.0,
            ..BoatData::default()
        };
        assert!(super::check_in_water(&world, &mut data, &floating));
        assert_eq!(data.water_level, f64::from(63.0_f32 + 8.0_f32 / 9.0));
    }
    let mut data = BoatData {
        water_level: 1000.0,
        ..BoatData::default()
    };
    assert!(!super::check_in_water(
        &MemoryWorld::new(),
        &mut data,
        &floating
    ));
    assert_eq!(data.water_level, -f64::MAX);
}

/// The surface above the boat is found layer by layer from the bottom: one full cell skips
/// its whole layer, the first other layer answers with its highest water (0 when dry), and
/// all full layers give the top of the scan plus one.
#[test]
fn the_surface_above_a_boat_is_the_first_layer_that_is_not_full() {
    let aabb = box_at(Vec3::new(8.5, 63.0, 8.5));
    let eight_ninths = 8.0_f32 / 9.0;

    let mut world = MemoryWorld::new();
    fill(&mut world, 63, water());
    fill(&mut world, 64, water());
    assert_eq!(
        super::water_level_above(&world, &aabb, -1.0),
        64.0 + eight_ninths
    );
    // Only the full layer is scanned: the top of the scan (64) plus one.
    assert_eq!(super::water_level_above(&world, &aabb, 0.0), 65.0);

    // Within a layer the highest water answers, wherever it stands in the scan.
    for x in 7..=9 {
        let mut mixed = MemoryWorld::new();
        fill(&mut mixed, 63, flowing(3));
        mixed.put(BlockPos::new(x, 63, 8), water());
        assert_eq!(
            super::water_level_above(&mixed, &aabb, -1.0),
            63.0 + eight_ninths
        );
    }

    // One full cell (water over water) in an otherwise low layer skips it.
    let mut one = MemoryWorld::new();
    fill(&mut one, 63, flowing(3));
    one.put(BlockPos::new(8, 63, 8), water());
    one.put(BlockPos::new(8, 64, 8), water());
    assert_eq!(
        super::water_level_above(&one, &aabb, -1.0),
        64.0 + eight_ninths
    );

    assert_eq!(
        super::water_level_above(&MemoryWorld::new(), &aabb, -1.0),
        63.0
    );
}
