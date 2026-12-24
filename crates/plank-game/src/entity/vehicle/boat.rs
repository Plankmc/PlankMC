//! Boat physics (M11d BT): `AbstractBoat`'s status machine, buoyancy, steering and move,
//! following the behaviour of the official `AbstractBoat`.
//!
//! # The tick
//!
//! 1. The status is recomputed (`getStatus`): the water at the box top (+0.001) decides
//!    [`BoatStatus::UnderFlowingWater`] (a non-source block) or
//!    [`BoatStatus::UnderWater`]; else any water top above the box bottom is
//!    [`BoatStatus::InWater`]; else the ground friction decides `OnLand` (above zero) or
//!    `InAir`.
//! 2. Under water the out-of-control counter grows and ejects the passengers at 60.
//! 3. A boat a player controls is client-authoritative: the server skips the rest of
//!    this list, zeroes the motion and the turn, and the client moves the boat instead
//!    (reported with `move_vehicle`).
//! 4. Otherwise the rider's input (the controlling player) fills the four keys; a boat
//!    whose first passenger is not a player has its paddles cleared.
//! 5. [`float_boat`] applies the gravity, the friction and the buoyancy of the medium.
//! 6. [`control_boat`] turns and accelerates from the input.
//! 7. The motion is moved through `Entity.move` ([`crate::entity::physics::movement`]) and the
//!    block contact pass runs on the recorded movement.
//!
//! # Fall distance
//!
//! `AbstractBoat.checkFallDamage` replaces the generic one: it remembers the motion's y
//! (`lastYd`), resets the fall distance on the ground, and otherwise subtracts the clipped
//! movement when the block below is not water. No block `fallOn` runs, so a boat takes no
//! fall damage even though it accumulates the distance. The move is made with the water flag
//! set so the generic fall damage pass stays quiet, then the boat's own value is written.
//!
//! # Remaining pieces
//!
//! The chest boat menu and the item placement are later BT slices; the passenger rotation
//! clamp is [`after_position_rider`] (a player's through the port).

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::record::{BoatData, BoatStatus, VehicleData, VehicleKind};
use super::tick::VehicleCtx;
use crate::blocks::families::state;
use crate::entity::physics::movement::{
    self, MoveFacts, MovementEmissionFacts, MoverType, move_with,
};
use crate::entity::physics::{collide, inside, shapes, support};
use crate::entity::players::PlayerPort;
use crate::entity::{EntityRef, index::IndexEntry, riding, types};
use crate::fluids::state::{fluid_at, fluid_state};
use crate::world::BlockWorld;
use crate::world::game_event::{GameEvent, GameEventContext};

/// `TIME_TO_EJECT`: ticks under water before the passengers are ejected.
pub const TIME_TO_EJECT: f32 = 60.0;
/// `BUBBLE_TIME`: ticks the bubble column state lasts.
pub const BUBBLE_TIME: i32 = 60;
/// `getDefaultGravity`.
pub const GRAVITY: f64 = 0.04;
/// `getAirDrag`.
pub const AIR_DRAG: f32 = 1.0;
/// `getMaxPassengers` of a boat.
pub const MAX_PASSENGERS: usize = 2;
/// `getMaxPassengers` of a chest boat.
pub const CHEST_MAX_PASSENGERS: usize = 1;
/// `BUBBLE_TIME`'s synched field name.
pub const BUBBLE_TIME_KEY: &str = "DATA_ID_BUBBLE_TIME";

/// The maximum passengers of a boat (`chest` is the chest variant).
const fn max_passengers(chest: bool) -> usize {
    if chest {
        CHEST_MAX_PASSENGERS
    } else {
        MAX_PASSENGERS
    }
}

/// `Mth.floor` of a coordinate: the block coordinate.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's Mth.floor returns an int, saturating like Rust's cast"
)]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

/// `Mth.ceil` of a coordinate.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's Mth.ceil returns an int, saturating like Rust's cast"
)]
fn ceil(value: f64) -> i32 {
    value.ceil() as i32
}

/// The boat's stored data, `None` for another entity.
fn boat(world: &dyn BlockWorld, id: i32) -> Option<&BoatData> {
    match &world.context_ref().entities.get(id)?.kind {
        crate::entity::EntityKind::Vehicle(vehicle) => match &vehicle.data {
            VehicleData::Boat(data) => Some(data),
            VehicleData::Minecart(_) => None,
        },
        _ => None,
    }
}

/// The boat's stored data, mutable.
fn boat_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut BoatData> {
    match &mut world.context().entities.get_mut(id)?.kind {
        crate::entity::EntityKind::Vehicle(vehicle) => match &mut vehicle.data {
            VehicleData::Boat(data) => Some(data),
            VehicleData::Minecart(_) => None,
        },
        _ => None,
    }
}

/// The boat's kind, `None` for another entity.
fn kind(world: &dyn BlockWorld, id: i32) -> Option<VehicleKind> {
    match &world.context_ref().entities.get(id)?.kind {
        crate::entity::EntityKind::Vehicle(vehicle) => Some(vehicle.kind),
        _ => None,
    }
}

/// Whether `vehicle` is a boat.
pub fn is_boat(world: &dyn BlockWorld, id: i32) -> bool {
    matches!(kind(world, id), Some(VehicleKind::Boat { .. }))
}

/// The boats synched paddle states (`DATA_ID_PADDLE_LEFT` and `DATA_ID_PADDLE_RIGHT`).
pub fn paddle_state(world: &dyn BlockWorld, id: i32) -> Option<(bool, bool)> {
    boat(world, id).map(|data| (data.paddle_left, data.paddle_right))
}

/// `AbstractBoat.setPaddleState(left, right)`: sets both synched paddle values (they sync
/// to the viewers when they changed). Returns whether `id` is a boat.
pub fn set_paddle_state(world: &mut dyn BlockWorld, id: i32, left: bool, right: bool) -> bool {
    let Some(data) = boat_mut(world, id) else {
        return false;
    };
    if (data.paddle_left, data.paddle_right) != (left, right) {
        data.paddle_left = left;
        data.paddle_right = right;
        if let Some(entity) = world.context().entities.get_mut(id) {
            entity.base.needs_sync = true;
        }
    }
    true
}

