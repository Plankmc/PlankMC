//! The classic minecart behaviour (M11d MC): `OldMinecartBehavior`, the old movement on
//! rails, off-rail drag, the powered/activator rail effects, pushing and the rider weight.
//!
//! The default of 26.3 is the old behaviour (the experimental improved movement is a
//! documented difference, D2). Per tick: gravity (`apply_gravity`), the rail cell under the
//! cart (`getCurrentBlockPosOrRailBelow`), then the on-rail movement (`move_along_track`) or
//! the off-rail one (`come_off_track`); on an activator rail the cart is activated; then the
//! block contact pass at the cart's position, the yaw and flip update and the push/pickup of
//! nearby entities.
//!
//! The movement on a rail projects the motion on the shape's exit axis, snaps the cart onto
//! the rail line, moves it by the clamped motion with the cart's own collision context (a
//! plain entity context: the minecart collision context is only for the experimental
//! behaviour), slows it down, follows the slope's y and boosts or brakes on powered rails.
//!
//! Constants are vanilla's: max speed 0.4 (0.2 in water), rider slowdown 0.997 against 0.96,
//! rider move scale 0.75, air drag 0.95, gravity 0.04 (0.005 in water), slope slide 0.0078125
//! (x0.2 in water), powered boost 0.06.

use plank_types::{BlockPos, Vec3};

use super::rail;
use super::record::MinecartKind;
use super::tick::VehicleCtx;
use crate::blocks;
use crate::blocks::families::state::get_bool;
use crate::entity::physics::inside;
use crate::entity::physics::movement::{MoveFacts, MovementEmissionFacts, MoverType, move_with};
use crate::entity::physics::support;
use crate::entity::players::PlayerPort;
use crate::entity::{EntityBase, EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::fluids::state::fluid_at;
use crate::living::travel::move_relative;
use crate::rail::state::{RailShape, shape};
use crate::world::{BlockWorld, relative};

#[cfg(test)]
mod tests;

/// `MAX_SPEED_ON_LAND` / `ABSOLUTE_MAX_SPEED` (`getMaxSpeed` outside water).
pub const MAX_SPEED_ON_LAND: f64 = 0.4;
/// `MAX_SPEED_IN_WATER`.
pub const MAX_SPEED_IN_WATER: f64 = 0.2;
/// The slope push per tick (`slideSpeed`).
pub const SLIDE_SPEED: f64 = 0.007_812_5;
/// The powered-rail boost along the motion (`0.06`).
pub const POWERED_BOOST: f64 = 0.06;
/// `getSlowdownFactor` with a rider (`AbstractMinecart.applyNaturalSlowdown`).
pub const SLOWDOWN_WITH_RIDER: f64 = 0.997;
/// `getSlowdownFactor` empty.
pub const SLOWDOWN_EMPTY: f64 = 0.96;
/// The rider move scale (`isVehicle() ? 0.75 : 1.0`).
pub const RIDER_MOVE_SCALE: f64 = 0.75;
/// `AbstractMinecart.getAirDrag`.
pub fn air_drag() -> f64 {
    f64::from(0.95_f32)
}

/// The gravity of a minecart (`getDefaultGravity`): `0.04`, `0.005` in water.
pub fn gravity(in_water: bool) -> f64 {
    if in_water { 0.005 } else { 0.04 }
}

/// The kind's tick hook (`OldMinecartBehavior.tick`).
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla stores the yaw as a float"
)]
pub fn tick_kind(cx: &mut VehicleCtx<'_>) {
    let world: &mut dyn BlockWorld = &mut *cx.world;
    let id = cx.id;
    if !matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Vehicle(_))
    ) {
        return;
    }
    // `AbstractMinecart.tick`: `checkBelowWorld` discards a cart that fell out of the level.
    if position(world, id).y < f64::from(world.min_y() - 64) {
        remove_entity(world, id, RemovalReason::Discarded);
        return;
    }
    let intent = rider_intent(world, cx.players, id);
    // Gravity first, then the rail cell under the cart decides how it travels: along
    // the track (an activator rail there also switches the cart on) or off it.
    apply_gravity(world, id);
    let cart_pos = position(world, id);
    let track_cell = rail::current_block_pos_or_rail_below(world.as_dyn(), cart_pos);
    let rail_state = world.state(track_cell);
    let on_track = blocks::is_rail(rail_state);
    set_on_rails(world, id, on_track);
    if on_track {
        move_along_track(world, id, track_cell, rail_state, intent);
        if is_activator_rail(rail_state) {
            activate_minecart(world, id, track_cell, get_bool(rail_state, "powered"));
        }
    } else {
        come_off_track(world, id);
    }
    // Block contact at the cart, then the pitch is flattened before the facing is
    // worked out from how far the cart travelled this tick.
    apply_effects_from_blocks(world, id);
    set_pitch(world, id, 0.0);
    let previous_pos = old_pos(world, id);
    let current_pos = position(world, id);
    let backtrack_x = previous_pos.x - current_pos.x;
    let backtrack_z = previous_pos.z - current_pos.z;
    if backtrack_x * backtrack_x + backtrack_z * backtrack_z > 0.001 {
        let mut heading = (crate::util::mth::atan2(backtrack_z, backtrack_x) * 180.0
            / std::f64::consts::PI) as f32;
        if flipped(world, id) {
            heading += 180.0;
        }
        set_yaw(world, id, heading);
    }
    // A near-half-turn in one tick flips the cart around and toggles its flipped
    // marking. Both angles are then wrapped into a turn, pitch first.
    let spin = wrap_degrees(yaw(world, id) - old_yaw(world, id));
    if spin < -170.0 || spin >= 170.0 {
        let spun_yaw = yaw(world, id) + 180.0;
        set_yaw(world, id, spun_yaw);
        let was_flipped = flipped(world, id);
        set_flipped(world, id, !was_flipped);
    }
    let wrapped_pitch = pitch(world, id) % 360.0;
    set_pitch(world, id, wrapped_pitch);
    let wrapped_yaw = yaw(world, id) % 360.0;
    set_yaw(world, id, wrapped_yaw);
    // Pushing and picking up come before the cart kind's own tick hook: a furnace
    // burns its fuel, a TNT cart runs its fuse, a hopper pulls, a spawner spawns.
    push_and_pickup_entities(world, id);
    match kind_of(world, id) {
        Some(MinecartKind::Furnace) => super::furnace_minecart::tick(world, id),
        Some(MinecartKind::Tnt) => super::tnt_minecart::tick(world, id),
        Some(MinecartKind::Hopper) => super::hopper_minecart::tick(world, id),
        Some(MinecartKind::Spawner) => super::spawner_minecart::tick(world, id),
        _ => {}
    }
}

