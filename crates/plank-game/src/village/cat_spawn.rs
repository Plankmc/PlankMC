//! The cat spawner (M11e SK-W): `CatSpawner`'s rules and constants, neutral until SP.
//!
//! The source ticks every 1200 ticks: it picks a random player, draws a spawn offset 8 to 31
//! blocks on each axis (magnitude then sign), requires the area's chunks, a valid cat spawn
//! position, and then either a village (more than four occupied homes in 48 blocks and fewer
//! than five cats in the inflated box, the cat not persistent) or a cat-spawning structure
//! (no cat in 16 blocks, the cat persistent). The draws and the spawning are SP's; the
//! neutral tick below draws nothing and spawns nothing.

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `CatSpawner.TICK_DELAY`: ticks between two attempts.
pub const TICK_DELAY: i32 = 1200;
/// The chunk margin an attempt requires loaded around the spawn position.
pub const CHUNK_DELTA: i32 = 10;
/// The smallest spawn offset magnitude (`8 + nextInt(24)` is 8 to 31).
pub const MIN_OFFSET: i32 = 8;
/// The spread of the offset magnitude (`nextInt(24)`).
pub const OFFSET_SPREAD: i32 = 24;
/// The village search radius for occupied homes.
pub const VILLAGE_SEARCH_RADIUS: i32 = 48;
/// How many occupied homes a village needs (the source requires more than four).
pub const MIN_OCCUPIED_HOMES: i64 = 4;
/// How many cats a village may have (the source spawns below five).
pub const MAX_CATS: usize = 5;
/// The vertical inflation of the cat search boxes.
pub const CAT_SEARCH_Y: f64 = 8.0;
/// The hut search radius.
pub const HUT_SEARCH_RADIUS: i32 = 16;

/// `CatSpawner.tick`: the cats it spawned, and the state it changed. Neutral: no draw, no
/// spawn, no change to `next_tick` until SP fills it.
pub fn cat_spawner_tick(world: &mut dyn BlockWorld, next_tick: &mut i32) -> i32 {
    let _ = (world, next_tick);
    0
}

/// The spawn position `pos` offset by a drawn magnitude and sign, as the source builds it
/// (`pos.offset(x, 0, z)`).
pub fn offset(pos: BlockPos, x: i32, z: i32) -> BlockPos {
    BlockPos::new(pos.x + x, pos.y, pos.z + z)
}