/// `AbstractBoat.modifyPassengerFluidInteractionBox(passengerBox)`: while the boat is not
/// under water, the passenger's fluid box starts at the hull top (or is dropped entirely when
/// the hull reaches its top); under water the box is unchanged. `None` for another entity.
pub fn modify_passenger_fluid_box(
    world: &dyn BlockWorld,
    id: i32,
    passenger_box: Aabb,
) -> Option<Aabb> {
    let data = boat(world, id)?;
    if matches!(
        data.status,
        Some(BoatStatus::UnderWater | BoatStatus::UnderFlowingWater)
    ) {
        return Some(passenger_box);
    }
    let boat_box = world.context_ref().entities.get(id)?.bounding_box();
    if boat_box[4] >= passenger_box[4] {
        return None;
    }
    Some([
        passenger_box[0],
        passenger_box[1].max(boat_box[4]),
        passenger_box[2],
        passenger_box[3],
        passenger_box[4],
        passenger_box[5],
    ])
}

/// The boat's maximum passengers.
pub fn capacity(entity: &crate::entity::Entity) -> Option<usize> {
    match &entity.kind {
        crate::entity::EntityKind::Vehicle(vehicle) => match vehicle.kind {
            VehicleKind::Boat { chest, .. } => Some(max_passengers(chest)),
            VehicleKind::Minecart(_) => None,
        },
        _ => None,
    }
}

/// `Entity.isEyeInFluid(FluidTags.WATER)`: the eye block's water top reaches the eye.
pub fn eye_in_water(world: &dyn BlockWorld, entity: &crate::entity::Entity) -> bool {
    let eye_height = types::info(entity.base.type_id)
        .map_or(f64::from(entity.base.height), |i| f64::from(i.eye_height));
    let eye_y = entity.base.pos.y + eye_height;
    let pos = BlockPos::new(
        floor(entity.base.pos.x),
        floor(eye_y),
        floor(entity.base.pos.z),
    );
    let fluid = fluid_at(world, pos);
    fluid.is_water()
        && eye_y >= f64::from(pos.y)
        && eye_y <= f64::from(pos.y) + f64::from(fluid.height(world, pos))
}

/// `canAddPassenger` of a boat: under the capacity and the eye not in water. `None` for
/// another vehicle.
pub fn can_add_passenger(world: &dyn BlockWorld, entity: &crate::entity::Entity) -> Option<bool> {
    let max = capacity(entity)?;
    Some(entity.base.passenger_ids.len() < max && !eye_in_water(world, entity))
}

/// `hasEnoughSpaceFor(entity)`: the passenger is narrower than the boat.
pub fn has_enough_space_for(world: &dyn BlockWorld, id: i32, passenger_width: f32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|e| passenger_width < e.base.width)
}

/// `getPassengerAttachmentPoint` of a boat: the seat offset (two seats at 0.2 and -0.6, an
/// animal 0.2 further forward; a chest boat's single seat 0.15) at `rideHeight`, before the
/// yaw rotation. `None` for another vehicle.
pub fn passenger_attachment(
    entity: &crate::entity::Entity,
    index: usize,
    count: usize,
    animal: bool,
) -> Option<Vec3> {
    let chest = match &entity.kind {
        crate::entity::EntityKind::Vehicle(vehicle) => match vehicle.kind {
            VehicleKind::Boat { chest, .. } => chest,
            VehicleKind::Minecart(_) => return None,
        },
        _ => return None,
    };
    let height = entity.base.height;
    let mut offset = if chest { 0.15_f32 } else { 0.0 };
    if count > 1 {
        offset = if index == 0 { 0.2_f32 } else { -0.6_f32 };
        if animal {
            offset += 0.2;
        }
    }
    // `rideHeight`: a third of the box for a boat, 8/9 of it for a raft.
    let raft = crate::entity::types::type_name(entity.base.type_id)
        .is_some_and(|name| name.ends_with("_raft"));
    let ride = if raft {
        height * 0.888_888_9
    } else {
        height / 3.0
    };
    Some(Vec3::new(0.0, f64::from(ride), f64::from(offset)))
}

// =============================================================================================
// Passenger rotation
// =============================================================================================

/// `AbstractBoat.positionRider`'s extra step for a stored passenger: one not in
/// `#can_turn_in_boats` turns with the boat's `deltaRotation`, its body yaw becomes the
/// boat's (an animal in a full boat turns sideways by its id parity), and its head is
/// clamped: a mob's to its own limit ([`crate::entity::mob::kinds::max_head_yaw`]), the yaw
/// of another passenger to [`PASSENGER_HEAD_LIMIT`] around the body.
pub fn after_position_rider(world: &mut dyn BlockWorld, vehicle: i32, passenger: i32) {
    let Some(delta) = boat(world, vehicle).map(|data| data.delta_rotation) else {
        return;
    };
    let Some(boat_yaw) = world
        .context_ref()
        .entities
        .get(vehicle)
        .map(|e| e.base.yaw)
    else {
        return;
    };
    let count = world
        .context_ref()
        .entities
        .get(vehicle)
        .map_or(0, |e| e.base.passenger_ids.len());
    let max = max_passengers(boat_chest(world, vehicle));
    let Some(entity) = world.context().entities.get_mut(passenger) else {
        return;
    };
    if crate::entity::mob::tick::type_tagged(entity.base.type_id, "minecraft:can_turn_in_boats") {
        return;
    }
    entity.base.yaw += delta;
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    mob.mob.body.head_yaw += delta;
    let animal = mob.species.is_ageable()
        && !matches!(mob.species, crate::entity::mob::species::Species::Slime(_));
    let body_yaw = passenger_body_yaw(animal, passenger, count, max, boat_yaw);
    mob.mob.body.body_yaw = body_yaw;
    entity.base.yaw = body_yaw;
    let limit = crate::entity::mob::kinds::max_head_yaw(mob);
    crate::entity::ai::control::clamp_head_rotation_to_body(&mut mob.mob.body, limit);
}

/// Whether the boat `id` is a chest boat.
fn boat_chest(world: &dyn BlockWorld, id: i32) -> bool {
    matches!(kind(world, id), Some(VehicleKind::Boat { chest: true, .. }))
}

/// `AbstractBoat.calculatePassengerBodyYRot`: the boat's yaw, or for an animal in a full
/// boat a sideways seat by the passenger's id parity.
fn passenger_body_yaw(
    animal: bool,
    passenger: i32,
    count: usize,
    max: usize,
    boat_yaw: f32,
) -> f32 {
    if animal && count == max {
        boat_yaw + if passenger % 2 == 0 { 90.0 } else { 270.0 }
    } else {
        boat_yaw
    }
}

/// `AbstractBoat.clampRotation`'s non-mob branch: the yaw after the boat's turn, then
/// clamped to [`PASSENGER_HEAD_LIMIT`] around the body yaw. Returns the new yaw and the
/// clamp's correction (added to `yRotO` by `onPassengerTurned`).
pub fn turn_rider_yaw(yaw: f32, delta_rotation: f32, body_yaw: f32) -> (f32, f32) {
    let turned = yaw + delta_rotation;
    let delta = crate::entity::ai::control::wrap_degrees(turned - body_yaw);
    let target = delta.clamp(-PASSENGER_HEAD_LIMIT, PASSENGER_HEAD_LIMIT);
    (turned + target - delta, target - delta)
}

