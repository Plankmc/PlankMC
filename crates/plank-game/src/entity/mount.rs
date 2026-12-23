//! Mount seam: stored mob/vehicle links (M11b jockeys, design D11) and the player rider
//! link (M11d SK-R).
//!
//! A record's vehicle and passengers live in [`super::EntityBase::vehicle`] and
//! [`super::EntityBase::passenger_ids`] (entity ids, both sides kept in step). Only stored
//! records link through [`mount`]. A player is not in the entity store: its side of the
//! link lives in the [`PlayerPort`] (`vehicle`) and is linked by [`mount_player`] and
//! cleared by [`dismount_player`]. Rider control, saddle, vehicle physics and leash are
//! later M11d slices.
//!
//! * [`mount`] is `startRiding(vehicle, force = false, events = false)`: not the same vehicle
//!   again, no loop, the vehicle takes one passenger (`canAddPassenger`: none yet); a rider
//!   leaves its old vehicle first. [`link`] joins two records before they are added (a jockey
//!   from `finalizeSpawn`, a loaded vehicle's `Passengers`).
//! * [`mount_player`] is the same rule for a player rider: the player's link in the port and
//!   the vehicle's passenger list both change, with the vehicle's capacity and vanilla's
//!   `addPassenger` order (a player goes first unless the first passenger is one). The
//!   `canRide` gate, events and packets are later slices. [`dismount_player`] clears both
//!   sides and never moves the player (the safe-position search is later).
//!   A player's mounts and dismounts post `entity_mount` and `entity_dismount` at the
//!   vehicle, and a cushion that stays in the level plays its get-up sound as its passenger
//!   leaves it.
//! * [`dismount`] is `stopRiding` of a living passenger (`LivingEntity.dismountVehicle`): a
//!   removed passenger stays put; next to a vehicle still in the level it moves to the
//!   vehicle's dismount location (beside a boat, on top of its box otherwise); otherwise
//!   (the vehicle was removed) it stays at
//!   its x and z at the higher of the two feet. Vanilla's free-position search in that last case
//!   is not modelled.
//! * [`tick_passengers`] is `tickPassenger` (with Paper's activation range): a passenger that
//!   left or was removed stops riding; one in the tick list gets `commonTick`, then when the
//!   vehicle's tick was active `rideTick` (no motion, its tick, the fall distance reset, then
//!   [`position_rider`]), otherwise no motion, its inactive tick and [`position_rider`]; then
//!   its own passengers, recursively. Passengers of every kind tick this way, on any vehicle.
//! * [`position_rider`]: the vehicle's passenger attachment point (rotated by the vehicle's yaw)
//!   minus the passenger's vehicle attachment point (chicken `(0, 0.7, −0.1)`, a chick
//!   `(0, 0.375, 0)`, spider `(0, 0.765, 0)`, others their height; zombie, husk and skeleton
//!   ride `0.7` lower, a baby zombie or husk `0.1875`). A chicken also turns its rider's body
//!   to its own.
//!
//! * Mob-controlled vehicles (M11c1 MR): [`controlling_passenger`] is the vehicle's
//!   `getControllingPassenger` for mob riders; the rider then steers it through
//!   [`crate::entity::ai::with_cx`] (its goals and brain use the vehicle's navigation and move
//!   control), and the vehicle's own move, jump and look goals are disabled
//!   (`updateControlFlags`). Players never control a vehicle here (M11d).

use plank_types::{BlockPos, Vec3};

use super::events::EntityEvent;
use super::players::{PlayerChange, PlayerLiving, PlayerPort};
use super::static_entity::{StaticKind, play_sound};
use super::{Entity, EntityKind, EntityRef};
use crate::hooks::{EntityDismount, EntityMount, VehicleEnter, VehicleExit};
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext};

/// `Entity.BOARDING_COOLDOWN`: the ticks a rider waits after leaving a
/// vehicle before it may board another without force.
pub const BOARDING_COOLDOWN: i32 = 60;

/// Mounts the stored `passenger` on the stored `vehicle` (see the module documentation).
/// Whether it now rides.
pub fn mount(world: &mut dyn BlockWorld, passenger: i32, vehicle: i32) -> bool {
    mount_impl(world, passenger, vehicle, false, true)
}

/// `startRiding(vehicle, force = true, events = true)` of `/ride`: the passenger
/// capacity (`canAddPassenger`) is not asked.
pub fn mount_force(world: &mut dyn BlockWorld, passenger: i32, vehicle: i32) -> bool {
    mount_impl(world, passenger, vehicle, true, true)
}

/// `startRiding(vehicle, force = false, events = false)`: the capacity and boarding
/// rules without Paper's mount events or the mount game event (a conversion remounts
/// its replacement on the old vehicle this way).
pub fn mount_without_events(world: &mut dyn BlockWorld, passenger: i32, vehicle: i32) -> bool {
    mount_impl(world, passenger, vehicle, false, false)
}

fn mount_impl(
    world: &mut dyn BlockWorld,
    passenger: i32,
    vehicle: i32,
    force: bool,
    events: bool,
) -> bool {
    if passenger == vehicle {
        return false;
    }
    let store = &world.context_ref().entities;
    let (Some(rider), Some(ridden)) = (store.get(passenger), store.get(vehicle)) else {
        return false;
    };
    if !rider.base.is_alive() || !ridden.base.is_alive() || rider.base.vehicle == Some(vehicle) {
        return false;
    }
    // `canRide`: a rider that just left a vehicle waits out its boarding
    // cooldown (a forced mount, `/ride`'s, skips the gate).
    if !force && rider.base.boarding_cooldown > 0 {
        return false;
    }
    if !could_accept_passenger(ridden) || !type_serializable(ridden) {
        return false;
    }
    // No loop: the passenger may not carry the vehicle, directly or not.
    let mut up = ridden.base.vehicle;
    while let Some(id) = up {
        if id == passenger {
            return false;
        }
        up = store.get(id).and_then(|e| e.base.vehicle);
    }
    if !force && !can_add_passenger(world.as_dyn(), ridden) {
        return false;
    }
    // Paper: `VehicleEnterEvent` then `EntityMountEvent`, each able to cancel the mount.
    if events && !mount_allowed(world.as_dyn(), passenger, vehicle) {
        return false;
    }
    let vehicle_pos = ridden.base.pos;
    if rider.base.vehicle.is_some() {
        dismount(world, passenger);
    }
    let store = &mut world.context().entities;
    if let Some(rider) = store.get_mut(passenger) {
        rider.base.vehicle = Some(vehicle);
    }
    if let Some(ridden) = store.get_mut(vehicle) {
        ridden.base.passenger_ids.push(passenger);
    }
    // `level.gameEvent(this, ENTITY_MOUNT, this.vehicle.position)` of the rider.
    if events {
        world.post_game_event(
            GameEvent::ENTITY_MOUNT,
            vehicle_pos,
            &GameEventContext::of(EntityRef::Stored(passenger)),
        );
    }
    true
}

/// Links two records that are not in the store yet: `passenger` rides `vehicle`.
pub fn link(passenger: &mut Entity, vehicle: &mut Entity) {
    passenger.base.vehicle = Some(vehicle.base.id);
    if !vehicle.base.passenger_ids.contains(&passenger.base.id) {
        vehicle.base.passenger_ids.push(passenger.base.id);
    }
}

