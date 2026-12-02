//! Shared mob placement gates (M11b design §4).
//!
//! The functions are neutral seams until package PL supplies the registry-backed rules.

use plank_types::BlockPos;

use super::super::Entity;
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// Vanilla's four spawn placement types.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Placement {
    /// No position restriction.
    NoRestrictions,
    /// The candidate and its fluid must be water.
    InWater,
    /// The candidate and its fluid must be lava.
    InLava,
    /// A valid floor and two empty blocks.
    #[default]
    OnGround,
}

/// The placement-type position gate.
pub fn check_position(
    _world: &dyn BlockWorld,
    _type_id: i32,
    _placement: Placement,
    _pos: BlockPos,
) -> bool {
    false
}

/// The registered type-specific spawn rule. `l` is the level random.
pub fn check_type_rule(
    _world: &dyn BlockWorld,
    _type_id: i32,
    _reason: SpawnReason,
    _pos: BlockPos,
    _l: &mut dyn RandomSource,
) -> bool {
    false
}

/// The constructed mob's spawn rule. `l` is the level random.
pub fn check_mob_rule(
    _world: &dyn BlockWorld,
    _mob: &Entity,
    _reason: SpawnReason,
    _l: &mut dyn RandomSource,
) -> bool {
    false
}

/// The constructed mob's collision/obstruction gate.
pub fn check_obstruction(_world: &dyn BlockWorld, _mob: &Entity) -> bool {
    false
}

/// The placement-adjusted top candidate for a column.
pub fn top_position(
    _world: &dyn BlockWorld,
    _type_id: i32,
    _placement: Placement,
    x: i32,
    z: i32,
) -> BlockPos {
    BlockPos::new(x, 0, z)
}
