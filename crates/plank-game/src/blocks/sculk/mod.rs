//! The sculk family (M11c2 SC): the sculk blocks that spread, and the sensor, shrieker and
//! catalyst blocks.
//!
//! # Pieces
//!
//! * [`spreader`]: vanilla's `SculkSpreader` and its `ChargeCursor` (the charge cursors a
//!   catalyst keeps), with the exact draw order of a cursor step.
//! * [`vein`]: the multiface spreader of sculk veins and the vein rules of
//!   `SculkVeinBlock`.
//! * [`block`]: `SculkBlock`'s charge rule and growth.
//! * [`sensor`], [`shrieker`], [`catalyst`]: the block rules of the four block entities (the
//!   live records are in [`crate::block_entity::sculk`]).
//!
//! # The behaviour seam
//!
//! [`SculkBehaviour`] is vanilla's interface: the spreader asks the block under a cursor
//! what to do with its charge. Every block has one: the sculk block, the sculk vein, and
//! the default (an anonymous class in vanilla) for everything else.

pub mod block;
pub mod catalyst;
pub mod sensor;
pub mod shrieker;
pub mod spreader;
pub mod vein;
pub mod warden;

pub use spreader::{ChargeCursor, FaceSet, SHRIEKER_PLACEMENT_RATE, SculkSpreader, decay_penalty};

use plank_types::BlockPos;

use crate::loot::random::RandomSource;
use crate::world::{BlockWorld, Direction};

use crate::blocks::families::state::name;

/// `minecraft:sculk`.
pub const SCULK: &str = "minecraft:sculk";
/// `minecraft:sculk_vein`.
pub const SCULK_VEIN: &str = "minecraft:sculk_vein";
/// `minecraft:sculk_catalyst`.
pub const SCULK_CATALYST: &str = "minecraft:sculk_catalyst";
/// `minecraft:sculk_sensor`.
pub const SCULK_SENSOR: &str = "minecraft:sculk_sensor";
/// `minecraft:calibrated_sculk_sensor`.
pub const CALIBRATED_SCULK_SENSOR: &str = "minecraft:calibrated_sculk_sensor";
/// `minecraft:sculk_shrieker`.
pub const SCULK_SHRIEKER: &str = "minecraft:sculk_shrieker";

/// Whether `state` is a sculk sensor or a calibrated one.
pub fn is_sensor(state: u16) -> bool {
    matches!(name(state), SCULK_SENSOR | CALIBRATED_SCULK_SENSOR)
}

/// Whether `state` is a calibrated sculk sensor.
pub fn is_calibrated(state: u16) -> bool {
    name(state) == CALIBRATED_SCULK_SENSOR
}

/// Whether `state` is a sculk shrieker.
pub fn is_shrieker(state: u16) -> bool {
    name(state) == SCULK_SHRIEKER
}

/// Whether `state` is a sculk catalyst.
pub fn is_catalyst(state: u16) -> bool {
    name(state) == SCULK_CATALYST
}

/// Whether `state` is a sculk block.
pub fn is_sculk(state: u16) -> bool {
    name(state) == SCULK
}

/// Whether `state` is a sculk vein.
pub fn is_vein(state: u16) -> bool {
    name(state) == SCULK_VEIN
}

/// The blocks whose block entity ticks, hears or spreads (sensor, shrieker, catalyst).
pub fn handles_block_entity(state: u16) -> bool {
    is_sensor(state) || is_shrieker(state) || is_catalyst(state)
}

/// A scheduled block tick of a sculk family block.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if is_sensor(state) {
        sensor::tick(world, state, pos);
    } else if is_shrieker(state) {
        shrieker::tick(world, state, pos);
    } else if is_catalyst(state) {
        catalyst::tick(world, state, pos);
    }
}

/// An entity standing on a sculk family block.
pub fn step_on(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    entity: crate::entity::EntityRef,
) {
    if is_sensor(state) {
        sensor::step_on(world, state, pos, entity);
    } else if is_shrieker(state) {
        shrieker::step_on(world, state, pos, entity);
    }
}