/// `Entity.applyGravity` of a minecart: `motion.y -= gravity` unless `NoGravity`.
fn apply_gravity(world: &mut dyn BlockWorld, id: i32) {
    if no_gravity(world, id) {
        return;
    }
    let g = gravity(in_water(world, id));
    let m = motion(world, id);
    set_motion(world, id, Vec3::new(m.x, m.y - g, m.z));
}

/// `AbstractMinecart.tick`'s `moveAlongTrack`; see the module documentation.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "vanilla's `OldMinecartBehavior.moveAlongTrack`, step by step"
)]
fn move_along_track(world: &mut dyn BlockWorld, id: i32, pos: BlockPos, state: u16, intent: Vec3) {
    reset_fall_distance(world, id);
    let start = position(world, id);
    let mut x = start.x;
    let z = start.z;
    let old_pos = rail::get_pos(world.as_dyn(), start);
    let mut y = f64::from(pos.y);
    let (mut power_track, mut halt_track) = (false, false);
    if is_powered_rail(state) {
        power_track = get_bool(state, "powered");
        halt_track = !power_track;
    }
    let mut slide_speed = SLIDE_SPEED;
    if in_water(world, id) {
        slide_speed *= 0.2;
    }
    let mut movement = motion(world, id);
    let rail_shape = shape(state);
    match rail_shape {
        RailShape::AscendingEast => {
            set_motion(world, id, add(movement, Vec3::new(-slide_speed, 0.0, 0.0)));
            y += 1.0;
        }
        RailShape::AscendingWest => {
            set_motion(world, id, add(movement, Vec3::new(slide_speed, 0.0, 0.0)));
            y += 1.0;
        }
        RailShape::AscendingNorth => {
            set_motion(world, id, add(movement, Vec3::new(0.0, 0.0, slide_speed)));
            y += 1.0;
        }
        RailShape::AscendingSouth => {
            set_motion(world, id, add(movement, Vec3::new(0.0, 0.0, -slide_speed)));
            y += 1.0;
        }
        _ => {}
    }
    movement = motion(world, id);
    let (exit0, exit1) = rail::exits(rail_shape);
    let mut x_d = f64::from(exit1.0 - exit0.0);
    let mut z_d = f64::from(exit1.2 - exit0.2);
    let length = (x_d * x_d + z_d * z_d).sqrt();
    let flip = movement.x * x_d + movement.z * z_d;
    if flip < 0.0 {
        x_d = -x_d;
        z_d = -z_d;
    }
    let pow = horizontal_distance(movement).min(2.0);
    let movement = Vec3::new(pow * x_d / length, movement.y, pow * z_d / length);
    set_motion(world, id, movement);
    // A pushed cart is not halted in the same tick.
    if push_by_rider(world, id, intent) {
        halt_track = false;
    }
    if halt_track {
        let speed_length = horizontal_distance(motion(world, id));
        if speed_length < 0.03 {
            set_motion(world, id, Vec3::ZERO);
        } else {
            let m = motion(world, id);
            set_motion(world, id, Vec3::new(m.x * 0.5, m.y * 0.0, m.z * 0.5));
        }
    }
    let x0 = f64::from(pos.x) + 0.5 + f64::from(exit0.0) * 0.5;
    let z0 = f64::from(pos.z) + 0.5 + f64::from(exit0.2) * 0.5;
    let x1 = f64::from(pos.x) + 0.5 + f64::from(exit1.0) * 0.5;
    let z1 = f64::from(pos.z) + 0.5 + f64::from(exit1.2) * 0.5;
    x_d = x1 - x0;
    z_d = z1 - z0;
    let progress = if x_d == 0.0 {
        z - f64::from(pos.z)
    } else if z_d == 0.0 {
        x - f64::from(pos.x)
    } else {
        ((x - x0) * x_d + (z - z0) * z_d) * 2.0
    };
    x = x0 + x_d * progress;
    let z = z0 + z_d * progress;
    set_pos(world, id, Vec3::new(x, y, z));
    let scale = if is_vehicle(world, id) {
        RIDER_MOVE_SCALE
    } else {
        1.0
    };
    let max_speed = max_speed(world, id);
    let movement = motion(world, id);
    move_minecart(
        world,
        id,
        Vec3::new(
            (scale * movement.x).clamp(-max_speed, max_speed),
            0.0,
            (scale * movement.z).clamp(-max_speed, max_speed),
        ),
    );
    let now = position(world, id);
    if exit0.1 != 0
        && rail::floor(now.x) - pos.x == exit0.0
        && rail::floor(now.z) - pos.z == exit0.2
    {
        set_pos(
            world,
            id,
            Vec3::new(now.x, now.y + f64::from(exit0.1), now.z),
        );
    } else if exit1.1 != 0
        && rail::floor(now.x) - pos.x == exit1.0
        && rail::floor(now.z) - pos.z == exit1.2
    {
        set_pos(
            world,
            id,
            Vec3::new(now.x, now.y + f64::from(exit1.1), now.z),
        );
    }
    let current = motion(world, id);
    let slowed = apply_natural_slowdown(world, id, current);
    set_motion(world, id, slowed);
    let new_pos = rail::get_pos(world.as_dyn(), position(world, id));
    if let (Some(new_pos), Some(old_pos)) = (new_pos, old_pos) {
        let speed = (old_pos.y - new_pos.y) * 0.05;
        let m = motion(world, id);
        let other_pow = horizontal_distance(m);
        if other_pow > 0.0 {
            let factor = (other_pow + speed) / other_pow;
            set_motion(world, id, Vec3::new(m.x * factor, m.y, m.z * factor));
        }
        let p = position(world, id);
        set_pos(world, id, Vec3::new(p.x, new_pos.y, p.z));
    }
    let p = position(world, id);
    let xn = rail::floor(p.x);
    let zn = rail::floor(p.z);
    if xn != pos.x || zn != pos.z {
        let m = motion(world, id);
        let other_pow = horizontal_distance(m);
        set_motion(
            world,
            id,
            Vec3::new(
                other_pow * f64::from(xn - pos.x),
                m.y,
                other_pow * f64::from(zn - pos.z),
            ),
        );
    }
    if power_track {
        let m = motion(world, id);
        let speed_length = horizontal_distance(m);
        if speed_length > 0.01 {
            set_motion(
                world,
                id,
                add(
                    m,
                    Vec3::new(
                        m.x / speed_length * POWERED_BOOST,
                        0.0,
                        m.z / speed_length * POWERED_BOOST,
                    ),
                ),
            );
        } else {
            let dm = motion(world, id);
            let mut dx = dm.x;
            let mut dz = dm.z;
            let direction = |cell: BlockPos| {
                world
                    .behaviour()
                    .is_conductor(world.as_dyn(), world.state(cell), cell)
            };
            if rail_shape == RailShape::EastWest {
                if direction(relative(pos, crate::world::Direction::West)) {
                    dx = 0.02;
                } else if direction(relative(pos, crate::world::Direction::East)) {
                    dx = -0.02;
                }
            } else {
                if rail_shape != RailShape::NorthSouth {
                    return;
                }
                if direction(relative(pos, crate::world::Direction::North)) {
                    dz = 0.02;
                } else if direction(relative(pos, crate::world::Direction::South)) {
                    dz = -0.02;
                }
            }
            set_motion(world, id, Vec3::new(dx, dm.y, dz));
        }
    }
}

