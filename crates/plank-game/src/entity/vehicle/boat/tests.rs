//! The BT boat tests (`m11d_bt_boat_*`): the status machine, buoyancy, steering, the two
//! seats, the chest boat's single seat, the eye-in-water rule and the tick.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_data::shapes::Aabb;
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::{
    BoatData, BoatStatus, CHEST_MAX_PASSENGERS, MAX_PASSENGERS, VehicleCtx, can_add_passenger,
    control_boat, float_boat, get_status, passenger_attachment,
};
use crate::entity::mount::mount;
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
/// buoyancy lift is `(waterLevel ÃƒÆ’Ã‚Â¢Ãƒâ€¹Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ y) / height` and the motion is 0.9 damped.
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

/// Forward accelerates 0.04 along the facing; a lone left key turns ÃƒÆ’Ã‚Â¢Ãƒâ€¹Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢1 degree and accelerates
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
        f64::from(0.04_f32 * crate::entity::item::mth_cos(radians))
    );
    assert_eq!(
        after.motion.x,
        f64::from(0.04_f32 * crate::entity::item::mth_sin(-radians))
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
        f64::from(0.04_f32 * crate::entity::item::mth_sin(0.0))
            + f64::from(0.005_f32 * crate::entity::item::mth_sin(-radians))
    );
    assert_eq!(
        after.motion.z,
        f64::from(0.04_f32 * crate::entity::item::mth_cos(0.0))
            + f64::from(0.005_f32 * crate::entity::item::mth_cos(radians))
    );
    let data = boat_data(&world, id);
    assert!(!data.paddle_left && data.paddle_right);
}

// =============================================================================================
// Seats
// =============================================================================================

/// A boat takes two passengers, a chest boat one; the seats sit at 0.2 and ÃƒÆ’Ã‚Â¢Ãƒâ€¹Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢0.6 (the chest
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