/// The player half of [`after_position_rider`]: the boat's turn and clamp of the player
/// `passenger` through the port (a player is never an animal, so its body yaw is the boat's).
pub fn after_position_player_rider(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    vehicle: i32,
    passenger: i32,
) {
    let Some(delta) = boat(world, vehicle).map(|data| data.delta_rotation) else {
        return;
    };
    let Some(boat_yaw) = world
        .context_ref()
        .entities
        .get(vehicle)
        .map(|e| e.base.yaw)
    else {
        return;
    };
    if crate::entity::mob::tick::type_tagged(
        crate::entity::store::player_type_id(),
        "minecraft:can_turn_in_boats",
    ) {
        return;
    }
    players.turn_rider(passenger, delta, boat_yaw);
}

// =============================================================================================
// The status machine
// =============================================================================================

/// `isUnderwater()`: the box top (+0.001) under a water top.
fn is_underwater(world: &dyn BlockWorld, aabb: &Aabb) -> Option<BoatStatus> {
    let max_y = aabb[4] + 0.001;
    let (x0, x1) = (floor(aabb[0]), ceil(aabb[3]));
    let (y0, y1) = (floor(aabb[4]), ceil(max_y));
    let (z0, z1) = (floor(aabb[2]), ceil(aabb[5]));
    let mut under_water = false;
    for x in x0..x1 {
        for y in y0..y1 {
            for z in z0..z1 {
                let pos = BlockPos::new(x, y, z);
                let fluid = fluid_at(world, pos);
                if fluid.is_water() && max_y < f64::from(y) + f64::from(fluid.height(world, pos)) {
                    if !fluid.is_source() {
                        return Some(BoatStatus::UnderFlowingWater);
                    }
                    under_water = true;
                }
            }
        }
    }
    under_water.then_some(BoatStatus::UnderWater)
}

/// `checkInWater()`: any water top above the box bottom; updates `waterLevel` to the highest.
fn check_in_water(world: &dyn BlockWorld, data: &mut BoatData, aabb: &Aabb) -> bool {
    let (x0, x1) = (floor(aabb[0]), ceil(aabb[3]));
    let (y0, y1) = (floor(aabb[1]), ceil(aabb[1] + 0.001));
    let (z0, z1) = (floor(aabb[2]), ceil(aabb[5]));
    let mut in_water = false;
    data.water_level = -f64::MAX;
    for x in x0..x1 {
        for y in y0..y1 {
            for z in z0..z1 {
                let pos = BlockPos::new(x, y, z);
                let fluid = fluid_at(world, pos);
                if fluid.is_water() {
                    // Java sums the block Y and the fluid height as floats, then widens.
                    #[allow(clippy::cast_precision_loss, reason = "a block coordinate")]
                    let height = f64::from(y as f32 + fluid.height(world, pos));
                    data.water_level = height.max(data.water_level);
                    in_water |= aabb[1] < height;
                }
            }
        }
    }
    in_water
}

/// `getWaterLevelAbove()`: the first y above the boat whose water does not fill the block,
/// as `y + height`; `maxY + 1` when every one is full.
fn water_level_above(world: &dyn BlockWorld, aabb: &Aabb, last_yd: f64) -> f32 {
    let (x0, x1) = (floor(aabb[0]), ceil(aabb[3]));
    let (y0, y1) = (floor(aabb[4]), ceil(aabb[4] - last_yd));
    let (z0, z1) = (floor(aabb[2]), ceil(aabb[5]));
    'outer: for y in y0..y1 {
        let mut block_height = 0.0_f32;
        for x in x0..x1 {
            for z in z0..z1 {
                let pos = BlockPos::new(x, y, z);
                let fluid = fluid_at(world, pos);
                if fluid.is_water() {
                    block_height = block_height.max(fluid.height(world, pos));
                }
                if block_height >= 1.0 {
                    continue 'outer;
                }
            }
        }
        if block_height < 1.0 {
            #[allow(clippy::cast_precision_loss, reason = "a block coordinate")]
            return y as f32 + block_height;
        }
    }
    #[allow(clippy::cast_precision_loss, reason = "a block coordinate")]
    let top = y1 as f32;
    top + 1.0
}

/// Whether the block `state` at `pos` has a collision shape meeting `area`.
fn shape_meets(world: &dyn BlockWorld, state: u16, pos: BlockPos, area: &Aabb) -> bool {
    let context = shapes::CollisionContext::empty();
    shapes::collision_shape_for(world, state, pos, &context)
        .iter()
        .any(|shape| {
            let moved = [
                shape[0] + f64::from(pos.x),
                shape[1] + f64::from(pos.y),
                shape[2] + f64::from(pos.z),
                shape[3] + f64::from(pos.x),
                shape[4] + f64::from(pos.y),
                shape[5] + f64::from(pos.z),
            ];
            collide::voxel_intersect(&moved, area)
        })
}

/// `getGroundFriction()`: the mean friction of the blocks under the boat, lily pads skipped;
/// NaN when nothing is under it.
fn ground_friction(world: &dyn BlockWorld, aabb: &Aabb) -> f32 {
    let area: Aabb = [aabb[0], aabb[1] - 0.001, aabb[2], aabb[3], aabb[1], aabb[5]];
    let (x0, x1) = (floor(area[0]) - 1, ceil(area[3]) + 1);
    let (y0, y1) = (floor(area[1]) - 1, ceil(area[4]) + 1);
    let (z0, z1) = (floor(area[2]) - 1, ceil(area[5]) + 1);
    let mut friction = 0.0_f32;
    let mut count: i32 = 0;
    for x in x0..x1 {
        for z in z0..z1 {
            // Vanilla's `edges`: 1 on the outer ring of the scan, 0 inside.
            let edges = i32::from(x == x0 || x == x1 - 1) + i32::from(z == z0 || z == z1 - 1);
            if edges == 2 {
                continue;
            }
            for y in y0..y1 {
                if edges > 0 && (y == y0 || y == y1 - 1) {
                    continue;
                }
                let pos = BlockPos::new(x, y, z);
                let state = world.state(pos);
                let lily = plank_data::blocks::block_of_state(state)
                    .is_some_and(|block| block.name == "minecraft:lily_pad");
                if !lily && shape_meets(world, state, pos, &area) {
                    friction += support::friction(state);
                    count += 1;
                }
            }
        }
    }
    #[allow(clippy::cast_precision_loss, reason = "a block count")]
    let count = count as f32;
    friction / count
}

