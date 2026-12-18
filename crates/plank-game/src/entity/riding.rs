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
//! * [`ridden_drive`] is the kind's steering of a controlled mob: `getRiddenInput` and
//!   `getRiddenSpeed` (the hooks in [`super::mob::kinds`]). [`super::mob::tick`] uses it
//!   instead of the mob's own AI drive, after the kind's `tickRidden`.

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
    /// The rider's look pitch, not part of the packet: [`ridden_drive`] fills it from the
    /// controlling player's facts before the kind's `ridden_input` reads it (the nautilus
    /// steers up and down by it).
    pub rider_pitch: f32,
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

/// The stored input of the player controlling `vehicle`: empty when no player controls it.
pub fn rider_input_of(world: &dyn BlockWorld, players: &dyn PlayerPort, vehicle: i32) -> RideInput {
    controlling_player(world, players, vehicle)
        .map_or_else(RideInput::default, |player| players.ride_input(player))
}

/// `getRiddenSpeed(controller)` of the stored mob `id` now (after its `tickRidden`): `None`
/// for a mob no player controls.
pub fn ridden_speed_of(world: &dyn BlockWorld, players: &dyn PlayerPort, id: i32) -> Option<f32> {
    let rider = controlling_player(world, players, id)?;
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    let sprinting =
        super::mob::steer::player_facts(world, rider).is_some_and(|facts| facts.sprinting);
    Some(super::mob::kinds::ridden_speed(mob, sprinting))
}

/// A controlled mob's steering for one travel tick (`getRiddenInput` and `getRiddenSpeed`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiddenDrive {
    /// The controlling player.
    pub rider: i32,
    /// `(xxa, yya, zza)` from the kind's ridden input.
    pub input: Vec3,
    /// The kind's ridden speed.
    pub speed: f32,
    /// Whether the rider holds the jump key.
    pub jumping: bool,
}

/// The ridden steering of the stored mob `id` when a player controls it: the rider's stored
/// input through the kind's `ridden_input` and `ridden_speed` hooks; `None` for a mob no
/// player controls.
pub fn ridden_drive(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
) -> Option<RiddenDrive> {
    let rider = controlling_player(world, players, id)?;
    let mut input = players.ride_input(rider);
    input.rider_pitch = players.living(rider).map_or(0.0, |living| living.pitch);
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    Some(RiddenDrive {
        rider,
        input: super::mob::kinds::ridden_input(mob, input, world.game_time()),
        speed: super::mob::kinds::ridden_speed(
            mob,
            super::mob::steer::player_facts(world, rider).is_some_and(|facts| facts.sprinting),
        ),
        jumping: input.jump,
    })
}

/// `PlayerRideableJumping.getPlayerJumpPendingScale`: the vanilla jump charge curve (below
/// 90 it scales linearly from 0.4, at 90 and above it is full).
#[allow(clippy::cast_precision_loss, reason = "the charge is 0 to 100")]
pub fn jump_pending_scale(power: i32) -> f32 {
    if power >= 90 {
        1.0
    } else {
        0.4 + 0.4 * power.max(0) as f32 / 90.0
    }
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
    kinds::on_player_jump(&mut cx, power);
    kinds::handle_start_jump(&mut cx, jump_pending_scale(power));
    true
}

/// Whether the stored `id` is a mob.
fn is_mob(world: &dyn BlockWorld, id: i32) -> bool {
    matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Mob(_))
    )
}

#[cfg(test)]
mod tests;