/// `ServerPlayer.getLastClientMoveIntent` of the cart's first passenger: the direction of
/// the movement keys it holds, turned by its yaw; zero when that passenger is no player.
fn rider_intent(world: &dyn BlockWorld, players: &dyn PlayerPort, id: i32) -> Vec3 {
    let first = world
        .context_ref()
        .entities
        .get(id)
        .and_then(|e| e.base.passenger_ids.first().copied());
    let Some((rider, living)) = first.and_then(|p| Some((p, players.living(p)?))) else {
        return Vec3::ZERO;
    };
    let keys = players.ride_input(rider);
    let axis = |plus: bool, minus: bool| f64::from(i8::from(plus) - i8::from(minus));
    let input = Vec3::new(
        axis(keys.left, keys.right),
        0.0,
        axis(keys.forward, keys.backward),
    );
    move_relative(Vec3::ZERO, 1.0, input, living.yaw)
}

/// The rider's keys push a slow or standing cart by a thousandth of a block a tick
/// (`OldMinecartBehavior.moveAlongTrack`). Whether it did.
fn push_by_rider(world: &mut dyn BlockWorld, id: i32, intent: Vec3) -> bool {
    let m = motion(world, id);
    let pushes = intent != Vec3::ZERO && m.x * m.x + m.z * m.z < 0.01;
    if pushes {
        set_motion(
            world,
            id,
            add(m, Vec3::new(intent.x * 0.001, 0.0, intent.z * 0.001)),
        );
    }
    pushes
}

/// `AbstractMinecart.comeOffTrack`: clamp to the top speed, halve a rolling cart's
/// motion, travel by what is left, then let the air slow a falling cart.
fn come_off_track(world: &mut dyn BlockWorld, id: i32) {
    // The clamp comes first, every later step works on the clamped motion. Each
    // change below re-reads the motion it builds on, in x, y, z order.
    let speed_cap = max_speed(world, id);
    let travel_motion = motion(world, id);
    set_motion(
        world,
        id,
        Vec3::new(
            travel_motion.x.clamp(-speed_cap, speed_cap),
            travel_motion.y,
            travel_motion.z.clamp(-speed_cap, speed_cap),
        ),
    );
    if on_ground(world, id) {
        let rolling_motion = motion(world, id);
        set_motion(
            world,
            id,
            Vec3::new(
                rolling_motion.x * 0.5,
                rolling_motion.y * 0.5,
                rolling_motion.z * 0.5,
            ),
        );
    }
    let step_motion = motion(world, id);
    move_minecart(world, id, step_motion);
    // Standing after the move (re-read now, the move may have changed it): done.
    // Airborne: every component takes the air drag once.
    if on_ground(world, id) {
        return;
    }
    let drifting_motion = motion(world, id);
    let drag = air_drag();
    set_motion(
        world,
        id,
        Vec3::new(
            drifting_motion.x * drag,
            drifting_motion.y * drag,
            drifting_motion.z * drag,
        ),
    );
}

/// `AbstractMinecart.applyNaturalSlowdown`: the rider/empty factor on x and z, y zeroed, and
/// the water factor on top. A container cart overrides it ([`super::minecart_container`]).
fn apply_natural_slowdown(world: &mut dyn BlockWorld, id: i32, movement: Vec3) -> Vec3 {
    if matches!(
        kind_of(world, id),
        Some(MinecartKind::Chest | MinecartKind::Hopper)
    ) {
        return super::minecart_container::apply_natural_slowdown(world, id, movement);
    }
    // The furnace cart's override runs before the shared rule.
    let movement = if is_furnace(world, id) {
        super::furnace_minecart::apply_natural_slowdown(world, id, movement)
    } else {
        movement
    };
    let factor = if is_vehicle(world, id) {
        SLOWDOWN_WITH_RIDER
    } else {
        SLOWDOWN_EMPTY
    };
    // `multiply(factor, 0.0, factor)` keeps the sign of a negative y (`-0.0`).
    let mut out = Vec3::new(movement.x * factor, movement.y * 0.0, movement.z * factor);
    if in_water(world, id) {
        let water = f64::from(0.95_f32);
        out = Vec3::new(out.x * water, out.y * water, out.z * water);
    }
    out
}

