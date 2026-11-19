//! Block behaviour: shape updates, support queries, placement families and signs.
//!
//! [`BlockBehaviour`] is the dispatch hook through which `set_block` and the neighbour updater
//! reach per-block behaviour (vanilla's `BlockBehaviour` overrides). Every method defaults to
//! vanilla's base behaviour, which for these hooks is "do nothing" / "keep the state", so
//! [`NoBehaviour`] is a complete, inert implementation. The placement families (W4-L) provide
//! the real one; [`vanilla`] returns the implementation the server uses.

pub mod families;
pub mod shape_update;
pub mod sign;
pub mod support;

use plank_types::BlockPos;
use plank_world::BlockEntity;

pub use shape_update::ShapeUpdate;

use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;

/// Per-block reactions to world changes. Implementations dispatch on the block of the state
/// they are given; the defaults are vanilla's base-class behaviour.
pub trait BlockBehaviour: Sync + std::fmt::Debug {
    /// `updateShape`: the new state of `update.state` at `update.pos` after its neighbour in
    /// `update.direction` became `update.neighbor_state`. Returning air removes the block.
    /// May schedule ticks (waterlogged blocks, falling blocks).
    fn update_shape(&self, world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
        let _ = world;
        update.state
    }

    /// `neighborChanged`: the block at `pos` (in `state`) hears that its neighbour, a
    /// `source_block` (`minecraft:block` id), changed. Redstone and fluids react (M9).
    fn neighbor_changed(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        source_block: u32,
        moved_by_piston: bool,
    ) {
        let _ = (world, state, pos, source_block, moved_by_piston);
    }

    /// `onPlace`: `state` was just written at `pos` over `old_state`.
    fn on_place(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        old_state: u16,
        moved_by_piston: bool,
    ) {
        let _ = (world, state, pos, old_state, moved_by_piston);
    }

    /// `affectNeighborsAfterRemoval`: `old_state` at `pos` was replaced by another block.
    fn affect_neighbors_after_removal(
        &self,
        world: &mut dyn BlockWorld,
        old_state: u16,
        pos: BlockPos,
        moved_by_piston: bool,
    ) {
        let _ = (world, old_state, pos, moved_by_piston);
    }

    /// `preRemoveSideEffects`: the block entity of `old_state` at `pos` is about to be removed
    /// (containers drop their contents, jukeboxes their disc; the block entity's own hook,
    /// [`crate::loot::drops::pre_remove_side_effects`]).
    fn pre_remove_side_effects(
        &self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        old_state: u16,
        block_entity: &BlockEntity,
    ) {
        crate::loot::drops::on_block_entity_removed(world, pos, old_state, block_entity);
    }

    /// `updateIndirectNeighbourShapes`: shape updates beyond the direct neighbours (only
    /// redstone wire overrides it, M9).
    fn update_indirect_neighbour_shapes(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        flags: UpdateFlags,
        limit: i32,
    ) {
        let _ = (world, state, pos, flags, limit);
    }
}

/// Vanilla's base behaviour for every block: no block reacts to anything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoBehaviour;

impl BlockBehaviour for NoBehaviour {}

/// The behaviour the server runs: the placement families
/// ([`families::FamiliesBehaviour`]).
pub fn vanilla() -> &'static dyn BlockBehaviour {
    &families::FamiliesBehaviour
}

/// `BlockState.hasBlockEntity`: the block of `state` has a block entity.
pub fn has_block_entity(state: u16) -> bool {
    plank_world::expected_block_entity(state).is_some()
}

/// `shouldChangedStateKeepBlockEntity`: whether the block entity of `old_state` survives the
/// change to a different block `new_state` (copper chests and copper golem statues keep theirs
/// when they oxidise or are waxed).
pub fn keeps_block_entity(new_state: u16, old_state: u16) -> bool {
    let name = |state| plank_data::blocks::block_of_state(state).map_or("", |b| b.name);
    let (new, old) = (name(new_state), name(old_state));
    ["copper_chest", "copper_golem_statue"]
        .iter()
        .any(|family| new.ends_with(family) && old.ends_with(family))
}

/// `newBlock instanceof BaseRailBlock`: rails always notify their neighbours when replaced.
pub fn is_rail(state: u16) -> bool {
    plank_data::blocks::block_of_state(state).is_some_and(|b| {
        matches!(
            b.name,
            "minecraft:rail"
                | "minecraft:powered_rail"
                | "minecraft:detector_rail"
                | "minecraft:activator_rail"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::blocks::default_state;

    fn state(name: &str) -> u16 {
        default_state(name).unwrap()
    }

    #[test]
    fn block_entity_facts() {
        assert!(has_block_entity(state("minecraft:chest")));
        assert!(has_block_entity(state("minecraft:oak_sign")));
        assert!(!has_block_entity(state("minecraft:stone")));
        assert!(keeps_block_entity(
            state("minecraft:exposed_copper_chest"),
            state("minecraft:copper_chest")
        ));
        assert!(keeps_block_entity(
            state("minecraft:waxed_copper_chest"),
            state("minecraft:copper_chest")
        ));
        assert!(!keeps_block_entity(
            state("minecraft:chest"),
            state("minecraft:copper_chest")
        ));
        assert!(is_rail(state("minecraft:powered_rail")));
        assert!(!is_rail(state("minecraft:stone")));
    }
}
