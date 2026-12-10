//! The riding core (M11d SK-R): the player's movement keys as a rider, the controlling
//! passenger rule and the steering of a ridden mob.
//!
//! * [`RideInput`] is the player-input packet's key state (forward, backward, left, right,
//!   jump, sneak, sprint) with vanilla's `xxa`/`zza` mapping. The application stores it on the
//!   player through [`PlayerPort::set_ride_input`] when the packet arrives
//!   ([`on_player_input`]).
//! * [`controlling_player`] is `getControllingPassenger() instanceof Player`: the first
//!   passenger of a stored vehicle when it is a player and the vehicle is not a `NoAI` mob.
//!   The M11c1 mob controller ([`super::mount::controlling_passenger`]) stays the rule for a
//!   mob rider; the kind-specific gates (a saddle, an on-a-stick item, a harness) refine the
//!   player form in the riding packages.
//! * [`rider_input_of`] reads that player's stored input.
//! * [`ridden_drive`] is the kind's steering of a controlled mob: `getRiddenInput` and
//!   `getRiddenSpeed` (the hooks in [`super::mob::kinds`]). [`super::mob::tick`] uses it
//!   instead of the mob's own AI drive, after the kind's `tickRidden`.

use plank_types::Vec3;

use super::EntityKind;
use super::players::PlayerPort;
use crate::world::BlockWorld;

/// The movement keys a player holds, as the player-input packet reports them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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

/// `getControllingPassenger() instanceof Player`: the first passenger of the stored `vehicle`
/// when it is a player of the level and the vehicle can be controlled.
///
/// A `NoAI` mob has no controller (vanilla's `Mob.getControllingPassenger` refuses it). The
/// kind-specific gates of the riding packages refine this form; the M11c1 mob rule is not
/// changed here.
pub fn controlling_player(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    vehicle: i32,
) -> Option<i32> {
    let entity = world.context_ref().entities.get(vehicle)?;
    if !entity.base.is_alive() {
        return None;
    }
    let first = *entity.base.passenger_ids.first()?;
    players.living(first)?;
    if let EntityKind::Mob(mob) = &entity.kind
        && mob.mob.no_ai
    {
        return None;
    }
    Some(first)
}

/// The stored input of the player controlling `vehicle`: empty when no player controls it.
pub fn rider_input_of(world: &dyn BlockWorld, players: &dyn PlayerPort, vehicle: i32) -> RideInput {
    controlling_player(world, players, vehicle)
        .map_or_else(RideInput::default, |player| players.ride_input(player))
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
    let input = players.ride_input(rider);
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    Some(RiddenDrive {
        rider,
        input: super::mob::kinds::ridden_input(mob, input),
        speed: super::mob::kinds::ridden_speed(mob),
        jumping: input.jump,
    })
}

#[cfg(test)]
mod tests;