/// `activateMinecart` of the cart: a rideable cart ejects its riders and is hurt by a
/// powered activator (`Minecart`), a TNT cart is primed (`MinecartTNT`).
fn activate_minecart(world: &mut dyn BlockWorld, id: i32, pos: BlockPos, powered: bool) {
    match kind_of(world, id) {
        Some(MinecartKind::Rideable) => activate_rideable(world, id, powered),
        Some(MinecartKind::Tnt) => super::tnt_minecart::activate(world, id, powered),
        Some(MinecartKind::Hopper) => super::hopper_minecart::activate(world, id, powered),
        Some(MinecartKind::CommandBlock) => {
            super::command_minecart::activate(world, id, powered);
        }
        _ => {}
    }
    let _ = pos;
}

/// `Minecart.activateMinecart`: a powered activator ejects the riders and hurts the cart.
fn activate_rideable(world: &mut dyn BlockWorld, id: i32, powered: bool) {
    if !powered {
        return;
    }
    eject_passengers(world, id);
    if hurt_time(world, id) == 0 {
        let dir = hurt_dir(world, id);
        set_hurt_dir(world, id, -dir);
        set_hurt_time(world, id, 10);
        set_damage(world, id, 50.0);
        // `markHurt`: the tracker sends the motion and the synched hurt values.
        if let Some(entity) = world.context().entities.get_mut(id) {
            entity.base.sync_velocity = true;
            entity.base.needs_sync = true;
        }
    }
}

/// `Entity.ejectPassengers`: every rider leaves the cart, the last first. A stored rider
/// is dismounted through [`crate::entity::mount::dismount`]; a player's release is queued
/// for the application ([`crate::entity::mount::RiderRelease`]), unless a hook cancels
/// the exit: it then stays aboard and the rail asks again on its next powered tick.
fn eject_passengers(world: &mut dyn BlockWorld, id: i32) {
    let riders = passengers(world, id);
    for rider in riders.iter().rev() {
        if world.context_ref().entities.get(*rider).is_some() {
            crate::entity::mount::dismount(world, *rider);
        } else {
            crate::entity::mount::eject_player_rider(world, id, *rider);
        }
    }
}

/// Creates the minecart of a minecart `stack` at `pos` with `motion`: [`spawn`], then the
/// stack's custom name (`EntityType.createDefaultStackConfig`'s name part; its entity data is
/// not applied).
pub fn spawn_from_stack(
    world: &mut dyn BlockWorld,
    kind: MinecartKind,
    pos: Vec3,
    motion: Vec3,
    stack: &plank_items::ItemStack,
) -> Option<i32> {
    let id = spawn(world, kind, pos, motion)?;
    if let Some(plank_items::components::ComponentValue::Text(name)) =
        stack.get(plank_items::ComponentType::CUSTOM_NAME)
        && let Ok(tag) = plank_items::components::text::text_to_nbt(name)
        && let Some(entity) = world.context().entities.get_mut(id)
    {
        entity.base.custom_name = Some(tag);
    }
    Some(id)
}

/// Creates a live minecart of `kind` at `pos` with `motion` (the materialised entity of a
/// minecart item or dispenser row), added to the store. Returns its entity id.
pub fn spawn(
    world: &mut dyn BlockWorld,
    kind: MinecartKind,
    pos: Vec3,
    motion: Vec3,
) -> Option<i32> {
    let name = match kind {
        MinecartKind::Rideable => "minecraft:minecart",
        MinecartKind::Chest => "minecraft:chest_minecart",
        MinecartKind::Furnace => "minecraft:furnace_minecart",
        MinecartKind::Hopper => "minecraft:hopper_minecart",
        MinecartKind::Tnt => "minecraft:tnt_minecart",
        MinecartKind::Spawner => "minecraft:spawner_minecart",
        MinecartKind::CommandBlock => "minecraft:command_block_minecart",
    };
    let info = plank_data::entities::entity_type_named(name)?;
    let type_id = plank_data::entities::entity_type_id(name)?;
    let id = world.context().entity_ids.next();
    let uuid = crate::util::uuid::insecure_uuid(&mut world.context().entity_random);
    let mut base = EntityBase::new(id, uuid, i32::from(type_id), pos, info.width, info.height);
    base.motion = motion;
    base.old_pos = pos;
    // A container kind always has its container (empty until something is put in it).
    let mut data = super::record::MinecartData::default();
    if kind.container_size().is_some() {
        data.container = Some(super::record::ContainerData::default());
    }
    // A command cart starts with its `BaseCommandBlock` defaults in its compound (the
    // keys its save always writes).
    let raw = if kind == MinecartKind::CommandBlock {
        super::command_minecart::fresh_raw()
    } else {
        plank_nbt::Compound::new()
    };
    let vehicle = super::record::Vehicle {
        kind: super::record::VehicleKind::Minecart(kind),
        damage: 0.0,
        hurt_time: 0,
        hurt_dir: 1,
        data: super::record::VehicleData::Minecart(data),
        leash: None,
        // The baseline compound carries the type id (as a boat spawn stamps it):
        // the vehicle codec writes the common keys back over this baseline. A command
        // cart's baseline also holds its `BaseCommandBlock` defaults.
        raw: raw.with("id", name),
    };
    Some(crate::entity::add_fresh_entity(
        world,
        crate::entity::Entity {
            base,
            kind: EntityKind::Vehicle(vehicle),
        },
    ))
}

