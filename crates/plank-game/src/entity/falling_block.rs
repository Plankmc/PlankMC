//! Falling blocks (M10 design D17): the entity's tick (no `baseTick`; gravity 0.04, `move`,
//! block effects, the concrete powder clip, the 100-tick out-of-world and 600-tick timeouts),
//! the landing (placement, `add_transient_block`, `on_land`, block-entity data, or the drop
//! and `on_broken_after_fall`) and the damage of anvils, stalactites and falling blocks with
//! `HurtEntities`. The block side (the fall tick, `fall`'s callers) is
//! [`crate::blocks::falling`].
//!
//! W0 stub: the record and the entry points exist; nothing falls. FB (W3) fills them.

use plank_nbt::Compound;
use plank_types::BlockPos;

use crate::world::BlockWorld;

/// The fields of a `minecraft:falling_block` (EN §1.9; Paper's `Paper.AutoExpire` stays in
/// the unknown keys).
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "vanilla's independent flags")]
pub struct FallingBlockEntity {
    /// `BlockState`.
    pub state: u16,
    /// `Time`.
    pub time: i32,
    /// `DropItem`.
    pub drop_item: bool,
    /// `HurtEntities`.
    pub hurt_entities: bool,
    /// `FallHurtAmount`.
    pub fall_damage_per_distance: f32,
    /// `FallHurtMax`.
    pub fall_damage_max: i32,
    /// `TileEntityData`.
    pub block_data: Option<Compound>,
    /// `CancelDrop`.
    pub cancel_drop: bool,
    /// Where the block was when it started to fall (`startPos`, synched index 8).
    pub start_pos: BlockPos,
}

impl FallingBlockEntity {
    /// A block of `state` starting to fall from `start_pos` (`FallingBlockEntity.fall`'s
    /// defaults: drops its item, hurts nobody, 0 per block and 40 at most).
    pub const fn new(state: u16, start_pos: BlockPos) -> Self {
        Self {
            state,
            time: 0,
            drop_item: true,
            hurt_entities: false,
            fall_damage_per_distance: 0.0,
            fall_damage_max: 40,
            block_data: None,
            cancel_drop: false,
            start_pos,
        }
    }
}

/// `FallingBlockEntity.fall(level, pos, state)`: the fluid's legacy block is written with
/// `setBlockAndUpdate`, **then** the entity is added (D17). Returns its id.
pub fn fall(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) -> Option<i32> {
    let _ = (world, pos, state);
    None
}

/// One `FallingBlockEntity.tick` of the entity `id`.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}
