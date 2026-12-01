//! Small utilities the game rules share.
//!
//! * [`java_hash`]: Java `HashSet<BlockPos>` / `HashMap<BlockPos, _>` iteration order (M9
//!   design D24), where vanilla's update order depends on it.
//! * [`java_random`]: `java.util.Random`, the level's entity random (M10 design D3).
//! * [`mth`]: vanilla's `Mth.atan2` approximation.
//! * [`uuid`]: `Mth.createInsecureUUID` (M11a design D1).

pub mod java_hash;
pub mod java_random;
pub mod mth;
pub mod uuid;
