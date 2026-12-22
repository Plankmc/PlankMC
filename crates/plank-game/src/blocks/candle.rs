//! Candles (`CandleBlock` / `AbstractCandleBlock`): an empty hand puts a lit candle out.

use plank_items::ItemStack;
use plank_types::BlockPos;

use crate::blocks::families::state::{get_bool, with_bool};
use crate::blocks::families::{Family, family};
use crate::blocks::sign::play_block_sound;
use crate::entity::EntityRef;
use crate::interaction::place_context::Hit;
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// `SoundEvents.CANDLE_EXTINGUISH`.
pub const EXTINGUISH_SOUND: &str = "minecraft:block.candle.extinguish";

/// `AbstractCandleBlock.extinguish`: the candle goes dark with flags 11, the sound plays
/// and a `block_change` game event posts, sourced by `player` (no source for a null one).
pub fn extinguish(world: &mut dyn BlockWorld, player: Option<i32>, state: u16, pos: BlockPos) {
    world.set_block_default(
        pos,
        with_bool(state, "lit", false),
        UpdateFlags::ALL_IMMEDIATE,
    );
    play_block_sound(world, pos, EXTINGUISH_SOUND);
    let context = player.map_or_else(GameEventContext::default, |player| {
        GameEventContext::of(EntityRef::Player(player))
    });
    world.post_game_event(GameEvent::BLOCK_CHANGE, block_center(pos), &context);
}

/// `CandleBlock.useItemOn`: an empty hand of a player who may build puts a lit candle out
/// (`InteractionResult.SUCCESS`); `None` for another item, an unlit candle or another
/// block, whose click goes on.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    stack: &ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    if family(state) != Family::Candle || !stack.is_empty() || !get_bool(state, "lit") {
        return None;
    }
    if !context.placer.may_build() {
        return None;
    }
    extinguish(world, Some(context.placer.entity_id), state, hit.pos);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}