/// Mounts the player `player` on the stored `vehicle` (M11d SK-R). Whether it now rides.
///
/// The player is not in the entity store, so its side of the link lives in the
/// [`PlayerPort`] ([`PlayerPort::vehicle`]): both sides are set together. The kept vanilla
/// rules are: not the same id, a living stored vehicle and player, no loop through the
/// vehicle's own vehicle chain, the vehicle's capacity (`can_add_passenger`), and the
/// player leaving its old vehicle first (the old vehicle-side entry is dropped only after
/// the new link is written). Vanilla's `addPassenger` order is kept too: a player goes
/// first unless the first passenger is already a player. The `canRide` gate applies
/// without force: a sneaking player, or one on its boarding cooldown, does not board.
///
/// A port that cannot persist the player side (the default no-op, or a failed write) makes
/// this return `false`: the new vehicle-side entry is rolled back and the previous link is
/// restored when the write dropped it, so nothing is lost.
pub fn mount_player(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    player: i32,
    vehicle: i32,
) -> bool {
    mount_player_impl(world, players, player, vehicle, false, true)
}

/// [`mount_player`] with `startRiding`'s force (`/ride`): no capacity question.
pub fn mount_player_force(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    player: i32,
    vehicle: i32,
) -> bool {
    mount_player_impl(world, players, player, vehicle, true, true)
}

/// `startRiding(vehicle, force = true, events = false)`: a joining player takes its saved
/// seat again, with no `entity_mount` event and no trigger.
pub fn mount_player_on_join(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    player: i32,
    vehicle: i32,
) -> bool {
    mount_player_impl(world, players, player, vehicle, true, false)
}

#[allow(clippy::too_many_lines, reason = "startRiding in vanilla's order")]
fn mount_player_impl(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    player: i32,
    vehicle: i32,
    force: bool,
    events: bool,
) -> bool {
    if player == vehicle {
        return false;
    }
    let Some(living) = players.living(player) else {
        return false;
    };
    if !living.alive {
        return false;
    }
    let Some(ridden) = world.context_ref().entities.get(vehicle) else {
        return false;
    };
    if !ridden.base.is_alive()
        || players.vehicle(player) == Some(vehicle)
        || ridden.base.passenger_ids.contains(&player)
    {
        return false;
    }
    // `canRide`: a sneaking player, or one still on its boarding cooldown
    // after leaving a vehicle, does not board without force.
    if !force && (players.shift_key_down(player) || players.boarding_cooldown(player) > 0) {
        return false;
    }
    if !could_accept_passenger(ridden) || !type_serializable(ridden) {
        return false;
    }
    // No loop: the vehicle may not carry the player, directly or not.
    let mut up = ridden.base.vehicle;
    while let Some(id) = up {
        if id == player {
            return false;
        }
        up = world
            .context_ref()
            .entities
            .get(id)
            .and_then(|e| e.base.vehicle);
    }
    if !force && !can_add_passenger(world.as_dyn(), ridden) {
        return false;
    }
    // Paper: `VehicleEnterEvent` then `EntityMountEvent`, each able to cancel the mount.
    if !mount_allowed(world.as_dyn(), player, vehicle) {
        return false;
    }
    let first_is_player = ridden
        .base
        .passenger_ids
        .first()
        .is_some_and(|id| players.living(*id).is_some());
    let previous = players.vehicle(player);
    world.context().entities.note_player(player);
    let Some(ridden) = world.context().entities.get_mut(vehicle) else {
        return false;
    };
    if ridden.base.passenger_ids.is_empty() || first_is_player {
        ridden.base.passenger_ids.push(player);
    } else {
        ridden.base.passenger_ids.insert(0, player);
    }
    players.set_vehicle(player, Some(vehicle));
    if players.vehicle(player) != Some(vehicle) {
        // The port did not keep the link (an unwired default or a failed write): undo the
        // vehicle side and restore the previous link if the write dropped it.
        drop_passenger(world, vehicle, player);
        if previous.is_some() && players.vehicle(player) != previous {
            players.set_vehicle(player, previous);
        }
        return false;
    }
    if let Some(previous) = previous
        && previous != vehicle
    {
        drop_passenger(world, previous, player);
        if let Some(old) = world.context_ref().entities.get(previous) {
            let (after, effects) = (old.base.passenger_ids.clone(), vehicle_effects(old));
            let at = old.base.pos;
            got_up(world, previous);
            post_player_ride_event(world, GameEvent::ENTITY_DISMOUNT, player, at);
            players.left_vehicle(world, player, previous, &after, &effects);
        }
        // `startRiding` leaves the old vehicle through `removePassenger` too
        // (60, then Paper's player reset to 0, as in `unlink_player`).
        players.set_boarding_cooldown(player, BOARDING_COOLDOWN);
        players.set_boarding_cooldown(player, 0);
    }
    // `level.gameEvent(this, ENTITY_MOUNT, this.vehicle.position)` of the player.
    if events
        && let Some(at) = world
            .context_ref()
            .entities
            .get(vehicle)
            .map(|e| e.base.pos)
    {
        post_player_ride_event(world, GameEvent::ENTITY_MOUNT, player, at);
    }
    // `ServerPlayer.startRiding`: the rider is placed at the vehicle's attachment point and
    // its client is teleported there (rotation relative), then the vehicle's passenger list
    // goes to the rider's own client.
    position_player_rider(world, players, vehicle, player);
    players.teleport_rider(player);
    // `sendActiveEffects` of a living vehicle, after the teleport.
    if let Some(EntityKind::Mob(mob)) = world.context_ref().entities.get(vehicle).map(|e| &e.kind) {
        let wires = mob.living.effects.resend_wires();
        players.ride_effects(player, vehicle, &wires);
    }
    let passengers = world
        .context_ref()
        .entities
        .get(vehicle)
        .map_or_else(Vec::new, |ridden| ridden.base.passenger_ids.clone());
    players.send_passengers(player, vehicle, &passengers);
    if events {
        world
            .context()
            .award
            .trigger(player, crate::award::trigger::STARTED_RIDING);
    }
    true
}

/// A player's `entity_mount` or `entity_dismount` at `at`, the vehicle's position.
fn post_player_ride_event(world: &mut dyn BlockWorld, event: GameEvent, player: i32, at: Vec3) {
    world.post_game_event(event, at, &GameEventContext::of(EntityRef::Player(player)));
}

/// `Cushion.removePassenger`: a cushion that stays in the level sounds as its passenger gets
/// up. Nothing for another vehicle.
fn got_up(world: &mut dyn BlockWorld, vehicle: i32) {
    let Some(at) = world
        .context_ref()
        .entities
        .get(vehicle)
        .and_then(|entity| {
            let cushion = matches!(&entity.kind, EntityKind::Static(stored)
            if stored.kind() == Some(StaticKind::Cushion));
            (cushion && entity.base.is_alive() && !entity.base.silent).then_some(entity.base.pos)
        })
    else {
        return;
    };
    play_sound(
        world,
        at,
        "minecraft:entity.cushion.get_up",
        SoundSource::Neutral,
        1.0,
        1.0,
    );
}

