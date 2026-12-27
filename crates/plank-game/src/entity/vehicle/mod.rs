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
pub mod command_minecart;
pub mod furnace_minecart;
pub mod hopper_minecart;
pub mod minecart;
pub mod minecart_container;
pub mod nbt;
pub mod rail;
pub mod record;
pub mod spawner_minecart;
pub mod tick;
pub mod tnt_minecart;

#[cfg(test)]
mod leash_tests;
#[cfg(test)]
mod tests;

pub use record::{
    BoatData, BoatStatus, BoatWood, ContainerData, MinecartData, MinecartKind, Vehicle,
    VehicleData, VehicleKind,
};
pub use tick::VehicleCtx;

/// What a right-click on a vehicle did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// Nothing happened (no swing).
    Pass,
    /// The player mounted the vehicle (swing).
    Mounted,
    /// The hand item was accepted and is consumed (swing).
    ItemUsed,
    /// The click succeeded without consuming anything (swing).
    Clicked,
    /// A container cart's menu must open (the container package's; no swing by itself).
    OpenContainer,
    /// A command block cart's editor click: the application consumes it for a player
    /// with the command-block right. The client editor opens from the cart's synched
    /// data, and its edits come back as `set_command_minecart`.
    CommandBlock,
}

/// `Entity.interact` of the stored boat or minecart `id` for the player `player` (the shared
/// app interact path of BT and MC), with the stack in the clicking hand.
///
/// A rideable minecart takes a player unless sneaking or already carrying one
/// (`Minecart.interact`); a boat takes up to its seats unless sneaking or out of control for
/// 60 ticks (`AbstractBoat.interact`); a furnace minecart takes a furnace-fuel item
/// (`MinecartFurnace.interact`); a chest or hopper minecart asks the app to open its container
/// menu; a command block cart asks it for the game-master editor click.
pub fn interact(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    player: i32,
    sneaking: bool,
    stack: &plank_items::ItemStack,
) -> Use {
    let Some(vehicle) = world.context_ref().entities.get(id) else {
        return Use::Pass;
    };
    let EntityKind::Vehicle(record) = &vehicle.kind else {
        return Use::Pass;
    };
    match record.kind {
        VehicleKind::Minecart(MinecartKind::Rideable) => {
            if sneaking || !vehicle.base.passenger_ids.is_empty() {
                return Use::Pass;
            }
        }
        VehicleKind::Minecart(MinecartKind::Furnace) => {
            let interacting_pos = players
                .living(player)
                .map_or(plank_types::Vec3::ZERO, |p| p.feet);
            return if furnace_minecart::add_fuel(world, id, interacting_pos, stack.item()) {
                Use::ItemUsed
            } else {
                Use::Clicked
            };
        }
        // The container carts open their menu for anyone, sneaking or not
        // (`interactWithContainerVehicle`); the app performs the opening.
        VehicleKind::Minecart(MinecartKind::Chest | MinecartKind::Hopper) => {
            return Use::OpenContainer;
        }
        // The command block cart's use needs the player's game-master rights: the app has them.
        VehicleKind::Minecart(MinecartKind::CommandBlock) => return Use::CommandBlock,
        VehicleKind::Minecart(_) => return Use::Pass,
        VehicleKind::Boat { .. } => {
            if sneaking {
                return Use::Pass;
            }
            let out_of_control = match &record.data {
                VehicleData::Boat(data) => data.out_of_control_ticks,
                VehicleData::Minecart(_) => 0.0,
            };
            if out_of_control >= 60.0 {
                return Use::Pass;
            }
        }
    }
    if crate::entity::mount::mount_player(world, players, player, id) {
        Use::Mounted
    } else {
        Use::Pass
    }
}