/// `getStatus()`: the medium of this tick, updating the water level and the land friction.
fn get_status(world: &dyn BlockWorld, data: &mut BoatData, aabb: &Aabb) -> BoatStatus {
    if let Some(status) = is_underwater(world, aabb) {
        data.water_level = aabb[4];
        return status;
    }
    if check_in_water(world, data, aabb) {
        return BoatStatus::InWater;
    }
    let friction = ground_friction(world, aabb);
    if friction > 0.0 {
        data.land_friction = friction;
        BoatStatus::OnLand
    } else {
        BoatStatus::InAir
    }
}

// =============================================================================================
// Float and steer
// =============================================================================================

/// `floatBoat()`: gravity, the medium's friction and the buoyancy. A boat that just entered
/// the water is snapped to the surface when nothing blocks it.
#[allow(clippy::too_many_lines, reason = "vanilla's floatBoat, step by step")]
#[allow(
    clippy::erasing_op,
    reason = "vanilla zeroes the motion by multiplying by 0.0, which keeps its sign"
)]
pub fn float_boat(world: &mut dyn BlockWorld, id: i32, player_controls: bool) {
    let Some(mut data) = boat(world, id).cloned() else {
        return;
    };
    let Some((pos, mut motion, height, no_gravity, aabb)) =
        world.context_ref().entities.get(id).map(|e| {
            (
                e.base.pos,
                e.base.motion,
                e.base.height,
                e.base.no_gravity,
                e.base.bounding_box(),
            )
        })
    else {
        return;
    };
    let gravity = if no_gravity { 0.0 } else { GRAVITY };
    let mut vspeed = -gravity;
    let mut buoyancy = 0.0_f64;
    if data.old_status == Some(BoatStatus::InAir)
        && data.status != Some(BoatStatus::InAir)
        && data.status != Some(BoatStatus::OnLand)
    {
        data.water_level = pos.y + f64::from(height);
        let target_y =
            f64::from(water_level_above(world, &aabb, data.last_yd)) - f64::from(height) + 0.101;
        let moved = collide::moved(&aabb, [0.0, target_y - pos.y, 0.0]);
        let context = {
            let Some(entity) = world.context_ref().entities.get(id) else {
                return;
            };
            shapes::CollisionContext::of_entity(
                crate::entity::EntityRef::Stored(id),
                &entity.base,
                false,
            )
        };
        if collide::no_collision(world, &moved, &context) {
            // Paper moves the boat instead of teleporting it (`this.move(MoverType.SELF,
            // new Vec3(0.0, targetY - this.getY(), 0.0))`).
            let mut state = world
                .context()
                .entities
                .get_mut(id)
                .map_or_else(movement::MoveState::default, |e| {
                    std::mem::take(&mut e.base.physics)
                });
            let facts = move_facts(no_gravity);
            move_with(
                world,
                id,
                &mut state,
                &facts,
                MoverType::SelfMove,
                Vec3::new(0.0, target_y - pos.y, 0.0),
            );
            if let Some(entity) = world.context().entities.get_mut(id) {
                entity.base.physics = state;
            }
            // `setDeltaMovement(multiply(1.0, 0.0, 1.0))`: the post-move x/z, y zeroed
            // (keeping its sign).
            motion = world
                .context_ref()
                .entities
                .get(id)
                .map_or(motion, |e| e.base.motion);
            motion.y *= 0.0;
            data.last_yd = 0.0;
        }
        data.status = Some(BoatStatus::InWater);
    } else {
        let inv_friction: f32;
        match data.status {
            Some(BoatStatus::InWater) => {
                buoyancy = (data.water_level - pos.y) / f64::from(height);
                inv_friction = 0.9;
            }
            Some(BoatStatus::UnderFlowingWater) => {
                vspeed = -7.0e-4;
                inv_friction = 0.9;
            }
            Some(BoatStatus::UnderWater) => {
                buoyancy = f64::from(0.01_f32);
                inv_friction = 0.45;
            }
            Some(BoatStatus::InAir) => inv_friction = 0.9,
            Some(BoatStatus::OnLand) => {
                inv_friction = data.land_friction;
                if player_controls {
                    data.land_friction /= 2.0;
                }
            }
            // A null status matches no branch: the initial 0.05 stays (vanilla).
            None => inv_friction = 0.05,
        }
        motion.x *= f64::from(inv_friction);
        motion.y += vspeed;
        motion.z *= f64::from(inv_friction);
        data.delta_rotation *= inv_friction;
        if buoyancy > 0.0 {
            motion.y = (motion.y + buoyancy * (GRAVITY / 0.65)) * 0.75;
        }
    }
    if let Some(base) = world.context().entities.get_mut(id).map(|e| &mut e.base) {
        base.motion = motion;
    }
    if let Some(stored) = boat_mut(world, id) {
        *stored = data;
    }
}

/// `controlBoat()`: the turn, the acceleration and the paddle states from the input. Runs
/// only while the boat has a passenger.
pub fn control_boat(world: &mut dyn BlockWorld, id: i32) {
    let has_rider = world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|e| !e.base.passenger_ids.is_empty());
    if !has_rider {
        return;
    }
    let Some(mut data) = boat(world, id).cloned() else {
        return;
    };
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let mut yaw = entity.base.yaw;
    let mut motion = entity.base.motion;
    let mut acceleration = 0.0_f32;
    if data.input_left {
        data.delta_rotation -= 1.0;
    }
    if data.input_right {
        data.delta_rotation += 1.0;
    }
    if data.input_right != data.input_left && !data.input_up && !data.input_down {
        acceleration += 0.005;
    }
    yaw += data.delta_rotation;
    if data.input_up {
        acceleration += 0.04;
    }
    if data.input_down {
        acceleration -= 0.005;
    }
    let radians = yaw * (std::f32::consts::PI / 180.0);
    let sin = crate::util::mth::sin(-radians);
    let cos = crate::util::mth::cos(radians);
    motion.x += f64::from(sin * acceleration);
    motion.z += f64::from(cos * acceleration);
    let paddle_left = (data.input_right && !data.input_left) || data.input_up;
    let paddle_right = (data.input_left && !data.input_right) || data.input_up;
    if (data.paddle_left, data.paddle_right) != (paddle_left, paddle_right) {
        data.paddle_left = paddle_left;
        data.paddle_right = paddle_right;
        if let Some(entity) = world.context().entities.get_mut(id) {
            entity.base.needs_sync = true;
        }
    }
    if let Some(base) = world.context().entities.get_mut(id).map(|e| &mut e.base) {
        base.yaw = yaw;
        base.motion = motion;
    }
    if let Some(stored) = boat_mut(world, id) {
        *stored = data;
    }
}

