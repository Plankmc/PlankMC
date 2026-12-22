//! Campfires (tier 2): placed facing the player's direction, lit unless placed in a water
//! source (then waterlogged), with `signal_fire` over a hay block, which follows the block
//! below on shape updates. Its use with a shovel (`#douses_campfires`) on a lit campfire
//! puts it out: level event 1009 (the extinguish sound) for everyone, `lit = false` with flags
//! 3, and one point of damage to the shovel (the broadcast then carries the campfire's
//! `block_entity_data`, as Paper's does).
//!
//! Food is placed by use before this runs (M9b D27: the use dispatch asks
//! [`crate::block_entity::campfire::use_item_on`] first, which takes `campfire_input` items or
//! consumes the click when the campfire is full). Cooking and cooling are the block entity's
//! ticker. Contact damage is M10.

use plank_items::ItemStack;
use plank_types::BlockPos;

use super::state::{get_bool, is_water_source, name, with_bool, with_dir};
use super::tier2_tools::{hurt_held_item, level_event};
use crate::entity::EntityRef;
use crate::interaction::place_context::{Hand, PlaceContext, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseOutcome};
use crate::loot::random::RandomSource;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, relative};

/// `LevelEvent.SOUND_EXTINGUISH_FIRE`.
const EXTINGUISH_EVENT: i32 = 1009;

/// `CampfireBlock.isSmokeSource`: a hay block.
fn is_smoke_source(state: u16) -> bool {
    name(state) == "minecraft:hay_block"
}

/// `CampfireBlock.getStateForPlacement`.
pub fn state_for_placement(world: &dyn BlockWorld, fresh: u16, context: &PlaceContext<'_>) -> u16 {
    let pos = context.clicked_pos();
    let water = is_water_source(world.state(pos));
    let below = world.state(relative(pos, Direction::Down));
    let state = with_bool(fresh, "waterlogged", water);
    let state = with_bool(state, "signal_fire", is_smoke_source(below));
    let state = with_bool(state, "lit", !water);
    with_dir(state, "facing", context.horizontal_direction())
}

/// `CampfireBlock.updateShape`: the block below decides `signal_fire`.
pub fn update_shape(state: u16, direction: Direction, neighbour: u16) -> u16 {
    if direction == Direction::Down {
        with_bool(state, "signal_fire", is_smoke_source(neighbour))
    } else {
        state
    }
}

/// Whether `stack` douses campfires.
fn douses(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && plank_data::tags::registry_tag("minecraft:item", "minecraft:douses_campfires")
            .is_some_and(|tag| tag.contains(u32::from(stack.item().raw())))
}

/// `CampfireBlock.useItemOn` after the cooking (the douse): `None` asks for the empty-hand use.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    random: &mut dyn RandomSource,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    pos: BlockPos,
) -> Option<UseOutcome> {
    if !(douses(stack) && get_bool(state, "lit")) {
        return None;
    }
    level_event(world, EXTINGUISH_EVENT, pos, None);
    // `CampfireBlock.douse(player, ...)`: `block_change` with the player as source.
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(pos),
        &GameEventContext::of(EntityRef::Player(placer.entity_id)),
    );
    world.set_block_default(pos, with_bool(state, "lit", false), UpdateFlags::ALL);
    let mut replies = Vec::new();
    hurt_held_item(stack, 1, placer, hand, random, &mut replies);
    Some(UseOutcome {
        result: InteractionResult::Success(SwingSource::Client),
        replies,
    })
}