/// `OldMinecartBehavior.pushAndPickupEntities`: a rideable cart moving fast picks up pushable
/// entities (except players, iron golems, minecarts and when it already carries one), and
/// everything else is pushed; a slow cart pushes other minecarts.
fn push_and_pickup_entities(world: &mut dyn BlockWorld, id: i32) {
    let Some(base) = cart_base(world, id) else {
        return;
    };
    let inflate = f64::from(0.2_f32);
    let mut hitbox = base.bounding_box();
    hitbox[0] -= inflate;
    hitbox[2] -= inflate;
    hitbox[3] += inflate;
    hitbox[5] += inflate;
    let rideable = is_rideable(world, id);
    let speed_sqr = horizontal_distance_sqr(motion(world, id));
    if rideable && speed_sqr >= 0.01 {
        // `getEntities(cart, hitbox, pushableBy(cart))`: stored records and player proxies
        // in query order; a player is pushed, never mounted.
        let entries = world
            .context_ref()
            .entities
            .query(&hitbox, |entry| entry.id() != id);
        for entry in entries {
            match entry {
                crate::entity::index::IndexEntry::Player(other) => {
                    push_player(world, other, id);
                }
                crate::entity::index::IndexEntry::Entity(other) => {
                    let Some(entity) = world.context_ref().entities.get(other) else {
                        continue;
                    };
                    if !is_pushable(entity) {
                        continue;
                    }
                    let is_minecart = matches!(entity.kind, EntityKind::Vehicle(_));
                    let is_player = is_player_type(entity.base.type_id);
                    let is_golem = is_type(entity.base.type_id, "minecraft:iron_golem");
                    let is_passenger = entity.base.vehicle.is_some();
                    if !is_player
                        && !is_golem
                        && !is_minecart
                        && !is_vehicle(world, id)
                        && !is_passenger
                    {
                        let _ = crate::entity::mount::mount(world, other, id);
                    } else {
                        push_entity(world, other, id);
                    }
                }
            }
        }
    } else {
        let found: Vec<i32> = world
            .context_ref()
            .entities
            .entities_in(&hitbox, |e| e.base.id != id && is_pushable(e));
        for other in found {
            if !has_passenger(world, id, other) && is_minecart(world, other) {
                push_entity(world, other, id);
            }
        }
    }
}

/// `player.push(cart)` for the player proxy `player`, from `Entity.push(Entity)` and
/// `EntitySelector.pushableBy` (no spectator; a passenger of the cart's own stack is
/// spared): the player's share of the mutual push goes to the outbox, and a cart nobody rides
/// takes its own (`entity_push`'s rule).
fn push_player(world: &mut dyn BlockWorld, player: i32, cart: i32) {
    let Some((feet, vehicle, spectator)) = world
        .players()
        .iter()
        .find(|p| p.entity_id == player)
        .map(|p| (p.feet, p.vehicle, p.spectator))
    else {
        return;
    };
    if spectator || vehicle.is_some_and(|v| root_of(world, v) == root_of(world, cart)) {
        return;
    }
    if let Some((push, cart_push)) = push_pair(feet, position(world, cart)) {
        if !is_vehicle(world, cart) {
            push_motion(world, cart, cart_push.x, cart_push.y, cart_push.z);
        }
        world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::PlayerPush {
                target: player,
                motion: push,
            });
    }
}

/// The two pushes of `Entity.push(Entity)` between `this_pos` and `other_pos`: each
/// entity away from the other along the larger horizontal difference.
fn push_pair(this_pos: Vec3, other_pos: Vec3) -> Option<(Vec3, Vec3)> {
    let mut xa = other_pos.x - this_pos.x;
    let mut za = other_pos.z - this_pos.z;
    let mut dd = xa.abs().max(za.abs());
    if dd < f64::from(0.01_f32) {
        return None;
    }
    dd = dd.sqrt();
    xa /= dd;
    za /= dd;
    let mut pow = 1.0 / dd;
    if pow > 1.0 {
        pow = 1.0;
    }
    xa *= pow;
    za *= pow;
    xa *= f64::from(0.05_f32);
    za *= f64::from(0.05_f32);
    Some((Vec3::new(-xa, 0.0, -za), Vec3::new(xa, 0.0, za)))
}

/// `AbstractMinecart.push(Entity)` of the stored cart `id` pushed by the mob `pushed_by` (a
/// mob's `pushEntities` calls `other.push(mob)` on every pushable entity it overlaps, carts
/// included). Returns false when `id` is not a minecart.
pub(crate) fn pushed_by_mob(world: &mut dyn BlockWorld, id: i32, pushed_by: i32) -> bool {
    if kind_of(world, id).is_none() {
        return false;
    }
    minecart_push(world, id, pushed_by);
    true
}

/// `AbstractMinecart.push(Entity)` of the stored cart `id` pushed by a player standing at
/// `feet`, which is no passenger of the cart's stack. The player's quarter of the shove is left
/// alone: the client owns its motion. Returns false when `id` is not a minecart.
pub(crate) fn pushed_by_player(world: &mut dyn BlockWorld, id: i32, feet: Vec3) -> bool {
    if kind_of(world, id).is_none() {
        return false;
    }
    if let Some((shove_x, shove_z)) = shove_between(position(world, id), feet) {
        push_motion(world, id, -shove_x, 0.0, -shove_z);
    }
    true
}

/// `Entity.isPushable` for a stored entity: alive and of a kind that is pushable (a vehicle
/// or a mob; items, orbs, projectiles and static entities are not). A mob on a climbable
/// block is not pushable in vanilla; that check is not modelled. Players are not stored:
/// [`push_and_pickup_entities`] takes them as proxies.
pub(crate) fn is_pushable(entity: &crate::entity::Entity) -> bool {
    entity.base.is_alive() && matches!(entity.kind, EntityKind::Vehicle(_) | EntityKind::Mob(_))
}