/// The riding part of a logout: the player `player` leaves `vehicle`, whose link the
/// application drops itself. A lone rider and one sharing its vehicle both end in
/// `stopRiding` (`PlayerList.remove`'s `unRide`), which tells the game.
pub fn leave_at_logout(world: &mut dyn BlockWorld, player: i32, vehicle: i32) {
    got_up(world, vehicle);
    if let Some(at) = world
        .context_ref()
        .entities
        .get(vehicle)
        .map(|e| e.base.pos)
    {
        post_player_ride_event(world, GameEvent::ENTITY_DISMOUNT, player, at);
    }
}

/// `stopRiding` of the stored `passenger` (see the module documentation). Whether it rode.
pub fn dismount(world: &mut dyn BlockWorld, passenger: i32) -> bool {
    dismount_with(world, passenger, false)
}

/// Whether `vehicle` throws off a passenger whose eyes are under water
/// (`#dismounts_underwater`).
#[must_use]
pub fn dismounts_underwater(world: &dyn BlockWorld, vehicle: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(vehicle)
        .is_some_and(|entity| {
            crate::entity::mob::tick::type_tagged(
                entity.base.type_id,
                "minecraft:dismounts_underwater",
            )
        })
}

/// `LivingEntity.baseTick` of the stored living entity `rider`, its eyes under water outside
/// a bubble column: a vehicle that [`dismounts_underwater`] throws it off.
pub(crate) fn dismount_submerged(world: &mut dyn BlockWorld, rider: i32) {
    let vehicle = world
        .context_ref()
        .entities
        .get(rider)
        .and_then(|entity| entity.base.vehicle);
    if vehicle.is_some_and(|vehicle| dismounts_underwater(world.as_dyn(), vehicle)) {
        dismount(world, rider);
    }
}

/// Stops the player `player` riding (M11d SK-R): fires Paper's exit events, clears both
/// sides, the vehicle's passenger list (when the vehicle is still in the level) and the
/// player's [`PlayerPort`] link, then places the player at the vehicle's dismount location.
/// A link to a vehicle that is already gone still counts and is cleared, so a stale one is
/// cleaned safely. A port that cannot clear the link keeps both sides and the result is
/// `false`; a cancelled event changes nothing.
pub fn dismount_player(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    player: i32,
) -> bool {
    dismount_player_with(world, players, player, Some(true), None)
}

/// [`dismount_player`] with Paper's forced dismount (a teleport): the exit events still fire
/// but their cancellation is ignored.
pub fn force_dismount_player(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    player: i32,
) -> bool {
    dismount_player_with(world, players, player, Some(false), None)
}

/// `ask` is `None` when the exit events already ran, else whether a cancel counts.
/// `release` answers for a vehicle that is no longer stored.
fn dismount_player_with(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    player: i32,
    ask: Option<bool>,
    release: Option<&RiderRelease>,
) -> bool {
    let Some(vehicle) = players.vehicle(player) else {
        return false;
    };
    if let Some(cancellable) = ask
        && !dismount_allowed(world.as_dyn(), player, vehicle, cancellable)
    {
        return false;
    }
    if !unlink_player(world, players, vehicle, player) {
        return false;
    }
    let (after, effects) = world.context_ref().entities.get(vehicle).map_or_else(
        || {
            release.map_or_else(Default::default, |release| {
                (release.remaining.clone(), release.effects.clone())
            })
        },
        |entity| (entity.base.passenger_ids.clone(), vehicle_effects(entity)),
    );
    got_up(world, vehicle);
    let at = world
        .context_ref()
        .entities
        .get(vehicle)
        .map(|entity| entity.base.pos)
        .or_else(|| release.map(|release| release.origin));
    if let Some(at) = at {
        post_player_ride_event(world, GameEvent::ENTITY_DISMOUNT, player, at);
    }
    // `ServerPlayer.removeVehicle`'s packets come before the dismount's teleport.
    players.left_vehicle(world, player, vehicle, &after, &effects);
    place_after_dismount(world, players, player, vehicle, release);
    true
}

/// Paper's `VehicleExitEvent` then `EntityDismountEvent`: whether the dismount may run. A
/// cancel counts only when `cancellable` (a teleport forces the dismount).
fn dismount_allowed(
    world: &dyn BlockWorld,
    passenger: i32,
    vehicle: i32,
    cancellable: bool,
) -> bool {
    let context = world.context_ref();
    let scope = context.hook_scope();
    let hooks = &context.hooks;
    let exit = hooks.ask(|hooks| {
        hooks.vehicle_exit(
            scope,
            &VehicleExit {
                vehicle,
                passenger,
                cancellable,
            },
        )
    });
    if cancellable && exit.is_cancelled() {
        return false;
    }
    let dismount = hooks.ask(|hooks| {
        hooks.entity_dismount(
            scope,
            &EntityDismount {
                passenger,
                vehicle,
                cancellable,
            },
        )
    });
    !(cancellable && dismount.is_cancelled())
}

/// Paper's `VehicleEnterEvent` then `EntityMountEvent`: whether the mount may run.
fn mount_allowed(world: &dyn BlockWorld, rider: i32, vehicle: i32) -> bool {
    let context = world.context_ref();
    let scope = context.hook_scope();
    let hooks = &context.hooks;
    let enter = hooks.ask(|hooks| {
        hooks.vehicle_enter(
            scope,
            &VehicleEnter {
                vehicle,
                passenger: rider,
            },
        )
    });
    if enter.is_cancelled() {
        return false;
    }
    !hooks
        .ask(|hooks| hooks.entity_mount(scope, &EntityMount { rider, vehicle }))
        .is_cancelled()
}

/// `LivingEntity.dismountVehicle`'s placement: the vehicle's dismount location, moved to
/// through the port.
fn place_after_dismount(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    player: i32,
    vehicle: i32,
    release: Option<&RiderRelease>,
) {
    let Some(living) = players.living(player) else {
        return;
    };
    let target = match release {
        Some(release) if world.context_ref().entities.get(vehicle).is_none() => {
            match release.place {
                ReleasePlace::At(pos) => pos,
                ReleasePlace::Removed(pos) => fallback_dismount(world.as_dyn(), &living, pos),
            }
        }
        _ => dismount_location(world.as_dyn(), vehicle, &living),
    };
    players.apply(
        world,
        player,
        PlayerChange::Teleport {
            pos: target,
            keep_rotation: true,
            // `dismountTo` is `Entity.teleportTo` on a server player: relative rotation and
            // delta (`Relative.union(DELTA, ROTATION)`), position absolute.
            keep_delta: true,
        },
    );
}

