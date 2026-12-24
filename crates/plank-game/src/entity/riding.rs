//! The riding core (M11d SK-R): the player's movement keys as a rider, the controlling
//! passenger rule and the steering of a ridden mob.
//!
//! * [`RideInput`] is the player-input packet's key state (forward, backward, left, right,
//!   jump, sneak, sprint) with vanilla's `xxa`/`zza` mapping. The application stores it on the
//!   player through [`PlayerPort::set_ride_input`] when the packet arrives
//!   ([`on_player_input`]).
//! * [`controlling_player`] is `getControllingPassenger() instanceof Player`: the first
//!   passenger of a boat, or of a mob family whose override lets a player steer it (a saddle,
//!   an on-a-stick item, a harness); a minecart and every other entity have no player
//!   controller. The M11c1 mob controller ([`super::mount::controlling_passenger`]) stays
//!   the rule for a mob rider; `Mob`'s `NoAI` gate belongs to that fallback only, since an
//!   override answers before it.
//! * [`rider_input_of`] reads that player's stored input.
//! * A mob a player steers is simulated by that player's client: [`super::mob::tick`] runs
//!   only the kind's `tickRidden` for it (no AI, no travel, no motion).

use plank_data::shapes::Aabb;
use plank_types::Vec3;

use super::EntityKind;
use super::mob::{MobCtx, kinds};
use super::players::PlayerPort;
use crate::world::BlockWorld;

/// The movement keys a player holds, as the player-input packet reports them.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent input keys"
)]
pub struct RideInput {
    /// The forward key.
    pub forward: bool,
    /// The backward key.
    pub backward: bool,
    /// The left key.
    pub left: bool,
    /// The right key.
    pub right: bool,
    /// The jump key.
    pub jump: bool,
    /// The sneak key (also the dismount key).
    pub sneak: bool,
    /// The sprint key.
    pub sprint: bool,
}

impl RideInput {
    /// `xxa`: the strafe input, right minus left.
    #[allow(clippy::cast_precision_loss, reason = "0 or ±1")]
    pub const fn xxa(&self) -> f32 {
        (self.right as i32 - self.left as i32) as f32
    }

    /// `zza`: the forward input, forward minus backward.
    #[allow(clippy::cast_precision_loss, reason = "0 or ±1")]
    pub const fn zza(&self) -> f32 {
        (self.forward as i32 - self.backward as i32) as f32
    }
}

/// Stores the player-input packet's key state for `player` (`ServerPlayer.setLastClientInput`
/// of the riding part): the rider travel reads it back.
pub fn on_player_input(players: &mut dyn PlayerPort, player: i32, input: RideInput) {
    players.set_ride_input(player, input);
}

/// `getControllingPassenger() instanceof Player` of the stored `vehicle`: the official
/// per-class rule with a player as the answer.
///
/// * a boat or chest boat: its first passenger when that is a player;
/// * a mob: only a family whose `getControllingPassenger` lets a player steer it (a saddled
///   horse family or nautilus, a saddled pig or strider whose rider holds the steering item,
///   a happy ghast with its harness and not on the still timeout);
/// * every other entity, minecarts included: never.
///
/// `NoAI` does not stop a player controller (the player override comes before the mob one:
/// `AbstractHorse.getControllingPassenger` does not reach `Mob`'s method, the only one that
/// asks `isNoAi`), and the rule has no alive test. The M11c1 mob rule
/// ([`super::mount::controlling_passenger`]) is not changed here.
pub fn controlling_player(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    vehicle: i32,
) -> Option<i32> {
    let entity = world.context_ref().entities.get(vehicle)?;
    let first = *entity.base.passenger_ids.first()?;
    players.living(first)?;
    player_controller(world, entity, first)
}

/// [`controlling_player`] for a level whose players are read as facts (no [`PlayerPort`]):
/// the same rule, for the block contact pass.
pub fn controlling_player_of_level(world: &dyn BlockWorld, vehicle: i32) -> Option<i32> {
    let entity = world.context_ref().entities.get(vehicle)?;
    let first = *entity.base.passenger_ids.first()?;
    world
        .players()
        .iter()
        .find(|facts| facts.entity_id == first)?;
    player_controller(world, entity, first)
}