/// `Entity.push(Entity)` of the stored `id` pushed by `pushed_by`: the minecart's override
/// for a cart, the base rule for every other kind.
fn push_entity(world: &mut dyn BlockWorld, id: i32, pushed_by: i32) {
    if is_minecart(world, id) {
        minecart_push(world, id, pushed_by);
    } else {
        entity_push(world, id, pushed_by);
    }
}

/// `Entity.push(Entity)` (the base rule): the push along the larger horizontal difference.
fn entity_push(world: &mut dyn BlockWorld, id: i32, pushed_by: i32) {
    if same_vehicle(world, id, pushed_by) {
        return;
    }
    let (this_pos, other_pos) = (position(world, id), position(world, pushed_by));
    if let Some((mine, theirs)) = push_pair(this_pos, other_pos) {
        if !is_vehicle(world, id) && is_pushable_id(world, id) {
            push_motion(world, id, mine.x, mine.y, mine.z);
        }
        if !is_vehicle(world, pushed_by) && is_pushable_id(world, pushed_by) {
            push_motion(world, pushed_by, theirs.x, theirs.y, theirs.z);
        }
    }
}

/// `isPushable` by entity id (a vehicle or a mob among the stored kinds).
fn is_pushable_id(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(is_pushable)
}

/// The shove of `AbstractMinecart.push(Entity)` between a cart and the other entity, toward
/// the other one; `None` when they are too close for a direction.
fn shove_between(cart_pos: Vec3, other_pos: Vec3) -> Option<(f64, f64)> {
    // The shove runs along the horizontal gap to the other entity. Each component is
    // divided by the gap length, scaled by the capped reciprocal of that length, then
    // by the two fixed factors, one multiplication at a time so the rounding of each
    // step is the one the original arithmetic produces.
    let mut shove_x = other_pos.x - cart_pos.x;
    let mut shove_z = other_pos.z - cart_pos.z;
    let squared_gap = shove_x * shove_x + shove_z * shove_z;
    // A gap below the threshold does nothing, and so does a NaN gap.
    if squared_gap < f64::from(1.0e-4_f32) || squared_gap.is_nan() {
        return None;
    }
    let gap_length = squared_gap.sqrt();
    shove_x /= gap_length;
    shove_z /= gap_length;
    let mut reach = 1.0 / gap_length;
    if reach > 1.0 {
        reach = 1.0;
    }
    shove_x *= reach;
    shove_z *= reach;
    shove_x *= f64::from(0.1_f32);
    shove_z *= f64::from(0.1_f32);
    shove_x *= 0.5;
    shove_z *= 0.5;
    Some((shove_x, shove_z))
}

/// `AbstractMinecart.push(Entity)` (the minecart override).
fn minecart_push(world: &mut dyn BlockWorld, id: i32, pushed_by: i32) {
    if same_vehicle(world, id, pushed_by) {
        return;
    }
    let Some((shove_x, shove_z)) = shove_between(position(world, id), position(world, pushed_by))
    else {
        return;
    };
    if is_minecart(world, pushed_by) {
        push_other_minecart(world, id, pushed_by, shove_x, shove_z);
    } else {
        push_motion(world, id, -shove_x, 0.0, -shove_z);
        push_motion(world, pushed_by, shove_x / 4.0, 0.0, shove_z / 4.0);
    }
}

/// `AbstractMinecart.pushOtherMinecart`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::manual_midpoint,
    reason = "vanilla's float angle and its exact (a + b) / 2 arithmetic"
)]
fn push_other_minecart(
    world: &mut dyn BlockWorld,
    id: i32,
    other: i32,
    shove_x: f64,
    shove_z: f64,
) {
    // The carts only exchange motion when the other cart lies well ahead of (or
    // behind) this cart's facing: the line between them must align with the facing.
    // The heading narrows to a float before the sine and cosine, as stored.
    let cart_pos = position(world, id);
    let other_pos = position(world, other);
    let line_between = normalize(Vec3::new(
        other_pos.x - cart_pos.x,
        0.0,
        other_pos.z - cart_pos.z,
    ));
    let cart_yaw = yaw(world, id);
    let heading_angle = cart_yaw * (std::f64::consts::PI / 180.0) as f32;
    let cart_forward = normalize(Vec3::new(
        f64::from(crate::util::mth::cos(f64::from(heading_angle))),
        0.0,
        f64::from(crate::util::mth::sin(f64::from(heading_angle))),
    ));
    if dot(line_between, cart_forward).abs() < f64::from(0.8_f32) {
        return;
    }
    // Each cart's motion is rescaled first and any shove lands on the rescaled
    // motion. A furnace cart facing a plain cart keeps most of its motion (0.95)
    // and is not shoved; the plain cart slows to 0.2 and takes the shove. Two
    // carts of the same kind both slow to 0.2 and are shoved from their midpoint.
    let this_motion = motion(world, id);
    let other_motion = motion(world, other);
    let this_is_furnace = is_furnace(world, id);
    let other_is_furnace = is_furnace(world, other);
    if other_is_furnace && !this_is_furnace {
        set_motion(
            world,
            id,
            Vec3::new(this_motion.x * 0.2, this_motion.y, this_motion.z * 0.2),
        );
        push_motion(
            world,
            id,
            other_motion.x - shove_x,
            0.0,
            other_motion.z - shove_z,
        );
        set_motion(
            world,
            other,
            Vec3::new(other_motion.x * 0.95, other_motion.y, other_motion.z * 0.95),
        );
    } else if this_is_furnace && !other_is_furnace {
        set_motion(
            world,
            other,
            Vec3::new(other_motion.x * 0.2, other_motion.y, other_motion.z * 0.2),
        );
        push_motion(
            world,
            other,
            this_motion.x + shove_x,
            0.0,
            this_motion.z + shove_z,
        );
        set_motion(
            world,
            id,
            Vec3::new(this_motion.x * 0.95, this_motion.y, this_motion.z * 0.95),
        );
    } else {
        let shared_x = (other_motion.x + this_motion.x) / 2.0;
        let shared_z = (other_motion.z + this_motion.z) / 2.0;
        set_motion(
            world,
            id,
            Vec3::new(this_motion.x * 0.2, this_motion.y, this_motion.z * 0.2),
        );
        push_motion(world, id, shared_x - shove_x, 0.0, shared_z - shove_z);
        set_motion(
            world,
            other,
            Vec3::new(other_motion.x * 0.2, other_motion.y, other_motion.z * 0.2),
        );
        push_motion(world, other, shared_x + shove_x, 0.0, shared_z + shove_z);
    }
}