/// `getDismountLocationForPassenger` of the stored `vehicle` for the player `passenger`: an
/// ageable animal's safe offsets in vanilla's order (its facing, the poses standing then
/// crouching then swimming), else the base rule (the vehicle's position at the top of its
/// box). A vehicle that is not stored, with no [`RiderRelease`], keeps the player where it is.
fn dismount_location(world: &dyn BlockWorld, vehicle: i32, passenger: &PlayerLiving) -> Vec3 {
    let Some(entity) = world.context_ref().entities.get(vehicle) else {
        return passenger.feet;
    };
    let pos = entity.base.pos;
    let top = entity.base.bounding_box()[4];
    let portal =
        crate::blocks::families::state::in_tag(world.state(block_of(pos)), "minecraft:portals");
    if !entity.base.is_alive() || portal {
        return fallback_dismount(world, passenger, pos);
    }
    // M11d HG: a happy ghast puts its riders on top of it.
    if let EntityKind::Mob(mob) = &entity.kind
        && super::mob::kinds::happy_ghast::is_happy_ghast(&mob.species)
    {
        return super::mob::kinds::happy_ghast::dismount_location(pos, top);
    }
    let animal = matches!(&entity.kind, EntityKind::Mob(mob) if mob.mob.ageable.is_some());
    if animal && let Some(found) = animal_dismount(world, entity, pos) {
        return found;
    }
    if is_boat(entity)
        && let Some((found, _pose)) = boat_dismount(
            world,
            pos,
            top,
            entity.base.width,
            0.6,
            passenger.yaw,
            &[(0.6, 1.8), (0.6, 1.5), (0.6, 0.6)],
        )
    {
        // Vanilla also `setPose`s the chosen pose; a player's pose is
        // recomputed from its state on the next tick (`refresh_pose`), so
        // only the fit check carries over here.
        return found;
    }
    Vec3::new(pos.x, top, pos.z)
}

/// Whether `entity` is a boat (the `AbstractBoat` dismount override).
fn is_boat(entity: &Entity) -> bool {
    matches!(
        &entity.kind,
        EntityKind::Vehicle(vehicle)
            if matches!(vehicle.kind, crate::entity::vehicle::VehicleKind::Boat { .. })
    )
}

/// `AbstractBoat.getDismountLocationForPassenger`: beside the boat, along
/// the passenger's escape vector, on the first valid floor (the target
/// block's, then the one below) in any of the passenger's poses; `None`
/// (the base rule: on top of the boat) when in water or no spot fits.
#[allow(clippy::too_many_arguments)]
fn boat_dismount(
    world: &dyn BlockWorld,
    boat_pos: Vec3,
    boat_top: f64,
    boat_width: f32,
    passenger_width: f32,
    passenger_yaw: f32,
    poses: &[(f64, f64)],
) -> Option<(Vec3, usize)> {
    // `Entity.getCollisionHorizontalEscapeVector`: the widths multiply in float
    // (`getBbWidth() * Mth.SQRT_OF_TWO`), then widen; the epsilon is a float widened; the
    // direction runs through `Mth`'s sin and cos, the scale in float.
    let collider = f64::from(boat_width * core::f32::consts::SQRT_2);
    let colliding = f64::from(passenger_width);
    let distance = (collider + colliding + f64::from(1.0e-5_f32)) / 2.0;
    let radians = passenger_yaw * (core::f32::consts::PI / 180.0);
    let dir_x = -crate::util::mth::sin(radians);
    let dir_z = crate::util::mth::cos(radians);
    let scale = dir_x.abs().max(dir_z.abs());
    let target_x = boat_pos.x + (f64::from(dir_x) * distance / f64::from(scale));
    let target_z = boat_pos.z + (f64::from(dir_z) * distance / f64::from(scale));
    #[allow(clippy::cast_possible_truncation)] // Java's floor to int
    let target_block = BlockPos::new(
        target_x.floor() as i32,
        boat_top.floor() as i32,
        target_z.floor() as i32,
    );
    let below_block = BlockPos::new(target_block.x, target_block.y - 1, target_block.z);
    // `level.isWaterAt(below)`: only water (by the fluid tag) stops the
    // beside-the-boat spots; lava below still offers its candidates.
    if crate::blocks::families::state::is_water(world.state(below_block)) {
        return None;
    }
    // `DismountHelper.isBlockFloorValid(getBlockFloorHeight(pos))`: an empty block above a
    // full one has floor 0 (the below shape's top minus one), not "no floor".
    let floor_of = |pos: BlockPos| {
        let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
        crate::living::respawn::floor_height(world.state(pos), world.state(below))
            .filter(|floor| *floor < 1.0)
    };
    let mut targets = Vec::new();
    if let Some(floor) = floor_of(target_block) {
        targets.push(Vec3::new(
            target_x,
            f64::from(target_block.y) + floor,
            target_z,
        ));
    }
    if let Some(floor) = floor_of(below_block) {
        targets.push(Vec3::new(
            target_x,
            f64::from(below_block.y) + floor,
            target_z,
        ));
    }
    for (pose, &(width, height)) in poses.iter().enumerate() {
        for target in &targets {
            if crate::living::respawn::can_dismount_to(world, *target, width, height) {
                return Some((*target, pose));
            }
        }
    }
    None
}

/// The dismount of a removed vehicle (or one in a portal): the rider's position at the
/// higher y, then for a small rider `CollisionGetter.findFreePosition` around it (vanilla's
/// exact search), else the position itself.
fn fallback_dismount(world: &dyn BlockWorld, passenger: &PlayerLiving, vehicle: Vec3) -> Vec3 {
    let target = Vec3::new(
        passenger.feet.x,
        passenger.feet.y.max(vehicle.y),
        passenger.feet.z,
    );
    // A player's standing box.
    let (width, height) = (0.6, 1.8);
    if width > 4.0 || height > 4.0 {
        return target;
    }
    let half = height / 2.0;
    let center = Vec3::new(target.x, target.y + half, target.z);
    let allowed = [
        center.x - width / 2.0,
        center.y - half,
        center.z - width / 2.0,
        center.x + width / 2.0,
        center.y + half,
        center.z + width / 2.0,
    ];
    crate::entity::physics::collide::find_free_position(
        world,
        &crate::entity::physics::shapes::CollisionContext::empty(),
        &allowed,
        center,
        [width, height, width],
    )
    .map_or(target, |found| Vec3::new(found.x, found.y - half, found.z))
}

/// `Animal.getDismountLocationForPassenger`: the vehicle's facing offsets, for each of the
/// player's poses, the first safe spot. The block floor and the free box are checked as
/// `DismountHelper` does.
fn animal_dismount(world: &dyn BlockWorld, vehicle: &Entity, pos: Vec3) -> Option<Vec3> {
    let forward = facing_step(vehicle.base.yaw);
    let base = block_of(pos);
    for (width, height) in [(0.6, 1.8), (0.6, 1.5), (0.6, 0.6)] {
        for [x, z] in offsets_for_direction(forward) {
            let target = BlockPos::new(base.x + x, base.y, base.z + z);
            let here = world.state(target);
            let below = world.state(BlockPos::new(target.x, target.y - 1, target.z));
            let Some(floor) = crate::living::respawn::floor_height(here, below) else {
                continue;
            };
            let location = Vec3::new(
                f64::from(target.x) + 0.5,
                f64::from(target.y) + floor,
                f64::from(target.z) + 0.5,
            );
            if crate::living::respawn::can_dismount_to(world, location, width, height) {
                return Some(location);
            }
        }
    }
    None
}

