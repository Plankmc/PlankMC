//! Fire (M9b design D20–D22; package FI): fire and soul fire (placement state, survival,
//! the scheduled tick that ages, burns out and spreads, rain, `infiniburn`), lava ignition
//! ([`crate::fluids::lava::random_tick`]), fire starters (flint and steel, fire charges, the
//! dispenser's flint and steel), TNT left as it is, and nether portals (lighting a frame, the
//! portal block's survival).
//!
//! * [`place`]: the fire family (placement, survival, shape updates), `onPlace` (portal
//!   lighting) and breaking fire (level event 1009);
//! * [`tick`]: fire's scheduled tick;
//! * [`portal`]: the nether portal's family and random tick;
//! * [`starter`]: flint and steel and fire charges used on blocks, TNT clicked with them.

pub mod place;
pub mod portal;
pub mod starter;
pub mod tick;