/// `Entity.push(xa, ya, za)`: the motion grows and the tracker syncs it.
fn push_motion(world: &mut dyn BlockWorld, id: i32, x: f64, y: f64, z: f64) {
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return;
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        let m = entity.base.motion;
        entity.base.motion = Vec3::new(m.x + x, m.y + y, m.z + z);
        // `Entity.push` marks the motion for the tracker: the viewers get it this tick, not
        // at the next periodic update.
        entity.base.needs_sync = true;
    }
}

/// `Entity.move(SELF, delta)` of the minecart: the shared move with the cart's facts, then the
/// classic `applyEffectsFromBlocks` (the position's contact pass, the recorded moves cleared).
fn move_minecart(world: &mut dyn BlockWorld, id: i32, delta: Vec3) {
    let facts = MoveFacts {
        gravity: gravity(in_water(world, id)),
        air_drag: 0.95_f32,
        below_offset: support::BELOW_OFFSET,
        living: false,
        max_up_step: 0.0,
        suppresses_bounce: false,
        no_physics: false,
        falling_block: false,
        bounciness: 0.0,
        // `AbstractMinecart.getMovementEmission`: events only.
        emission: MovementEmissionFacts {
            events: true,
            ..MovementEmissionFacts::default()
        },
    };
    let old = position(world, id);
    let mut state = world
        .context()
        .entities
        .get_mut(id)
        .map_or_else(Default::default, |e| std::mem::take(&mut e.base.physics));
    move_with(world, id, &mut state, &facts, MoverType::SelfMove, delta);
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.physics = state;
    }
    apply_effects_from_blocks(world, id);
    // `AbstractMinecart.move` then runs its own `updateFallDistanceAndCheckFallDamage`
    // with the real move (26.3's move already did it).
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        let new = position(world, id);
        inside::update_fall_distance(world, id, new.y - old.y);
    }
}

/// `AbstractMinecart.applyEffectsFromBlocks` for the classic behaviour: the contact pass at
/// the current position only, then the recorded moves are cleared.
fn apply_effects_from_blocks(world: &mut dyn BlockWorld, id: i32) {
    let pos = position(world, id);
    inside::apply_effects_from_blocks(world, EntityRef::Stored(id), &[(pos, pos)]);
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.physics.movements.clear();
    }
}

/// `getMaxSpeed`: `0.2` in water, `0.4` otherwise; a furnace cart takes three quarters in
/// water or half otherwise (`MinecartFurnace.getMaxSpeed`).
fn max_speed(world: &dyn BlockWorld, id: i32) -> f64 {
    let in_water = in_water(world, id);
    let base = if in_water {
        MAX_SPEED_IN_WATER
    } else {
        MAX_SPEED_ON_LAND
    };
    if is_furnace(world, id) {
        base * super::furnace_minecart::max_speed_factor(in_water)
    } else {
        base
    }
}

/// Whether the minecart's box touches water (`isInWater`): the fluid at the cart's feet or
/// one block above is water.
pub fn in_water(world: &dyn BlockWorld, id: i32) -> bool {
    let pos = position(world, id);
    let cell = rail::floor_pos(pos);
    fluid_at(world, cell).is_water()
        || fluid_at(world, BlockPos::new(cell.x, cell.y + 1, cell.z)).is_water()
}

// =============================================================================================
// The cart's record accessors
// =============================================================================================

/// The cart's entity base.
fn cart_base(world: &dyn BlockWorld, id: i32) -> Option<&EntityBase> {
    world.context_ref().entities.get(id).map(|e| &e.base)
}

/// The cart's position (`position`).
fn position(world: &dyn BlockWorld, id: i32) -> Vec3 {
    cart_base(world, id).map_or(Vec3::ZERO, |base| base.pos)
}

/// `Entity.setPos`: the position and the index entry following it.
fn set_pos(world: &mut dyn BlockWorld, id: i32, pos: Vec3) {
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.pos = pos;
    }
    world.context().entities.moved(id);
}

/// `getDeltaMovement`.
fn motion(world: &dyn BlockWorld, id: i32) -> Vec3 {
    cart_base(world, id).map_or(Vec3::ZERO, |base| base.motion)
}

/// `setDeltaMovement`.
fn set_motion(world: &mut dyn BlockWorld, id: i32, motion: Vec3) {
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.motion = motion;
    }
}

fn yaw(world: &dyn BlockWorld, id: i32) -> f32 {
    cart_base(world, id).map_or(0.0, |base| base.yaw)
}

fn set_yaw(world: &mut dyn BlockWorld, id: i32, yaw: f32) {
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.yaw = yaw;
    }
}

fn old_yaw(world: &dyn BlockWorld, id: i32) -> f32 {
    cart_base(world, id).map_or(0.0, |base| base.old_yaw)
}

fn pitch(world: &dyn BlockWorld, id: i32) -> f32 {
    cart_base(world, id).map_or(0.0, |base| base.pitch)
}

fn set_pitch(world: &mut dyn BlockWorld, id: i32, pitch: f32) {
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.pitch = pitch;
    }
}

fn old_pos(world: &dyn BlockWorld, id: i32) -> Vec3 {
    cart_base(world, id).map_or(Vec3::ZERO, |base| base.old_pos)
}

fn on_ground(world: &dyn BlockWorld, id: i32) -> bool {
    cart_base(world, id).is_some_and(|base| base.on_ground)
}

fn no_gravity(world: &dyn BlockWorld, id: i32) -> bool {
    cart_base(world, id).is_some_and(|base| base.no_gravity)
}