/// `BlockPos.containing`.
fn block_of(pos: Vec3) -> BlockPos {
    #[allow(clippy::cast_possible_truncation, reason = "Java's floor to int")]
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// `Direction.fromYRot`'s horizontal step: south at yaw 0, then west, north, east.
fn facing_step(yaw: f32) -> [i32; 2] {
    #[allow(clippy::cast_possible_truncation, reason = "a quarter turn index")]
    let quarter = ((yaw / 90.0 + 0.5).floor() as i32) & 3;
    match quarter {
        0 => [0, 1],
        1 => [-1, 0],
        2 => [0, -1],
        _ => [1, 0],
    }
}

/// `DismountHelper.offsetsForDirection`: right, left, back-right, back-left, forward-right,
/// forward-left, back, forward.
fn offsets_for_direction([fx, fz]: [i32; 2]) -> [[i32; 2]; 8] {
    let right = [-fz, fx];
    let left = [fz, -fx];
    let back = [-fx, -fz];
    [
        right,
        left,
        [back[0] + right[0], back[1] + right[1]],
        [back[0] + left[0], back[1] + left[1]],
        [fx + right[0], fz + right[1]],
        [fx + left[0], fz + left[1]],
        back,
        [fx, fz],
    ]
}

/// Removes `player` from `vehicle`'s passenger list only.
fn drop_passenger(world: &mut dyn BlockWorld, vehicle: i32, player: i32) {
    if let Some(ridden) = world.context().entities.get_mut(vehicle) {
        ridden.base.passenger_ids.retain(|id| *id != player);
    }
}

/// Unlinks `player` from `vehicle`: the port link is cleared first when it names `vehicle`,
/// and only then the vehicle-side entry goes, so a failed write leaves both sides still
/// agreeing. A stale vehicle-side entry (the port names another vehicle or nothing) is
/// dropped alone and never clears the valid other link. Whether the port link was cleared.
fn unlink_player(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    vehicle: i32,
    player: i32,
) -> bool {
    if players.vehicle(player) != Some(vehicle) {
        drop_passenger(world, vehicle, player);
        return false;
    }
    players.set_vehicle(player, None);
    if players.vehicle(player) == Some(vehicle) {
        return false;
    }
    drop_passenger(world, vehicle, player);
    // `removePassenger` sets the rider's boarding cooldown to 60, players
    // included — and Paper's `Player.removeVehicle` clears it again right
    // after, so a dismounted player boards again at once where vanilla
    // makes them wait. Paper wins where it differs: set, then cleared (a
    // stored rider keeps the 60; see `dismount_with`).
    players.set_boarding_cooldown(player, BOARDING_COOLDOWN);
    players.set_boarding_cooldown(player, 0);
    true
}

/// [`dismount`]; `vehicle_removed` when the vehicle is leaving the level (its removal reason
/// is already set in vanilla).
fn dismount_with(world: &mut dyn BlockWorld, passenger: i32, vehicle_removed: bool) -> bool {
    let (vehicle, rider_removed, rider_pos, living, ridden, boat_target) = {
        let store = &world.context_ref().entities;
        let Some(rider) = store.get(passenger) else {
            return false;
        };
        let Some(vehicle) = rider.base.vehicle else {
            return false;
        };
        let ridden = store.get(vehicle).map(|v| {
            let aabb = v.base.bounding_box();
            (v.base.is_alive() && !vehicle_removed, v.base.pos, aabb[4])
        });
        // `AbstractBoat.getDismountLocationForPassenger` (beside the boat)
        // when the vehicle is a live boat.
        let boat_target = store.get(vehicle).and_then(|v| {
            if !is_boat(v) || !v.base.is_alive() || vehicle_removed {
                return None;
            }
            boat_dismount(
                world.as_dyn(),
                v.base.pos,
                v.base.bounding_box()[4],
                v.base.width,
                rider.base.width,
                rider.base.yaw,
                &[(f64::from(rider.base.width), f64::from(rider.base.height))],
            )
        });
        (
            vehicle,
            !rider.base.is_alive(),
            rider.base.pos,
            matches!(rider.kind, EntityKind::Mob(_)),
            ridden,
            boat_target,
        )
    };
    // Paper's exit events: a cancel keeps the passenger riding.
    if !dismount_allowed(world.as_dyn(), passenger, vehicle, !vehicle_removed) {
        return false;
    }
    if let Some(ridden) = world.context().entities.get_mut(vehicle) {
        ridden.base.passenger_ids.retain(|id| *id != passenger);
    }
    if !vehicle_removed {
        got_up(world, vehicle);
    }
    let Some(rider) = world.context().entities.get_mut(passenger) else {
        return true;
    };
    rider.base.vehicle = None;
    // `removePassenger`'s boarding cooldown: the rider cannot board again
    // (without force) for 60 ticks, so a dismounted mob standing on the
    // boat does not climb straight back in.
    rider.base.boarding_cooldown = BOARDING_COOLDOWN;
    // `passenger.setPose(dismountPose)`: the stored rider's poses list here
    // holds only its standing dims, so the pose is standing.
    if boat_target.is_some()
        && let Some(slot) = crate::entity::data::index(rider.base.type_id, "DATA_POSE")
        && rider.base.data.get(slot).is_some()
    {
        rider.base.data.set(
            slot,
            crate::entity::data::DataValue::Int(crate::entity::mob::POSE_STANDING),
        );
    }
    if !living || rider_removed {
        return true;
    }
    let target = match ridden {
        Some((true, pos, max_y)) => {
            boat_target.map_or_else(|| Vec3::new(pos.x, max_y, pos.z), |(target, _pose)| target)
        }
        Some((false, pos, _)) => Vec3::new(rider_pos.x, rider_pos.y.max(pos.y), rider_pos.z),
        None => rider_pos,
    };
    rider.base.pos = target;
    rider.base.sync_position = true;
    // `dismountTo` is a teleport.
    rider.base.forget_known_position();
    position_riders_of(world, passenger);
    // `level.gameEvent(this, ENTITY_DISMOUNT, oldVehicle.position)`, unless the rider is being
    // removed for good.
    if !rider_removed {
        let origin = ridden.map_or(rider_pos, |(_, pos, _)| pos);
        world.post_game_event(
            GameEvent::ENTITY_DISMOUNT,
            origin,
            &GameEventContext::of(EntityRef::Stored(passenger)),
        );
    }
    true
}

/// The vehicle id of `entity`.
pub const fn vehicle(entity: &Entity) -> Option<i32> {
    entity.base.vehicle
}

/// The passenger ids of `entity`, in riding order.
pub fn passengers(entity: &Entity) -> &[i32] {
    &entity.base.passenger_ids
}

/// Whether the stored `vehicle` is in the level and carries `passenger`
/// (`!vehicle.isRemoved() && vehicle.hasPassenger(entity)`).
pub fn carries(world: &dyn BlockWorld, vehicle: i32, passenger: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(vehicle)
        .is_some_and(|v| v.base.is_alive() && v.base.passenger_ids.contains(&passenger))
}

/// The root of `id`'s vehicle chain (a stored entity or a player): `Entity.getRootVehicle`,
/// which walks until nothing rides anything. No loop can exist because mounting refuses one
/// (`mount` and `mount_player` reject a passenger already in the vehicle's chain).
pub fn root_vehicle(world: &dyn BlockWorld, players: &dyn PlayerPort, id: i32) -> i32 {
    let mut root = id;
    loop {
        let next = if players.living(root).is_some() {
            players.vehicle(root)
        } else {
            world
                .context_ref()
                .entities
                .get(root)
                .and_then(|e| e.base.vehicle)
        };
        match next {
            Some(vehicle) => root = vehicle,
            None => return root,
        }
    }
}

/// Positions and ticks the passengers of `vehicle` with Paper's activation (`active`: the
/// vehicle's own tick ran in full).
pub fn tick_passengers(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    vehicle: i32,
    active: bool,
) {
    let riders = world
        .context_ref()
        .entities
        .get(vehicle)
        .map_or_else(Vec::new, |v| v.base.passenger_ids.clone());
    for rider in riders {
        tick_passenger(world, players, vehicle, rider, active);
    }
}

/// `tickPassenger(vehicle, rider)`.
fn tick_passenger(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    vehicle: i32,
    rider: i32,
    active: bool,
) {
    // A player rider is ticked by the application, not by the entity phase. The vehicle
    // side is still reconciled: a mismatched entry is stale, and only it is dropped (the
    // player's valid link to another vehicle is untouched).
    if players.living(rider).is_some() {
        if players.vehicle(rider) != Some(vehicle) {
            drop_passenger(world, vehicle, rider);
        } else if players.shift_key_down(rider) {
            // `Player.rideTick`: a sneaking rider stops riding (the dismount places it) and,
            // once off, lets go of the shift key (Paper), so it stands up.
            if dismount_player(world, players, rider) {
                players.release_sneak(rider);
            }
        } else if carries(world.as_dyn(), vehicle, rider) {
            // `rideTick`: the reset, then `positionRider` (no packet: the client predicts it).
            players.ride_tick(rider);
            position_player_rider(world, players, vehicle, rider);
        }
        return;
    }
    let present = world
        .context_ref()
        .entities
        .get(rider)
        .is_some_and(|r| r.base.is_alive() && r.base.vehicle == Some(vehicle));
    if !present {
        if world.context_ref().entities.get(rider).is_some() {
            dismount(world, rider);
        } else if let Some(v) = world.context().entities.get_mut(vehicle) {
            v.base.passenger_ids.retain(|id| *id != rider);
        }
        return;
    }
    if !world.context_ref().entities.is_ticking(rider) {
        return;
    }
    if let Some(entity) = world.context().entities.get_mut(rider) {
        super::common_tick(&mut entity.base);
        entity.base.motion = Vec3::default();
        if active {
            entity.base.compute_speed();
        }
    }
    let is_mob = matches!(
        world.context_ref().entities.get(rider).map(|e| &e.kind),
        Some(EntityKind::Mob(_))
    );
    if is_mob {
        if active {
            super::mob::tick::tick(world, players, rider);
        } else {
            super::mob::tick::inactive_tick(world, players, rider);
        }
        // `LivingEntity.rideTick`: the fall distance resets.
        if let Some(entity) = world.context().entities.get_mut(rider) {
            entity.base.fall_distance = 0.0;
        }
    } else {
        super::ride_tick(world, players, rider, active);
    }
    if carries(world.as_dyn(), vehicle, rider) {
        position_rider(world, vehicle, rider);
    }
    tick_passengers(world, players, rider, active);
}

/// `positionRider(passenger)` of the stored `vehicle` (see the module documentation).
pub fn position_rider(world: &mut dyn BlockWorld, vehicle: i32, passenger: i32) {
    let store = &world.context_ref().entities;
    let (Some(ridden), Some(rider)) = (store.get(vehicle), store.get(passenger)) else {
        return;
    };
    let index = ridden
        .base
        .passenger_ids
        .iter()
        .position(|id| *id == passenger)
        .unwrap_or(0);
    let animal = matches!(&rider.kind, EntityKind::Mob(mob)
        if mob.species.is_ageable() && !matches!(mob.species, super::mob::species::Species::Slime(_)));
    let count = ridden.base.passenger_ids.len();
    let game_time = world.game_time();
    let point =
        super::mob::kinds::camel::passenger_attachment(ridden, index, count, animal, game_time)
            .or_else(|| super::mob::kinds::happy_ghast::passenger_attachment(ridden, index))
            .or_else(|| super::vehicle::boat::passenger_attachment(ridden, index, count, animal))
            .unwrap_or_else(|| {
                passenger_attachment(ridden, index, super::types::type_name(rider.base.type_id))
            });
    let attach = rotate_y(point, ridden.base.yaw);
    let offset = vehicle_attachment(rider, ridden);
    let pos = Vec3::new(
        ridden.base.pos.x + attach.x - offset.x,
        ridden.base.pos.y + attach.y - offset.y,
        ridden.base.pos.z + attach.z - offset.z,
    );
    let chicken_body = match &ridden.kind {
        EntityKind::Mob(mob) if matches!(mob.species, super::mob::species::Species::Chicken(_)) => {
            Some(mob.mob.body.body_yaw)
        }
        _ => None,
    };
    let Some(rider) = world.context().entities.get_mut(passenger) else {
        return;
    };
    rider.base.pos = pos;
    if let (Some(body), EntityKind::Mob(mob)) = (chicken_body, &mut rider.kind) {
        mob.mob.body.body_yaw = body;
    }
    // `positionRider` goes through `setPos`: the passenger's index entry follows, so a cart
    // that meets a cart carrying a pig also finds the pig (its push on the cart is part of the
    // collision).
    world.context().entities.moved(passenger);
    // M11d BT: `AbstractBoat.positionRider` turns and clamps its passengers.
    crate::entity::vehicle::boat::after_position_rider(world, vehicle, passenger);
}

/// The `getScale` of a stored entity (1 for a kind without an attribute map):
/// `getDimensions` scales its attachments by it.
fn entity_scale(entity: &Entity) -> f32 {
    match &entity.kind {
        EntityKind::Mob(mob) => super::mob::scale_of(mob),
        _ => 1.0,
    }
}

/// A player's `VEHICLE` attachment point height (`Avatar.DEFAULT_VEHICLE_ATTACHMENT`,
/// scaled by the player's `getScale`).
fn player_vehicle_height(scale: f64) -> f64 {
    super::attachments::AVATAR_VEHICLE_HEIGHT * scale
}

/// `positionRider` of a player rider: the vehicle's passenger attachment point (rotated by
/// its yaw) minus the player's own vehicle attachment point (0.6 up) is the player's feet. Moved
/// silently through the port, like `Entity.setPos`.
pub fn position_player_rider(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    vehicle: i32,
    rider: i32,
) {
    let Some(ridden) = world.context_ref().entities.get(vehicle) else {
        return;
    };
    let index = ridden
        .base
        .passenger_ids
        .iter()
        .position(|id| *id == rider)
        .unwrap_or(0);
    let count = ridden.base.passenger_ids.len();
    let game_time = world.game_time();
    let point =
        super::mob::kinds::camel::passenger_attachment(ridden, index, count, false, game_time)
            .or_else(|| super::mob::kinds::happy_ghast::passenger_attachment(ridden, index))
            .or_else(|| super::vehicle::boat::passenger_attachment(ridden, index, count, false))
            .unwrap_or_else(|| passenger_attachment(ridden, index, None));
    let rider_scale = f64::from(players.living(rider).map_or(1.0, |living| living.scale));
    let attach = rotate_y(point, ridden.base.yaw);
    let vehicle_type = ridden.base.type_id;
    let pos = Vec3::new(
        ridden.base.pos.x + attach.x,
        ridden.base.pos.y + attach.y - player_vehicle_height(rider_scale),
        ridden.base.pos.z + attach.z,
    );
    // `ServerPlayer.rideTick`: the riding statistics of the passenger's own move.
    let before = players.position(rider);
    players.move_rider(rider, pos);
    if let Some(before) = before {
        let delta = Vec3::new(pos.x - before.x, pos.y - before.y, pos.z - before.z);
        let name = super::types::type_name(vehicle_type).unwrap_or("");
        if let Some((stat, amount)) = crate::living::tick::riding_stat(name, delta) {
            world.context().award.award_stat(rider, stat, amount);
        }
    }
    // M11d BT: the boat's turn and clamp of its player passenger.
    crate::entity::vehicle::boat::after_position_player_rider(world, players, vehicle, rider);
}

/// Positions the passengers of `vehicle` (and theirs) after it moved (`teleportPassengers`).
fn position_riders_of(world: &mut dyn BlockWorld, vehicle: i32) {
    let riders = world
        .context_ref()
        .entities
        .get(vehicle)
        .map_or_else(Vec::new, |v| v.base.passenger_ids.clone());
    for rider in riders {
        position_rider(world, vehicle, rider);
        position_riders_of(world, rider);
    }
}

/// Whether the record is a baby mob.
fn is_baby(entity: &Entity) -> bool {
    matches!(&entity.kind, EntityKind::Mob(mob) if mob.is_baby())
}

/// `canAddPassenger`: one passenger, a camel up to three (M11c1 MR), a boat two (a chest
/// boat one) while its eye is not in water (M11d BT). `couldAcceptPassenger`
/// is not folded in: [`could_accept_passenger`] answers it.
/// `Entity.couldAcceptPassenger`: markers and ominous item spawners refuse every
/// passenger.
fn could_accept_passenger(vehicle: &Entity) -> bool {
    !matches!(
        super::types::type_name(vehicle.base.type_id),
        Some("minecraft:marker" | "minecraft:ominous_item_spawner")
    )
}

/// `EntityType.canSerialize`: a vehicle of a type that cannot serialize refuses the
/// mount (players, leash knots, lightning bolts, fishing bobbers).
fn type_serializable(vehicle: &Entity) -> bool {
    super::types::info(vehicle.base.type_id).is_none_or(|info| info.serializable)
}

fn can_add_passenger(world: &dyn BlockWorld, vehicle: &Entity) -> bool {
    if let Some(answer) = super::vehicle::boat::can_add_passenger(world, vehicle) {
        return answer;
    }
    let camel = matches!(&vehicle.kind, EntityKind::Mob(mob)
        if super::mob::kinds::camel::state(mob).is_some());
    let happy_ghast = matches!(&vehicle.kind, EntityKind::Mob(mob)
        if super::mob::kinds::happy_ghast::is_happy_ghast(&mob.species));
    if camel {
        vehicle.base.passenger_ids.len() <= super::mob::kinds::camel::MAX_PASSENGERS_BEFORE_ADD
    } else if happy_ghast {
        // M11d HG: up to four riders.
        super::mob::kinds::happy_ghast::can_add_passenger(vehicle.base.passenger_ids.len())
    } else {
        vehicle.base.passenger_ids.is_empty()
    }
}

/// The vehicle's `PASSENGER` attachment point `index` for `passenger` (a type name when the
/// rider is a stored entity), before the yaw rotation: a cart's lowered point for a
/// villager, then the entity types' table (the baby table for a baby vehicle,
/// [`super::attachments`]), and the top of the box for a type without an entry.
fn passenger_attachment(vehicle: &Entity, index: usize, passenger: Option<&str>) -> Vec3 {
    let name = super::types::type_name(vehicle.base.type_id);
    let baby = is_baby(vehicle);
    let scale = f64::from(entity_scale(vehicle));
    // `AbstractMinecart`: a villager or a trader sits at the cart's origin.
    if name.is_some_and(|cart| cart.ends_with("minecart"))
        && matches!(
            passenger,
            Some("minecraft:villager" | "minecraft:wandering_trader")
        )
    {
        return Vec3::default();
    }
    name.and_then(|name| super::attachments::passenger_point(name, index, baby, scale))
        .unwrap_or_else(|| Vec3::new(0.0, f64::from(vehicle.base.height), 0.0))
}

/// The passenger's `VEHICLE` attachment point (`getVehicleAttachmentPoint`; no yaw matters for
/// a vertical point). A spider (or cave spider) sitting on something no wider than itself
/// takes its own lower point.
fn vehicle_attachment(passenger: &Entity, vehicle: &Entity) -> Vec3 {
    let name = super::types::type_name(passenger.base.type_id);
    let baby = is_baby(passenger);
    let scale = entity_scale(passenger);
    let scaled = f64::from(scale);
    match name {
        Some("minecraft:spider") if vehicle.base.width <= passenger.base.width => {
            return Vec3::new(0.0, f64::from(0.3125_f32 * scale), 0.0);
        }
        Some("minecraft:cave_spider") if vehicle.base.width <= passenger.base.width => {
            return Vec3::new(0.0, f64::from(0.21875_f32 * scale), 0.0);
        }
        _ => {}
    }
    name.and_then(|name| super::attachments::vehicle_height(name, baby, scaled))
        .map_or_else(Vec3::default, |y| Vec3::new(0.0, y, 0.0))
}

/// `EntityAttachments.transformPoint`: `point.yRot(−yaw × π / 180)` with `Mth`'s table.
fn rotate_y(point: Vec3, yaw: f32) -> Vec3 {
    let radians = -yaw * (std::f32::consts::PI / 180.0);
    let cos = f64::from(crate::util::mth::cos(radians));
    let sin = f64::from(crate::util::mth::sin(radians));
    Vec3::new(
        point.x * cos + point.z * sin,
        point.y,
        point.z * cos - point.x * sin,
    )
}

/// `getControllingPassenger() instanceof Mob` of a mob record: its first passenger is a mob
/// that can control a vehicle (`canControlVehicle`: not `#non_controlling_rider`, the slimes and
/// cubes), and the vehicle is not `NoAI` (`updateControlFlags` then turns off its move, jump and
/// look goals). A `NoAI` rider still controls; it only runs no AI of its own.
pub fn controlled_by_mob(world: &dyn BlockWorld, vehicle: &Entity) -> bool {
    let EntityKind::Mob(mob) = &vehicle.kind else {
        return false;
    };
    !mob.mob.no_ai
        && vehicle.base.passenger_ids.first().is_some_and(|id| {
            world.context_ref().entities.get(*id).is_some_and(|rider| {
                matches!(rider.kind, EntityKind::Mob(_))
                    && !super::mob::tick::type_tagged(
                        rider.base.type_id,
                        "minecraft:non_controlling_rider",
                    )
            })
        })
}

/// `getControllingPassenger()` of the stored `vehicle` when a mob controls it (M11c1 design
/// 3.4, MR): its first passenger, a mob able to control, while the vehicle is not `NoAI`. The
/// player controllers (saddled striders, pigs, nautiluses, camels) are M11d's.
pub fn controlling_passenger(world: &dyn BlockWorld, vehicle: i32) -> Option<i32> {
    let entity = world.context_ref().entities.get(vehicle)?;
    if !controlled_by_mob(world, entity) {
        return None;
    }
    entity.base.passenger_ids.first().copied()
}

/// A player passenger whose vehicle leaves the level, ejects it or splits
/// (`Entity.setRemoved`, `ejectPassengers`, `SPLIT_ON_DEATH.convert`). The game cannot
/// reach the player port from those places, so the release goes into the entity outbox
/// ([`super::events::EntityEvent::RiderRelease`]), ahead of the vehicle's removal, and
/// the application runs [`release_player`] when it gets there.
#[derive(Debug, Clone, PartialEq)]
pub struct RiderRelease {
    /// The player's entity id.
    pub rider: i32,
    /// The vehicle it rode.
    pub vehicle: i32,
    /// The vehicle's passenger ids after this one left (sent to the rider when the
    /// vehicle is no longer stored).
    pub remaining: Vec<i32>,
    /// The vehicle's active effects (taken from the rider's client with it).
    pub effects: Vec<u32>,
    /// The vehicle's position, where `entity_dismount` is posted once it is gone.
    pub origin: Vec3,
    /// Where the rider goes when the vehicle is no longer stored.
    pub place: ReleasePlace,
    /// The exit events already let the passenger go (a minecart's ejection).
    pub allowed: bool,
}

/// `LivingEntity.dismountVehicle`'s two cases for a vehicle the release cannot look up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ReleasePlace {
    /// The vehicle was still in the level: its dismount location.
    At(Vec3),
    /// The vehicle was removed (or in a portal) at this position: the search around
    /// the rider.
    Removed(Vec3),
}