/// The `MoveFacts` of a boat: gravity 0.04 (0 with `NoGravity`), air drag 1.0, no step.
fn move_facts(no_gravity: bool) -> MoveFacts {
    MoveFacts {
        gravity: if no_gravity { 0.0 } else { GRAVITY },
        air_drag: AIR_DRAG,
        below_offset: support::BELOW_OFFSET,
        living: false,
        max_up_step: 0.0,
        suppresses_bounce: false,
        no_physics: false,
        falling_block: false,
        bounciness: 0.0,
        // `AbstractBoat.getMovementEmission`: events only.
        emission: MovementEmissionFacts {
            events: true,
            ..MovementEmissionFacts::default()
        },
    }
}

// =============================================================================================
// The tick
// =============================================================================================

/// The family tick of a boat, run by [`super::tick::tick`] after the hurt and damage decay.
///
/// A boat a player controls is client-authoritative (`isLocalInstanceAuthoritative` is
/// false on the server): the server does not float, steer or move it — the client does
/// and reports the result with `move_vehicle` — and its motion and turn are zeroed.
/// Every other boat runs the whole authoritative branch here.
pub fn tick(cx: &mut VehicleCtx<'_>) {
    status_step(cx);
    if riding::controlling_player(cx.world, &*cx.players, cx.id).is_some() {
        // `Entity.baseTick`'s fluid interaction and fire still run (in `super.tick()`).
        let heights = crate::entity::physics::fluid::update_fluid_state(
            cx.world,
            crate::entity::EntityRef::Stored(cx.id),
        );
        if !base_tick(cx.world, cx.id, heights.in_lava) {
            return;
        }
        if let Some(base) = cx
            .world
            .context()
            .entities
            .get_mut(cx.id)
            .map(|e| &mut e.base)
        {
            base.motion = Vec3::ZERO;
        }
        if let Some(data) = boat_mut(cx.world, cx.id) {
            data.delta_rotation = 0.0;
        }
        // The block effects of the client-reported positions still run on the server
        // (portal marking above all), twice per tick over the same moves as in
        // `move_boat` (Paper runs `applyEffectsFromBlocks` twice).
        let movements =
            cx.world
                .context()
                .entities
                .get_mut(cx.id)
                .map_or_else(Vec::new, |entity| {
                    let (old, pos) = (entity.base.old_pos, entity.base.pos);
                    entity.base.physics.take_movements(old, pos)
                });
        for accumulate in [true, false] {
            crate::entity::physics::inside::apply_effects_from_movements(
                cx.world,
                crate::entity::EntityRef::Stored(cx.id),
                &movements,
                accumulate,
            );
        }
    } else {
        read_rider_input(cx);
        if !fluid_base_tick_and_float(cx) {
            return;
        }
        control_boat(cx.world, cx.id);
        move_step(cx);
    }
    bubble_step(cx);
    paddle_step(cx);
    push_and_board(cx);
}

/// The top of `AbstractBoat.tick`: the status and old status, the out-of-control counter
/// and the ejection at 60 ticks under water.
pub(crate) fn status_step(cx: &mut VehicleCtx<'_>) {
    let id = cx.id;
    let Some(mut data) = boat(cx.world, id).cloned() else {
        return;
    };
    let Some(aabb) = cx
        .world
        .context_ref()
        .entities
        .get(id)
        .map(crate::entity::Entity::bounding_box)
    else {
        return;
    };
    data.old_status = data.status;
    data.status = Some(get_status(cx.world, &mut data, &aabb));
    if matches!(
        data.status,
        Some(BoatStatus::UnderWater | BoatStatus::UnderFlowingWater)
    ) {
        data.out_of_control_ticks += 1.0;
    } else {
        data.out_of_control_ticks = 0.0;
    }
    if let Some(stored) = boat_mut(cx.world, id) {
        *stored = data;
    }
    if boat(cx.world, id).is_some_and(|d| d.out_of_control_ticks >= TIME_TO_EJECT) {
        eject_passengers(cx.world, cx.players, id);
    }
}

/// The rider's keys into the boat's input fields.
fn read_rider_input(cx: &mut VehicleCtx<'_>) {
    let id = cx.id;
    let input = riding::rider_input_of(cx.world, &*cx.players, id);
    if let Some(data) = boat_mut(cx.world, id) {
        data.input_left = input.left;
        data.input_right = input.right;
        data.input_up = input.forward;
        data.input_down = input.backward;
    }
}

/// `AbstractBoat.tick`'s fluid interaction, base tick and float: the paddles cleared without a player
/// first passenger, the water push, then [`float_boat`].
pub(crate) fn fluid_base_tick_and_float(cx: &mut VehicleCtx<'_>) -> bool {
    let id = cx.id;
    let player_controls = riding::controlling_player(cx.world, &*cx.players, id).is_some();
    if !player_controls {
        let changed = boat_mut(cx.world, id).is_some_and(|data| {
            let changed = data.paddle_left || data.paddle_right;
            data.paddle_left = false;
            data.paddle_right = false;
            changed
        });
        if changed && let Some(entity) = cx.world.context().entities.get_mut(id) {
            entity.base.needs_sync = true;
        }
    }
    // `Entity.baseTick`'s fluid interaction: the water push, "in water" and the fall reset;
    // then the rest of it.
    let heights = crate::entity::physics::fluid::update_fluid_state(
        cx.world,
        crate::entity::EntityRef::Stored(id),
    );
    if !base_tick(cx.world, id, heights.in_lava) {
        return false;
    }
    float_boat(cx.world, id, player_controls);
    true
}

/// The rest of `Entity.baseTick` for a boat (`AbstractBoat.tick` calls `super.tick`; a
/// minecart does not): fire damage and fire ticks, the void, the on-fire flag. Whether the
/// boat is still there.
fn base_tick(world: &mut dyn BlockWorld, id: i32, in_lava: bool) -> bool {
    inside::base_tick_stored(world, id, in_lava);
    let Some(entity) = world.context().entities.get_mut(id) else {
        return false;
    };
    let burning = entity.base.remaining_fire_ticks > 0 || super::tick::shows_fire(&entity.base);
    if burning && let crate::entity::EntityKind::Vehicle(vehicle) = &mut entity.kind {
        vehicle.wobbled = true;
    }
    true
}

/// `AbstractBoat.tick`'s `move(MoverType.SELF, motion)` and the block contact pass.
pub(crate) fn move_step(cx: &mut VehicleCtx<'_>) {
    move_boat(cx.world, cx.id);
}