/// The sculk family's behaviour for `state` (`SculkBehaviour` of the block).
pub fn behaviour(state: u16) -> &'static dyn SculkBehaviour {
    if is_sculk(state) {
        &block::SculkBlockBehaviour
    } else if is_vein(state) {
        &vein::SculkVeinBehaviour
    } else {
        &DefaultSculkBehaviour
    }
}

/// What a sculk block under a charge cursor does (vanilla's `SculkBehaviour`).
///
/// Every method has vanilla's interface default; the sculk block and the vein override the
/// ones their classes do.
pub trait SculkBehaviour: Sync {
    /// `attemptSpreadVein`: the cursor's charge tries to grow a vein (or a face of it).
    fn attempt_spread_vein(
        &self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        state: u16,
        _facings: Option<FaceSet>,
        post_process: bool,
    ) -> bool {
        vein::vein_spread_all(world, state, pos, post_process) > 0
    }

    /// `canChangeBlockStateOnSpread`: the spread may have changed the block, so the caller
    /// re-reads its state and behaviour.
    fn can_change_block_state_on_spread(&self) -> bool {
        true
    }

    /// `attemptUseCharge`: the charge the cursor keeps after this step.
    fn attempt_use_charge(
        &self,
        cursor: &ChargeCursor,
        world: &mut dyn BlockWorld,
        origin: BlockPos,
        random: &mut crate::loot::random::LegacyRandom,
        spreader: &SculkSpreader,
        spread_veins: bool,
    ) -> i32;

    /// `updateDecayDelay`.
    fn update_decay_delay(&self, _age: i32) -> i32 {
        1
    }

    /// `onDischarged`: the cursor leaves this block.
    fn on_discharged(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        random: &mut crate::loot::random::LegacyRandom,
    ) {
        let _ = (world, state, pos, random);
    }

    /// `depositCharge`: the block takes the cursor's charge (unused by the family).
    fn deposit_charge(
        &self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        random: &mut crate::loot::random::LegacyRandom,
    ) -> bool {
        let _ = (world, pos, random);
        false
    }

    /// `getSculkSpreadDelay`: the cursor's update delay after a step on this block.
    fn sculk_spread_delay(&self) -> i32 {
        1
    }
}

/// Vanilla's anonymous default `SculkBehaviour`: the behaviour of every non-sculk block.
pub struct DefaultSculkBehaviour;

impl SculkBehaviour for DefaultSculkBehaviour {
    fn attempt_spread_vein(
        &self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        state: u16,
        facings: Option<FaceSet>,
        post_process: bool,
    ) -> bool {
        match facings {
            None => vein::same_space_spread_all(world, state, pos, post_process) > 0,
            Some(faces) if !faces.is_empty() => {
                if !plank_data::blocks::is_air(state)
                    && !crate::blocks::families::state::is_water(state)
                {
                    false
                } else {
                    vein::regrow(world, pos, state, faces)
                }
            }
            Some(_) => vein::vein_spread_all(world, state, pos, post_process) > 0,
        }
    }

    fn attempt_use_charge(
        &self,
        cursor: &ChargeCursor,
        world: &mut dyn BlockWorld,
        origin: BlockPos,
        random: &mut crate::loot::random::LegacyRandom,
        spreader: &SculkSpreader,
        spread_veins: bool,
    ) -> i32 {
        let _ = (world, origin, random, spreader, spread_veins);
        if cursor.decay_delay > 0 {
            cursor.charge
        } else {
            0
        }
    }

    fn update_decay_delay(&self, age: i32) -> i32 {
        (age - 1).max(0)
    }
}

/// The direction offset of a face.
pub const fn offset(direction: Direction) -> (i32, i32, i32) {
    match direction {
        Direction::Down => (0, -1, 0),
        Direction::Up => (0, 1, 0),
        Direction::North => (0, 0, -1),
        Direction::South => (0, 0, 1),
        Direction::West => (-1, 0, 0),
        Direction::East => (1, 0, 0),
    }
}

