//! Vehicles (M11d SK-V): the boat and minecart record, its NBT codec and its tick, damage
//! and collider seams.
//!
//! The M10 static entity kept a vehicle as an opaque stored compound. This module gives
//! boats, chest boats, rafts and the seven minecart kinds a typed record that models the
//! keys Plank simulates, while the stored compound is kept so unmodeled keys (a leash, a
//! furnace's fuel, a spawner's data, Paper's own keys), unusual tag types and the stored
//! key order are written back unchanged (D9 of M10).
//!
//! * [`record`]: [`Vehicle`], [`VehicleKind`], the family data and the container data.
//! * [`boat`]: the boat's family physics (BT).
//! * [`nbt`](mod@nbt): the disk codec, [`decode`](nbt::decode) and [`encode`](nbt::encode).
//! * [`tick`]: the shared tick prologue, the damage rules and the hook surface for BT/MC.
//!
//! The family physics (boats floating, minecarts on rails) and the leash behaviour are BT,
//! MC and LD.

use crate::entity::EntityKind;
use crate::entity::players::PlayerPort;
use crate::world::BlockWorld;

pub mod boat;
pub mod minecart;
pub mod nbt;
pub mod rail;
pub mod record;
pub mod tick;

#[cfg(test)]
mod tests;

pub use record::{
    BoatData, BoatStatus, BoatWood, ContainerData, MinecartData, MinecartKind, Vehicle,
    VehicleData, VehicleKind,
};
pub use tick::VehicleCtx;

/// `Entity.interact` of the stored boat or minecart `id` for the player `player` (the mount
/// part of the right-click, shared by BT and MC): whether the player rides afterwards.
///
/// A rideable minecart takes a player unless sneaking or already carrying one
/// (`Minecart.interact`); a boat takes up to its seats unless sneaking or out of control for
/// 60 ticks (`AbstractBoat.interact`). The container vehicles' menus are the container
/// package's, so they answer `false` here.
pub fn interact(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    player: i32,
    sneaking: bool,
) -> bool {
    let Some(vehicle) = world.context_ref().entities.get(id) else {
        return false;
    };
    let EntityKind::Vehicle(record) = &vehicle.kind else {
        return false;
    };
    match record.kind {
        VehicleKind::Minecart(MinecartKind::Rideable) => {
            if sneaking || !vehicle.base.passenger_ids.is_empty() {
                return false;
            }
        }
        VehicleKind::Minecart(_) => return false,
        VehicleKind::Boat { .. } => {
            if sneaking {
                return false;
            }
            let out_of_control = match &record.data {
                VehicleData::Boat(data) => data.out_of_control_ticks,
                VehicleData::Minecart(_) => 0.0,
            };
            if out_of_control >= 60.0 {
                return false;
            }
        }
    }
    crate::entity::mount::mount_player(world, players, player, id)
}