/// `tickBubbleColumn()`: the bubble time of a column the boat sits on top of (nothing above
/// it), and its end: eject downwards or boost upwards.
pub(crate) fn bubble_step(cx: &mut VehicleCtx<'_>) {
    let id = cx.id;
    let Some(mut data) = boat(cx.world, id).cloned() else {
        return;
    };
    let Some(aabb) = cx
        .world
        .context_ref()
        .entities
        .get(id)
        .map(crate::entity::Entity::bounding_box)
    else {
        return;
    };
    // `BubbleColumnBlock.entityInside` with nothing above: `onAboveBubbleColumn`.
    let mut columns = 0_u32;
    for pos in inside::between_closed(&aabb) {
        let state = cx.world.state(pos);
        if state::name(state) != "minecraft:bubble_column" {
            continue;
        }
        let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
        let above_state = cx.world.state(above);
        if !shapes::default_collision_shape(above_state).is_empty()
            || !fluid_state(above_state).is_empty()
        {
            continue;
        }
        columns += 1;
        data.is_above_bubble_column = true;
        data.bubble_column_direction_is_down = state::get_bool(state, "drag");
        if data.bubble_time == 0 {
            data.bubble_time = BUBBLE_TIME;
        }
    }
    if !matches!(
        data.status,
        Some(BoatStatus::UnderWater | BoatStatus::UnderFlowingWater)
    ) {
        // Both block effect passes of the tick reach each of these blocks.
        for _ in 0..columns * 2 {
            column_splash(cx);
        }
    }
    if !data.is_above_bubble_column {
        data.bubble_time = 0;
    }
    let mut finish = None;
    if data.bubble_time > 0 {
        data.bubble_time -= 1;
        let diff = BUBBLE_TIME - data.bubble_time - 1;
        if diff > 0 && data.bubble_time == 0 {
            data.bubble_time = 0;
            finish = Some(data.bubble_column_direction_is_down);
        }
        data.is_above_bubble_column = false;
    }
    if let Some(stored) = boat_mut(cx.world, id) {
        *stored = data;
    }
    let Some(down) = finish else {
        return;
    };
    if down {
        eject_passengers(cx.world, cx.players, id);
    }
    cx.world
        .context()
        .events
        .entities
        .push(crate::entity::events::EntityEvent::EntityEvent {
            id,
            event: if down { 71 } else { 72 },
        });
    if !down && let Some(base) = cx.world.context().entities.get_mut(id).map(|e| &mut e.base) {
        base.motion.y = 0.6;
    }
    if down && let Some(base) = cx.world.context().entities.get_mut(id).map(|e| &mut e.base) {
        base.motion.y += -0.7;
    }
}

/// The splash of `AbstractBoat.onAboveBubbleColumn`, one time in a hundred: the sound's
/// pitch and the particle's x and z are drawn (both are the client's to show), then `splash`
/// is posted at the boat, by the player steering it if there is one.
fn column_splash(cx: &mut VehicleCtx<'_>) {
    let id = cx.id;
    let random = &mut cx.world.context().entity_random;
    if random.next_int(100) != 0 {
        return;
    }
    for _ in 0..3 {
        random.next_float();
    }
    let Some(pos) = cx.world.context_ref().entities.get(id).map(|e| e.base.pos) else {
        return;
    };
    let mut context = GameEventContext::default();
    if let Some(rider) = riding::controlling_player(cx.world.as_dyn(), &*cx.players, id) {
        context = GameEventContext::of(EntityRef::Player(rider));
        if let Some(player) = cx.world.players().iter().find(|p| p.entity_id == rider) {
            context.source_flags.spectator = player.spectator;
            context.source_flags.stepping_carefully = player.sneaking;
        }
    }
    cx.world.post_game_event(GameEvent::SPLASH, pos, &context);
}

// =============================================================================================
// Paddles, push and boarding
// =============================================================================================

/// `PADDLE_SPEED`: radians a paddle sweeps per tick.
pub const PADDLE_SPEED: f32 = std::f32::consts::PI / 8.0;
/// `PADDLE_SOUND_TIME`: the quarter turn where a paddle sound plays.
pub const PADDLE_SOUND_TIME: f32 = std::f32::consts::PI / 4.0;
/// The head-yaw limit of a non-mob passenger (`AbstractBoat.clampRotation`'s 105).
pub const PASSENGER_HEAD_LIMIT: f32 = 105.0;

/// The paddle sound of the boat's medium (`AbstractBoat.getPaddleSound`): water, land, or
/// none in the air.
fn paddle_sound(status: Option<BoatStatus>) -> Option<&'static str> {
    match status {
        Some(BoatStatus::InWater | BoatStatus::UnderWater | BoatStatus::UnderFlowingWater) => {
            Some("minecraft:entity.boat.paddle_water")
        }
        Some(BoatStatus::OnLand) => Some("minecraft:entity.boat.paddle_land"),
        _ => None,
    }
}

/// `AbstractBoat.tick`'s paddle loop: each paddling side sweeps `PADDLE_SPEED` a tick, and
/// when it crosses the quarter turn it plays its sound at the side of the boat (pitch
/// `0.8 + 0.4 × E.nextFloat()`); an idle side resets its phase. `getPaddleState` also needs a
/// controlling passenger, so a boat ridden by a mob is silent.
pub(crate) fn paddle_step(cx: &mut VehicleCtx<'_>) {
    let id = cx.id;
    let controlling = riding::controlling_player(cx.world.as_dyn(), &*cx.players, id).is_some();
    let Some(mut data) = boat(cx.world, id).cloned() else {
        return;
    };
    let Some((pos, yaw, pitch, silent)) = cx
        .world
        .context_ref()
        .entities
        .get(id)
        .map(|e| (e.base.pos, e.base.yaw, e.base.pitch, e.base.silent))
    else {
        return;
    };
    let sound = paddle_sound(data.status);
    let view = crate::interaction::clip::view_vector(pitch, yaw);
    let mut played = Vec::new();
    for side in 0..2 {
        let active = if side == 0 {
            data.paddle_left
        } else {
            data.paddle_right
        } && controlling;
        if active {
            let phase = data.paddle_positions[side];
            let two_pi = std::f32::consts::TAU;
            if !silent
                && phase % two_pi <= PADDLE_SOUND_TIME
                && (phase + PADDLE_SPEED) % two_pi >= PADDLE_SOUND_TIME
                && let Some(sound) = sound
            {
                let (dx, dz) = if side == 1 {
                    (-view.z, view.x)
                } else {
                    (view.z, -view.x)
                };
                let pitch = 0.8 + 0.4 * cx.world.context().entity_random.next_float();
                played.push((sound, Vec3::new(pos.x + dx, pos.y, pos.z + dz), pitch));
            }
            data.paddle_positions[side] += PADDLE_SPEED;
        } else {
            data.paddle_positions[side] = 0.0;
        }
    }
    if let Some(stored) = boat_mut(cx.world, id) {
        *stored = data;
    }
    for (sound, pos, pitch) in played {
        let Some(sound) = plank_items::registry::id_of("minecraft:sound_event", sound) else {
            continue;
        };
        cx.world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::Sound {
                sound,
                source: crate::world::events::SoundSource::Neutral,
                pos,
                volume: 1.0,
                pitch,
                except: None,
            });
    }
}

