//! Vehicles (M11d SK-V): the boat and minecart record, its NBT codec and, in later
//! slices, its tick, colliders and leash data.
//!
//! The M10 static entity kept a vehicle as an opaque stored compound. This module gives
//! boats, chest boats, rafts and the seven minecart kinds a typed record that models the
//! keys Plank simulates, while the stored compound is kept so unmodeled keys (a leash, a
//! furnace's fuel, a spawner's data, Paper's own keys), unusual tag types and the stored
//! key order are written back unchanged (D9 of M10).
//!
//! * [`record`]: [`Vehicle`], [`VehicleKind`], the family data and the container data.
//! * [`nbt`](mod@nbt): the disk codec, [`decode`](nbt::decode) and [`encode`](nbt::encode).
//!
//! Tranche A ships the record and the codec only: the active dispatch, tracking, tick,
//! colliders and leash behaviour stay with the later SK-V slices and with BT, MC, MH and
//! LD.

pub mod nbt;
pub mod record;

pub use record::{
    BoatData, BoatWood, ContainerData, MinecartData, MinecartKind, Vehicle, VehicleData,
    VehicleKind,
};
