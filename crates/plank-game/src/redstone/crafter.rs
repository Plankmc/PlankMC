//! The crafter (M9 design D29, a should): the power trigger, crafting with the recipe manager
//! into the container in front (or dropped), level events 1049, 1050 and 2010, the `crafting`
//! animation by its ticker, and its live state (`crafting_ticks_remaining`, `triggered`,
//! `disabled_slots`, `Items`).
//!
//! W0 stubs (package R8); placement is routed from `Family::Crafter`.

use plank_nbt::Compound;
use plank_types::BlockPos;

use crate::interaction::place_context::PlaceContext;
use crate::world::BlockWorld;

/// A crafter's live state in the block-entity store (D15).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrafterLive {
    /// `crafting_ticks_remaining`.
    pub crafting_ticks_remaining: i32,
    /// `triggered`.
    pub triggered: bool,
    /// `disabled_slots`, ascending.
    pub disabled_slots: Vec<i32>,
}

impl CrafterLive {
    /// Decodes the crafter keys of a block entity's NBT. W0 stub: the default state.
    pub fn decode(nbt: &Compound) -> Self {
        let _ = nbt;
        Self::default()
    }

    /// Writes the crafter keys back into the block entity's NBT. W0 stub: nothing.
    pub fn encode(&self, nbt: &mut Compound) {
        let _ = nbt;
    }
}

/// `getStateForPlacement` (crafters). W0 stub: the state unchanged.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = (world, context);
    Some(state)
}

/// `neighborChanged` (crafters): the power trigger. W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}

/// The crafter's scheduled tick (the craft). W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// The crafter's block-entity ticker (the `crafting` animation). W0 stub: nothing.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}
