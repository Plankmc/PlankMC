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