/// The effects `vehicle` carries, if it is living.
fn vehicle_effects(entity: &Entity) -> Vec<u32> {
    match &entity.kind {
        EntityKind::Mob(mob) => mob.living.effects.ordered_ids(),
        _ => Vec::new(),
    }
}

/// Queues the release of the player passenger `rider` of the stored `vehicle`; `after`
/// is the passenger list once it left.
pub(crate) fn queue_release(
    world: &mut dyn BlockWorld,
    vehicle: i32,
    rider: i32,
    after: Vec<i32>,
    place: ReleasePlace,
    allowed: bool,
) {
    let (origin, effects) = world
        .context_ref()
        .entities
        .get(vehicle)
        .map_or_else(Default::default, |entity| {
            (entity.base.pos, vehicle_effects(entity))
        });
    world
        .context()
        .events
        .entities
        .push(EntityEvent::RiderRelease(Box::new(RiderRelease {
            rider,
            vehicle,
            remaining: after,
            effects,
            origin,
            place,
            allowed,
        })));
}

/// Releases the player of a [`RiderRelease`] that still rides its vehicle. Paper keeps
/// the link to a removed vehicle when a hook cancels and asks again every tick; Plank
/// forces that release, so no player stays linked to an entity that is gone.
pub fn release_player(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    release: &RiderRelease,
) {
    if players.vehicle(release.rider) != Some(release.vehicle) {
        return;
    }
    let ask = (!release.allowed).then_some(true);
    let released = dismount_player_with(world, players, release.rider, ask, Some(release));
    if !released && world.context_ref().entities.get(release.vehicle).is_none() {
        dismount_player_with(world, players, release.rider, Some(false), Some(release));
    }
}