/// `AbstractBoat.push(Entity)`: another boat is pushed only from above, everything else
/// from its level or above. `Entity.push` then moves both apart.
fn boat_pushes(target_min_y: f64, target_is_boat: bool, boat_box: &Aabb) -> bool {
    if target_is_boat {
        target_min_y < boat_box[4]
    } else {
        target_min_y <= boat_box[1]
    }
}

/// `Entity.isPushable` of a stored record: alive, and a vehicle or a mob (a mob on a
/// climbable block is not pushable, like the minecart's check).
fn stored_pushable(world: &dyn BlockWorld, entity: &crate::entity::Entity) -> bool {
    if !entity.base.is_alive() {
        return false;
    }
    match &entity.kind {
        crate::entity::EntityKind::Vehicle(_) => true,
        crate::entity::EntityKind::Mob(_) => {
            !crate::living::travel::on_climbable(world, entity.base.pos)
        }
        _ => false,
    }
}

/// `Entity.isVehicle`: something rides the stored entity `id`.
fn is_vehicle(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| !entity.base.passenger_ids.is_empty())
}

/// The boat's side of `Entity.push`: it moves by `-share` unless it carries someone.
fn push_self(world: &mut dyn BlockWorld, id: i32, share: Vec3) {
    if is_vehicle(world.as_dyn(), id) {
        return;
    }
    if let Some(boat) = world.context().entities.get_mut(id) {
        boat.base.motion.x -= share.x;
        boat.base.motion.z -= share.z;
        boat.base.needs_sync = true;
    }
}

/// `Entity.push` of the stored `target` by the boat `id`: both move apart, a vehicle with a
/// passenger on neither side.
fn push_stored(world: &mut dyn BlockWorld, id: i32, target: i32) {
    let Some(boat_pos) = world.context_ref().entities.get(id).map(|e| e.base.pos) else {
        return;
    };
    let Some(target_pos) = world.context_ref().entities.get(target).map(|e| e.base.pos) else {
        return;
    };
    let Some(share) = crate::living::tick::push_share(boat_pos, target_pos) else {
        return;
    };
    push_self(world, id, share);
    if !is_vehicle(world.as_dyn(), target)
        && let Some(target) = world.context().entities.get_mut(target)
    {
        target.base.motion.x += share.x;
        target.base.motion.z += share.z;
        target.base.needs_sync = true;
    }
}

/// `Entity.push` of the player `target` by the boat `id`: the player's motion changes
/// through the port (`hurtMarked`), the boat's own here.
fn push_player(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, target: i32) {
    let Some(boat_pos) = world.context_ref().entities.get(id).map(|e| e.base.pos) else {
        return;
    };
    let Some(player) = players.living(target) else {
        return;
    };
    let Some(share) = crate::living::tick::push_share(boat_pos, player.feet) else {
        return;
    };
    push_self(world, id, share);
    players.apply(
        world,
        target,
        crate::entity::players::PlayerChange::Push(share),
    );
}

/// `AbstractBoat.tick`'s entity pass: the pushable entities (players included, spectators
/// never) whose box meets the boat's box inflated by 0.2 sideways and −0.01 vertically are
/// pushed; on the server, while no player controls it, a living one boards instead when the
/// boat has room, it rides nothing, it fits and its type is not
/// `#cannot_be_pushed_onto_boats`. A passenger of the boat's own vehicle stack is skipped.
#[allow(
    clippy::too_many_lines,
    reason = "one vanilla tick method, kept in its order"
)]
pub(crate) fn push_and_board(cx: &mut VehicleCtx<'_>) {
    let id = cx.id;
    let Some(boat_box) = cx
        .world
        .context_ref()
        .entities
        .get(id)
        .map(crate::entity::Entity::bounding_box)
    else {
        return;
    };
    let area: Aabb = [
        boat_box[0] - 0.2,
        boat_box[1] + 0.01,
        boat_box[2] - 0.2,
        boat_box[3] + 0.2,
        boat_box[4] - 0.01,
        boat_box[5] + 0.2,
    ];
    // `EntitySelector.pushableBy`: not a spectator, pushable.
    let mut candidates = Vec::new();
    {
        let world = cx.world.as_dyn();
        let players = &*cx.players;
        world
            .context_ref()
            .entities
            .query_each(&area, |entry, record| match (entry, record) {
                (IndexEntry::Entity(other), Some(record)) if other != id => {
                    if !stored_pushable(world, record) {
                        return;
                    }
                    candidates.push(Candidate {
                        id: other,
                        player: false,
                        min_y: record.base.bounding_box()[1],
                        width: record.base.width,
                        rides: record.base.vehicle.is_some(),
                        living: matches!(record.kind, crate::entity::EntityKind::Mob(_)),
                        boat: matches!(&record.kind, crate::entity::EntityKind::Vehicle(v)
                            if matches!(v.kind, VehicleKind::Boat { .. })),
                        forbidden: crate::entity::mob::tick::type_tagged(
                            record.base.type_id,
                            "minecraft:cannot_be_pushed_onto_boats",
                        ),
                    });
                }
                (IndexEntry::Player(player), _) => {
                    let Some(living) = players.living(player) else {
                        return;
                    };
                    if !living.alive || living.spectator {
                        return;
                    }
                    #[allow(clippy::cast_possible_truncation, reason = "a player's box")]
                    let width = (living.bounding_box[3] - living.bounding_box[0]) as f32;
                    candidates.push(Candidate {
                        id: player,
                        player: true,
                        min_y: living.bounding_box[1],
                        width,
                        rides: players.vehicle(player).is_some(),
                        living: true,
                        boat: false,
                        forbidden: false,
                    });
                }
                _ => {}
            });
    }
    let own_root = crate::entity::mount::root_vehicle(cx.world.as_dyn(), &*cx.players, id);
    let add_new_passengers =
        riding::controlling_player(cx.world.as_dyn(), &*cx.players, id).is_none();
    for candidate in candidates {
        if crate::entity::mount::root_vehicle(cx.world.as_dyn(), &*cx.players, candidate.id)
            == own_root
        {
            continue;
        }
        // `if (!entity.hasPassenger(this))`: a stored entity carrying the boat is skipped.
        if !candidate.player
            && cx
                .world
                .context_ref()
                .entities
                .get(candidate.id)
                .is_some_and(|e| e.base.passenger_ids.contains(&id))
        {
            continue;
        }
        // `minecraft:cannot_be_pushed_onto_boats` lists the player: a player never boards by push.
        if add_new_passengers
            && candidate.living
            && !candidate.rides
            && !candidate.player
            && !candidate.forbidden
            && has_enough_space_for(cx.world.as_dyn(), id, candidate.width)
        {
            let mounted = if candidate.player {
                crate::entity::mount::mount_player(cx.world, &mut *cx.players, candidate.id, id)
            } else {
                crate::entity::mount::mount(cx.world, candidate.id, id)
            };
            if mounted {
                continue;
            }
        }
        if !boat_pushes(candidate.min_y, candidate.boat, &boat_box) {
            continue;
        }
        if candidate.player {
            push_player(cx.world, &mut *cx.players, id, candidate.id);
        } else {
            push_stored(cx.world, id, candidate.id);
        }
    }
}

