//! Boat physics (M11d BT): `AbstractBoat`'s status machine, buoyancy, steering and move,
//! ported from the vanilla source in Plank's own words.
//!
//! # The tick
//!
//! 1. The status is recomputed (`getStatus`): the water at the box top (+0.001) decides
//!    [`BoatStatus::UnderFlowingWater`] (a non-source block) or
//!    [`BoatStatus::UnderWater`]; else any water top above the box bottom is
//!    [`BoatStatus::InWater`]; else the ground friction decides `OnLand` (above zero) or
//!    `InAir`.
//! 2. Under water the out-of-control counter grows and ejects the passengers at 60.
//! 3. The rider's input (the controlling player) fills the four keys; a boat whose first
//!    passenger is not a player has its paddles cleared.
//! 4. [`float_boat`] applies the gravity, the friction and the buoyancy of the medium.
//! 5. [`control_boat`] turns and accelerates from the input.
//! 6. The motion is moved through `Entity.move` ([`crate::entity::physics::movement`]) and the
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
//! The entity push and the automatic boarding of animals, the paddle sounds, the bubble
//! column hook from the block contact pass, the chest boat menu and the item placement are
//! later BT slices.

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::record::{BoatData, BoatStatus, VehicleData, VehicleKind};
use super::tick::VehicleCtx;
use crate::blocks::families::state;
use crate::entity::physics::movement::{self, MoveFacts, MoverType, move_with};
use crate::entity::physics::{collide, inside, shapes, support};
use crate::entity::players::PlayerPort;
use crate::entity::{riding, types};
use crate::fluids::state::{fluid_at, fluid_state};
use crate::world::BlockWorld;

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
    Some(Vec3::new(0.0, f64::from(height / 3.0), f64::from(offset)))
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
    let sin = crate::entity::item::mth_sin(-radians);
    let cos = crate::entity::item::mth_cos(radians);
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
    }
}

// =============================================================================================
// The tick
// =============================================================================================

/// The family tick of a boat, run by [`super::tick::tick`] after the hurt and damage decay.
pub fn tick(cx: &mut VehicleCtx<'_>) {
    status_step(cx);
    read_rider_input(cx);
    fluid_and_float(cx);
    control_boat(cx.world, cx.id);
    move_step(cx);
    bubble_step(cx);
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

/// `AbstractBoat.tick`'s fluid interaction and float: the paddles cleared without a player
/// first passenger, the water push, then [`float_boat`].
pub(crate) fn fluid_and_float(cx: &mut VehicleCtx<'_>) {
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
    // `Entity.baseTick`'s fluid interaction: the water push, "in water" and the fall reset.
    crate::entity::physics::fluid::update_fluid_state(
        cx.world,
        crate::entity::EntityRef::Stored(id),
    );
    float_boat(cx.world, id, player_controls);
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
        data.is_above_bubble_column = true;
        data.bubble_column_direction_is_down = state::get_bool(state, "drag");
        if data.bubble_time == 0 {
            data.bubble_time = BUBBLE_TIME;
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
    // The boat's own `checkFallDamage` replaces the generic one: no block `fallOn`. The
    // move starts from a zero fall distance (the boat's value is written after it).
    state.in_water = true;
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.fall_distance = 0.0;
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
    // `checkFallDamage(movement.y, onGround, ...)` of the boat.
    let ya = outcome.movement.y;
    let mut fall = fall_before;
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
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.physics = state;
        entity.base.fall_distance = fall;
        if let crate::entity::EntityKind::Vehicle(vehicle) = &mut entity.kind
            && let VehicleData::Boat(data) = &mut vehicle.data
        {
            data.last_yd = motion.y;
        }
    }
    // Paper runs `applyEffectsFromBlocks` twice per tick, over the same movements.
    let movements = world
        .context()
        .entities
        .get_mut(id)
        .map_or_else(Vec::new, |entity| {
            let (old, pos) = (entity.base.old_pos, entity.base.pos);
            entity.base.physics.take_movements(old, pos)
        });
    for _ in 0..2 {
        inside::apply_effects_from_movements(
            world,
            crate::entity::EntityRef::Stored(id),
            &movements,
        );
    }
}

#[cfg(test)]
mod replay;
#[cfg(test)]
mod tests;