/// A minecart's ejection of the player passenger `rider`: the exit events run now, and a
/// cancel keeps it in the list (Paper's `removePassenger` returns false).
pub(crate) fn eject_player_rider(world: &mut dyn BlockWorld, vehicle: i32, rider: i32) {
    if !dismount_allowed(world.as_dyn(), rider, vehicle, true) {
        return;
    }
    let Some(entity) = world.context().entities.get_mut(vehicle) else {
        return;
    };
    entity.base.passenger_ids.retain(|id| *id != rider);
    entity.base.passengers.clear();
    let after = entity.base.passenger_ids.clone();
    let place = ReleasePlace::Removed(entity.base.pos);
    queue_release(world, vehicle, rider, after, place, true);
}

/// `SPLIT_ON_DEATH.convert`'s detach of a player first rider: the parent is still in
/// the level, so the rider goes to its dismount location (a slime's is the top of its
/// box). The parent's passenger list loses it here.
pub(crate) fn detach_player_rider(world: &mut dyn BlockWorld, vehicle: i32, rider: i32) {
    let Some(entity) = world.context_ref().entities.get(vehicle) else {
        return;
    };
    let pos = entity.base.pos;
    let top = entity.base.bounding_box()[4];
    let after: Vec<i32> = entity
        .base
        .passenger_ids
        .iter()
        .copied()
        .filter(|id| *id != rider)
        .collect();
    let portal =
        crate::blocks::families::state::in_tag(world.state(block_of(pos)), "minecraft:portals");
    let place = if portal {
        ReleasePlace::Removed(pos)
    } else {
        ReleasePlace::At(Vec3::new(pos.x, top, pos.z))
    };
    queue_release(world, vehicle, rider, after, place, false);
    drop_passenger(world, vehicle, rider);
}