/// One pushable entity next to the boat.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the candidate"
)]
struct Candidate {
    /// The entity id.
    id: i32,
    /// A player proxy in the store (its side of the push is the port's).
    player: bool,
    /// The box's bottom.
    min_y: f64,
    /// The box width.
    width: f32,
    /// Whether it already rides something.
    rides: bool,
    /// Whether it is a living entity (only they board).
    living: bool,
    /// Whether it is a boat (the push rule of another boat).
    boat: bool,
    /// Whether its type is `#cannot_be_pushed_onto_boats`.
    forbidden: bool,
}

// =============================================================================================
// Removal
// =============================================================================================

/// `AbstractChestBoat.remove`'s contents drop: `Containers.dropContents` scatters every
/// container slot at the boat's position with the level random (three draws per slot, empty
/// ones included). A pending loot table is rolled first, with no player.
pub fn on_remove(world: &mut dyn BlockWorld, id: i32) {
    crate::loot::container::unpack_vehicle(world, id, None);
    let Some((pos, container)) = world.context_ref().entities.get(id).and_then(|entity| {
        let crate::entity::EntityKind::Vehicle(vehicle) = &entity.kind else {
            return None;
        };
        let VehicleData::Boat(data) = &vehicle.data else {
            return None;
        };
        Some((entity.base.block_pos(), data.container.clone()))
    }) else {
        return;
    };
    let Some(container) = container else {
        return;
    };
    let slots = container.slots(27);
    let mut events = Vec::new();
    for slot in slots {
        let stack = slot
            .stack()
            .cloned()
            .unwrap_or(plank_items::ItemStack::EMPTY);
        crate::loot::drops::scatter(&mut world.context().random, &mut events, pos, stack);
    }
    let outbox = &mut world.context().events;
    for event in events {
        outbox.push(event);
    }
}

/// `ejectPassengers()`: every rider stops riding.
fn eject_passengers(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let riders = world
        .context_ref()
        .entities
        .get(id)
        .map_or_else(Vec::new, |e| e.base.passenger_ids.clone());
    for rider in riders {
        if players.living(rider).is_some() {
            crate::entity::mount::dismount_player(world, players, rider);
        } else {
            crate::entity::mount::dismount(world, rider);
        }
    }
}

/// The boat's `move(MoverType.SELF, motion)` with its fall-distance override and the block
/// contact pass.
fn move_boat(world: &mut dyn BlockWorld, id: i32) {
    let Some((motion, fall_before, no_gravity)) = world
        .context_ref()
        .entities
        .get(id)
        .map(|e| (e.base.motion, e.base.fall_distance, e.base.no_gravity))
    else {
        return;
    };
    let mut state = world
        .context()
        .entities
        .get_mut(id)
        .map_or_else(movement::MoveState::default, |e| {
            std::mem::take(&mut e.base.physics)
        });
    let in_water = state.in_water;
    let in_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    // The boat's own `checkFallDamage` replaces the generic one: no block `fallOn`. The
    // move starts from a zero fall distance (the boat's value is written after it). 26.4
    // runs that step in the block effects pass over the recorded movements.
    if !in_26_4 {
        state.in_water = true;
        if let Some(entity) = world.context().entities.get_mut(id) {
            entity.base.fall_distance = 0.0;
        }
    }
    let facts = move_facts(no_gravity);
    let outcome = move_with(world, id, &mut state, &facts, MoverType::SelfMove, motion);
    state.in_water = in_water;
    let Some((pos, on_ground, riding)) = world.context_ref().entities.get(id).map(|e| {
        (
            e.base.pos,
            e.base.on_ground,
            !e.base.passenger_ids.is_empty(),
        )
    }) else {
        return;
    };
    let below = BlockPos::new(floor(pos.x), floor(pos.y) - 1, floor(pos.z));
    let below_is_water = fluid_at(world.as_dyn(), below).is_water();
    // `checkFallDamage(movement.y, onGround, ...)` of the boat (26.3; in 26.4 the effects
    // pass does it, with the boat's rule and the fall multiplier).
    let ya = outcome.movement.y;
    let mut fall = fall_before;
    if !in_26_4 {
        if riding {
            // A passenger's boat does not accumulate the fall.
        } else if on_ground {
            fall = 0.0;
        } else if !below_is_water && ya < 0.0 {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "vanilla subtracts the movement as a float"
            )]
            let fallen = ya as f32;
            fall -= f64::from(fallen);
        }
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.physics = state;
        if !in_26_4 {
            entity.base.fall_distance = fall;
        }
        if let crate::entity::EntityKind::Vehicle(vehicle) = &mut entity.kind
            && let VehicleData::Boat(data) = &mut vehicle.data
        {
            data.last_yd = motion.y;
        }
    }
    let movements = world
        .context()
        .entities
        .get_mut(id)
        .map_or_else(Vec::new, |entity| {
            let (old, pos) = (entity.base.old_pos, entity.base.pos);
            entity.base.physics.take_movements(old, pos)
        });
    // Paper runs `applyEffectsFromBlocks` twice per tick, over the same movements; the
    // second call does not accumulate the fall distance.
    for accumulate in [true, false] {
        inside::apply_effects_from_movements(
            world,
            crate::entity::EntityRef::Stored(id),
            &movements,
            accumulate,
        );
    }
}

#[cfg(test)]
mod replay;
#[cfg(test)]
mod tests;