fn reset_fall_distance(world: &mut dyn BlockWorld, id: i32) {
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.fall_distance = 0.0;
    }
}

fn is_vehicle(world: &dyn BlockWorld, id: i32) -> bool {
    cart_base(world, id).is_some_and(|base| !base.passenger_ids.is_empty())
}

fn passengers(world: &dyn BlockWorld, id: i32) -> Vec<i32> {
    cart_base(world, id).map_or_else(Vec::new, |base| base.passenger_ids.clone())
}

fn has_passenger(world: &dyn BlockWorld, vehicle: i32, passenger: i32) -> bool {
    cart_base(world, vehicle).is_some_and(|base| base.passenger_ids.contains(&passenger))
}

/// `isPassengerOfSameVehicle`: both ride the same root.
fn same_vehicle(world: &dyn BlockWorld, a: i32, b: i32) -> bool {
    root_of(world, a) == root_of(world, b)
}

fn root_of(world: &dyn BlockWorld, id: i32) -> i32 {
    let mut current = id;
    while let Some(vehicle) = world
        .context_ref()
        .entities
        .get(current)
        .and_then(|e| e.base.vehicle)
    {
        current = vehicle;
    }
    current
}

/// The minecart family data of the cart.
fn minecart_data(world: &dyn BlockWorld, id: i32) -> Option<&super::record::MinecartData> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => vehicle.minecart(),
        _ => None,
    }
}

fn minecart_data_mut(
    world: &mut dyn BlockWorld,
    id: i32,
) -> Option<&mut super::record::MinecartData> {
    match &mut world.context().entities.get_mut(id)?.kind {
        EntityKind::Vehicle(vehicle) => match &mut vehicle.data {
            super::record::VehicleData::Minecart(data) => Some(data),
            super::record::VehicleData::Boat(_) => None,
        },
        _ => None,
    }
}

fn set_on_rails(world: &mut dyn BlockWorld, id: i32, on_rails: bool) {
    if let Some(data) = minecart_data_mut(world, id) {
        data.on_rails = on_rails;
    }
}

/// `isOnRails`.
pub fn on_rails(world: &dyn BlockWorld, id: i32) -> bool {
    minecart_data(world, id).is_some_and(|data| data.on_rails)
}

fn flipped(world: &dyn BlockWorld, id: i32) -> bool {
    minecart_data(world, id).is_some_and(|data| data.flipped_rotation)
}

fn set_flipped(world: &mut dyn BlockWorld, id: i32, flipped: bool) {
    if let Some(data) = minecart_data_mut(world, id) {
        data.flipped_rotation = flipped;
    }
}

/// The cart's kind.
fn kind_of(world: &dyn BlockWorld, id: i32) -> Option<MinecartKind> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => match vehicle.kind {
            super::record::VehicleKind::Minecart(kind) => Some(kind),
            super::record::VehicleKind::Boat { .. } => None,
        },
        _ => None,
    }
}

fn is_rideable(world: &dyn BlockWorld, id: i32) -> bool {
    matches!(kind_of(world, id), Some(MinecartKind::Rideable))
}

fn is_furnace(world: &dyn BlockWorld, id: i32) -> bool {
    matches!(kind_of(world, id), Some(MinecartKind::Furnace))
}

fn hurt_time(world: &dyn BlockWorld, id: i32) -> i32 {
    match &world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Vehicle(vehicle)) => vehicle.hurt_time,
        _ => 0,
    }
}

fn set_hurt_time(world: &mut dyn BlockWorld, id: i32, time: i32) {
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Vehicle(vehicle) = &mut entity.kind
    {
        vehicle.hurt_time = time;
    }
}

fn hurt_dir(world: &dyn BlockWorld, id: i32) -> i32 {
    match &world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Vehicle(vehicle)) => vehicle.hurt_dir,
        _ => 1,
    }
}

fn set_hurt_dir(world: &mut dyn BlockWorld, id: i32, dir: i32) {
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Vehicle(vehicle) = &mut entity.kind
    {
        vehicle.hurt_dir = dir;
    }
}

fn set_damage(world: &mut dyn BlockWorld, id: i32, damage: f32) {
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Vehicle(vehicle) = &mut entity.kind
    {
        vehicle.damage = damage;
    }
}

fn is_minecart(world: &dyn BlockWorld, id: i32) -> bool {
    matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Vehicle(_))
    )
}

fn is_player_type(type_id: i32) -> bool {
    is_type(type_id, "minecraft:player")
}

fn is_type(type_id: i32, name: &str) -> bool {
    let Ok(index) = usize::try_from(type_id) else {
        return false;
    };
    plank_data::entities::ENTITY_TYPES
        .get(index)
        .is_some_and(|entity| entity.name == name)
}

// =============================================================================================
// Rail state helpers
// =============================================================================================

fn is_powered_rail(state: u16) -> bool {
    block_name(state) == Some("minecraft:powered_rail")
}

fn is_activator_rail(state: u16) -> bool {
    block_name(state) == Some("minecraft:activator_rail")
}

fn block_name(state: u16) -> Option<&'static str> {
    plank_data::blocks::block_of_state(state).map(|block| block.name)
}

// =============================================================================================
// Math
// =============================================================================================

fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

fn horizontal_distance(v: Vec3) -> f64 {
    (v.x * v.x + v.z * v.z).sqrt()
}

fn horizontal_distance_sqr(v: Vec3) -> f64 {
    v.x * v.x + v.z * v.z
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

fn normalize(v: Vec3) -> Vec3 {
    let length = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if length < 1.0e-4 {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / length, v.y / length, v.z / length)
    }
}

/// `Mth.wrapDegrees`.
fn wrap_degrees(degrees: f32) -> f32 {
    let mut d = degrees % 360.0;
    if d >= 180.0 {
        d -= 360.0;
    }
    if d < -180.0 {
        d += 360.0;
    }
    d
}
