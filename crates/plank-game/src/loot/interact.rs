//! The tables rolled by an interaction: carving, harvesting and tilling a block
//! (`Block.dropFromBlockInteractLootTable`) and shearing an entity
//! (`LivingEntity.dropFromShearingLootTable`). Both draw from the table's random
//! sequence; the stacks are dropped by the caller.

use plank_items::ItemStack;
use plank_types::BlockPos;

use super::entity::{entity_table, roll_table};
use super::eval::EntityRoll;
use crate::enchant::location::facts_from_world;
use crate::entity::EntityRef;
use crate::world::BlockWorld;

/// The stacks of the block interaction table `table_id` for the block `state` at
/// `pos` with `tool` (none for a harvest by hand). An unknown table gives nothing.
pub fn roll_block_interact(
    world: &mut dyn BlockWorld,
    table_id: &str,
    pos: BlockPos,
    state: u16,
    tool: Option<&ItemStack>,
) -> Vec<ItemStack> {
    let Some(table) = entity_table(table_id) else {
        return Vec::new();
    };
    roll_table(world, table, pos, state, Some(pos), tool, false, None)
}

/// The single items of the shearing table `table_id` for the stored entity `id`,
/// which is `this` (rolled before anything about it changes, as Paper does). No
/// shearing table reads the tool.
pub fn roll_shearing(world: &mut dyn BlockWorld, table_id: &str, id: i32) -> Vec<ItemStack> {
    let Some(table) = entity_table(table_id) else {
        return Vec::new();
    };
    let Some(this) = facts_from_world(world.as_dyn(), EntityRef::Stored(id)) else {
        return Vec::new();
    };
    let origin = crate::enchant::condition::block_containing(this.pos);
    let params = EntityRoll {
        this: &this,
        attacker: None,
        direct_attacker: None,
        source: None,
        killed_by_player: false,
        attacking_player: None,
    };
    roll_table(world, table, origin, 0, None, None, true, Some(&params))
        .into_iter()
        .flat_map(|stack| {
            let single = stack.copy_with_count(1);
            let count = usize::try_from(stack.count()).unwrap_or(0);
            std::iter::repeat_n(single, count)
        })
        .collect()
}