/// [`controlling_player`] over the level's player facts instead of a port: the same rule
/// for callers that have only a [`BlockWorld`] (an explosion reads its victims' controller
/// after their hurt). The vehicle's kind-specific gates read the rider's hands from
/// [`BlockWorld::players`]; a rider that is not in the facts is no controller, and a vehicle
/// already removed answers none.
pub fn controlling_player_in(world: &dyn BlockWorld, vehicle: i32) -> Option<i32> {
    let entity = world.context_ref().entities.get(vehicle)?;
    if !entity.base.is_alive() {
        return None;
    }
    let first = *entity.base.passenger_ids.first()?;
    super::mob::steer::player_facts(world, first)?;
    player_controller(world, entity, first)
}

/// `onClimbable` of the stored mob `id` (`false` for any other entity).
pub fn on_climbable(world: &dyn BlockWorld, id: i32) -> bool {
    world.context_ref().entities.get(id).is_some_and(|entity| {
        matches!(&entity.kind, EntityKind::Mob(mob)
            if super::mob::kinds::spider::climbable_override(mob)
                .unwrap_or_else(|| crate::living::travel::on_climbable(world, entity.base.pos)))
    })
}

/// `Entity.getKnownMovement` of the stored entity `id`: the movement the client of the
/// player that steers it reported, else its delta movement; a minecart's is held to 0.4 a
/// horizontal axis (`OldMinecartBehavior.getKnownMovement`).
pub fn known_movement(world: &dyn BlockWorld, id: i32) -> Vec3 {
    let rider = controlling_player_in(world, id)
        .and_then(|player| super::mob::steer::player_facts(world, player));
    let Some(entity) = world.context_ref().entities.get(id) else {
        return Vec3::ZERO;
    };
    let movement = rider.map_or(entity.base.motion, |facts| facts.known_movement);
    match &entity.kind {
        EntityKind::Vehicle(vehicle) if vehicle.minecart().is_some() => Vec3::new(
            movement.x.clamp(-0.4, 0.4),
            movement.y,
            movement.z.clamp(-0.4, 0.4),
        ),
        _ => movement,
    }
}

/// `ServerPlayer.getKnownMovement` of `player`, riding `vehicle`, whose own client movement
/// is `own`: a passenger that does not steer its vehicle moves as the vehicle does.
pub fn player_known_movement(
    world: &dyn BlockWorld,
    player: i32,
    vehicle: Option<i32>,
    own: Vec3,
) -> Vec3 {
    match vehicle {
        Some(vehicle) if controlling_player_in(world, vehicle) != Some(player) => {
            known_movement(world, vehicle)
        }
        _ => own,
    }
}

/// `Entity.getKnownSpeed` of the stored entity `id`: the movement the client of the player
/// that steers it reported, else its `lastKnownSpeed` (no minecart clamp: that one belongs
/// to the known movement).
pub fn known_speed(world: &dyn BlockWorld, id: i32) -> Vec3 {
    let rider = controlling_player_in(world, id)
        .and_then(|player| super::mob::steer::player_facts(world, player));
    match rider {
        Some(facts) => facts.known_movement,
        None => world
            .context_ref()
            .entities
            .get(id)
            .map_or(Vec3::ZERO, |entity| entity.base.last_known_speed()),
    }
}

/// `ServerPlayer.getKnownSpeed` of `player`, riding `vehicle`, whose own client movement is
/// `own`: a passenger that does not steer its vehicle has the vehicle's known speed.
pub fn player_known_speed(
    world: &dyn BlockWorld,
    player: i32,
    vehicle: Option<i32>,
    own: Vec3,
) -> Vec3 {
    match vehicle {
        Some(vehicle) if controlling_player_in(world, vehicle) != Some(player) => {
            known_speed(world, vehicle)
        }
        _ => own,
    }
}

