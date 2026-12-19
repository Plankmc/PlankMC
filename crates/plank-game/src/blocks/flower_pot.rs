//! Flower pots: filling an empty pot with a pottable block and the `pot_flower`
//! statistic.
//!
//! The potted blocks are the registry's `potted_<content>` blocks; the two azalea bushes
//! carry a different suffix. Emptying a filled pot is not handled here.

use plank_items::ItemStack;

use crate::blocks::families::state::name;
use crate::interaction::place::block_of_item;
use crate::interaction::place_context::Hit;
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// The state of the pot holding `content`, when `content` has a potted form.
fn potted_state(content: &str) -> Option<u16> {
    let path = content.strip_prefix("minecraft:")?;
    let potted = match path {
        "azalea" => "minecraft:potted_azalea_bush",
        "flowering_azalea" => "minecraft:potted_flowering_azalea_bush",
        other => return plank_data::blocks::default_state(&format!("minecraft:potted_{other}")),
    };
    plank_data::blocks::default_state(potted)
}

/// `FlowerPotBlock.useItemOn` of an empty pot: a block item with a potted form fills it (and
/// counts the statistic); anything else asks for the empty-hand use. `None` for another
/// block.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    if name(state) != "minecraft:flower_pot" {
        return None;
    }
    let content = block_of_item(stack).map(name);
    let Some(potted) = content.and_then(potted_state) else {
        return Some(UseOutcome::of(InteractionResult::TryWithEmptyHand));
    };
    world.set_block_default(hit.pos, potted, UpdateFlags::ALL);
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(hit.pos),
        &GameEventContext::of(crate::entity::EntityRef::Player(context.placer.entity_id)),
    );
    // `player.awardStat(Stats.POT_FLOWER)` and `itemStack.consume(1, player)`.
    world
        .context()
        .award
        .award_stat(context.placer.entity_id, crate::award::stat::POT_FLOWER, 1);
    if !context.placer.infinite_materials() {
        stack.shrink(1);
    }
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}