/// `Entity.setRemoved`'s riding part for the stored `id` about to leave the level: a
/// destroyed entity (`destroy`) stops riding, and every passenger stops riding it, in
/// list order (a player rider through [`RiderRelease`]).
pub fn on_removing(world: &mut dyn BlockWorld, id: i32, destroy: bool) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let vehicle = entity.base.vehicle;
    let pos = entity.base.pos;
    let riders = entity.base.passenger_ids.clone();
    if destroy && let Some(vehicle) = vehicle {
        if let Some(v) = world.context().entities.get_mut(vehicle) {
            v.base.passenger_ids.retain(|p| *p != id);
        }
        if let Some(e) = world.context().entities.get_mut(id) {
            e.base.vehicle = None;
        }
        got_up(world, vehicle);
    }
    for (index, rider) in riders.iter().enumerate() {
        if world.context_ref().entities.get(*rider).is_none() {
            let after = riders[index + 1..].to_vec();
            queue_release(world, id, *rider, after, ReleasePlace::Removed(pos), false);
        }
    }
    for rider in riders {
        dismount_with(world, rider, true);
    }
}

/// [`on_removing`] for a level that has players (M11d SK-R): its player riders are unlinked
/// from the [`PlayerPort`] side first, and the stored riders are then [`on_removing`]'s.
/// A stale vehicle-side entry only loses that entry: the player's link to another vehicle
/// is never cleared. `destroy` keeps `on_removing`'s meaning (whether `id` itself detaches
/// from its own vehicle); its riders are unlinked either way, as `on_removing` does for
/// stored ones. The call site is a later slice: `remove_entity` has no player port, so this
/// is wired when the app removes vehicles.
pub fn on_removing_with_players(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    destroy: bool,
) {
    let riders = world
        .context_ref()
        .entities
        .get(id)
        .map_or_else(Vec::new, |e| e.base.passenger_ids.clone());
    for rider in riders {
        if players.living(rider).is_some() && unlink_player(world, players, id, rider) {
            // `ServerPlayer.removeVehicle`: the vehicle's passenger list, now without the
            // rider, goes to the rider's own client.
            let passengers = world
                .context_ref()
                .entities
                .get(id)
                .map_or_else(Vec::new, |ridden| ridden.base.passenger_ids.clone());
            players.send_passengers(rider, id, &passengers);
        }
    }
    on_removing(world, id, destroy);
}

#[cfg(test)]
mod tests;