/// The class part of `getControllingPassenger` once `first` is known to be a player: a boat
/// answers its first player passenger, a mob only through its kind gate (a saddle, an
/// on-a-stick item, a harness), and every other entity never. The `NoAI` gate is `Mob`'s own
/// method, which a kind's override answers before reaching, so it is not asked here.
fn player_controller(world: &dyn BlockWorld, entity: &super::Entity, first: i32) -> Option<i32> {
    match &entity.kind {
        EntityKind::Vehicle(vehicle) if vehicle.boat().is_some() => Some(first),
        EntityKind::Mob(mob) => {
            // The kind gates read the player's hands from the level's player facts.
            let hands = super::mob::steer::player_facts(world, first)
                .map_or([plank_items::ItemId::AIR; 2], |facts| facts.hands);
            super::mob::kinds::player_controls(mob, &hands).then_some(first)
        }
        _ => None,
    }
}

/// The motion the server holds for a player riding a vehicle: the level zeroes it before the
/// rider's tick, and the player's own tick then leaves one tick of gravity and drag.
pub(crate) const RIDING_PLAYER_MOTION: Vec3 = Vec3::new(0.0, -0.078_400_001_525_878_9, 0.0);

/// The stored input of the player controlling `vehicle`: empty when no player controls it.
pub fn rider_input_of(world: &dyn BlockWorld, players: &dyn PlayerPort, vehicle: i32) -> RideInput {
    controlling_player(world, players, vehicle)
        .map_or_else(RideInput::default, |player| players.ride_input(player))
}

/// `ServerGamePacketListenerImpl.handlePlayerCommand`'s riding-jump actions for `player`:
/// `START_RIDING_JUMP` stores the charge (0 to 100) and, on a jumpable controlled mob, runs
/// the kind's `onPlayerJump` and `handleStartJump`; `STOP_RIDING_JUMP` clears it and runs
/// `handleStopJump`. Whether a jump hook ran.
#[allow(clippy::cast_precision_loss, reason = "the charge is 0 to 100")]
pub fn on_jump_command(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    player: i32,
    start: bool,
    power: i32,
) -> bool {
    // `getControlledVehicle`: the player directly controls what it rides.
    let controlled = players
        .vehicle(player)
        .filter(|vehicle| controlling_player(world.as_dyn(), &*players, *vehicle) == Some(player));
    if !start {
        players.set_jump_power(player, 0.0);
        let Some(vehicle) = controlled else {
            return false;
        };
        if !is_mob(world, vehicle) {
            return false;
        }
        let mut cx = MobCtx {
            world,
            players,
            id: vehicle,
        };
        kinds::handle_stop_jump(&mut cx);
        return true;
    }
    let power = power.clamp(0, 100);
    players.set_jump_power(player, power as f32);
    let Some(vehicle) = controlled else {
        return false;
    };
    let can = matches!(
        world.context_ref().entities.get(vehicle).map(|e| &e.kind),
        Some(EntityKind::Mob(mob)) if kinds::can_jump(mob)
    );
    if power <= 0 || !can {
        return false;
    }
    let mut cx = MobCtx {
        world,
        players,
        id: vehicle,
    };
    kinds::handle_start_jump(&mut cx);
    true
}

/// Whether the stored `id` is a mob.
fn is_mob(world: &dyn BlockWorld, id: i32) -> bool {
    matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Mob(_))
    )
}

/// The area a player touches entities in (`Player.aiStep`): its box grown by (1, 0.5, 1), or
/// for a rider of a vehicle still in the level both boxes joined and grown sideways only.
#[must_use]
pub fn pickup_area(player: Aabb, vehicle: Option<Aabb>) -> Aabb {
    let (mut area, up) = (player, if vehicle.is_some() { 0.0 } else { 0.5 });
    if let Some(vehicle) = vehicle {
        for axis in 0..3 {
            area[axis] = area[axis].min(vehicle[axis]);
            area[axis + 3] = area[axis + 3].max(vehicle[axis + 3]);
        }
    }
    [
        area[0] - 1.0,
        area[1] - up,
        area[2] - 1.0,
        area[3] + 1.0,
        area[4] + up,
        area[5] + 1.0,
    ]
}

#[cfg(test)]
mod tests;
