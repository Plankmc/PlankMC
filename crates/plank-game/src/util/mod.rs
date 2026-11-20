//! Small utilities the game rules share.
//!
//! * [`java_hash`]: Java `HashSet<BlockPos>` / `HashMap<BlockPos, _>` iteration order (M9
//!   design D24), where vanilla's update order depends on it.

pub mod java_hash;