/// `pos.relative(direction)`.
pub fn relative(pos: BlockPos, direction: Direction) -> BlockPos {
    let (dx, dy, dz) = offset(direction);
    BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz)
}

/// `pos.offset(dx, dy, dz)`.
pub fn offset_pos(pos: BlockPos, delta: (i32, i32, i32)) -> BlockPos {
    BlockPos::new(pos.x + delta.0, pos.y + delta.1, pos.z + delta.2)
}

/// `BlockPos.distManhattan(other)`.
pub fn dist_manhattan(a: BlockPos, b: BlockPos) -> i32 {
    (a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs()
}

/// `BlockPos.distChessboard(other)`.
pub fn dist_chessboard(a: BlockPos, b: BlockPos) -> i32 {
    (a.x - b.x)
        .abs()
        .max((a.y - b.y).abs())
        .max((a.z - b.z).abs())
}

/// `BlockPos.distSqr(other)`.
pub fn dist_sqr(a: BlockPos, b: BlockPos) -> i32 {
    let d = |x: i32, y: i32| {
        let delta = x - y;
        delta * delta
    };
    d(a.x, b.x) + d(a.y, b.y) + d(a.z, b.z)
}

/// `Util.shuffledCopy(list, random)`: a copy shuffled like `Collections.shuffle`.
pub fn shuffled<T: Copy>(list: &[T], random: &mut crate::loot::random::LegacyRandom) -> Vec<T> {
    let mut copy = list.to_vec();
    java_shuffle(&mut copy, random);
    copy
}

/// `Collections.shuffle(list, random)`: from the end, swap each element with a random one at
/// or before it (`random.nextInt(i + 1)`).
pub fn java_shuffle<T>(list: &mut [T], random: &mut crate::loot::random::LegacyRandom) {
    for i in (1..list.len()).rev() {
        #[allow(
            clippy::cast_possible_wrap,
            clippy::cast_possible_truncation,
            reason = "list lengths are small"
        )]
        let bound = (i + 1) as i32;
        #[allow(clippy::cast_sign_loss, reason = "nextInt(bound) is in 0..bound")]
        let j = random.next_int_bounded(bound) as usize;
        list.swap(i, j);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loot::random::RandomSource;

    #[test]
    fn offsets_match_directions() {
        for direction in Direction::ALL {
            let (dx, dy, dz) = offset(direction);
            assert_eq!((dx.abs() + dy.abs() + dz.abs()), 1);
            assert_eq!(
                relative(BlockPos::new(5, 5, 5), direction),
                BlockPos::new(5 + dx, 5 + dy, 5 + dz)
            );
        }
    }

    #[test]
    fn distances_match_vanilla() {
        let a = BlockPos::new(1, 2, 3);
        let b = BlockPos::new(4, -2, 7);
        assert_eq!(dist_manhattan(a, b), 3 + 4 + 4);
        assert_eq!(dist_chessboard(a, b), 4);
        assert_eq!(dist_sqr(a, b), 9 + 16 + 16);
    }

    #[test]
    fn shuffle_matches_collections_shuffle() {
        // Collections.shuffle of [0..5] with java.util.Random(0), then again on the same
        // stream: 4 2 1 3 0, then 3 4 2 1 0 (nextInt(100) is 19 after that).
        let mut random = crate::loot::random::LegacyRandom::new(0);
        let mut list = [0, 1, 2, 3, 4];
        java_shuffle(&mut list, &mut random);
        assert_eq!(list, [4, 2, 1, 3, 0]);
        let mut list = [0, 1, 2, 3, 4];
        java_shuffle(&mut list, &mut random);
        assert_eq!(list, [3, 4, 2, 1, 0]);
        assert_eq!(random.next_int_bounded(100), 19);
    }
}
