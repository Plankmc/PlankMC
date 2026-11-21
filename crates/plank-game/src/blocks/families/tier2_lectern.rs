//! Lecterns (tier 2): placed facing the player, with `has_book` when a player who may use
//! game-master blocks places a lectern whose `block_entity_data` holds a `Book`.
//!
//! The lectern's `useItemOn` decides whether its menu use runs: with a book on it, the
//! empty-hand use runs (the book's menu); a lectern book in hand would be put on the lectern
//! (vanilla `SUCCESS`; `block_entity::lectern` puts it on, M9b D35); an empty main hand
//! passes; anything else asks for the empty-hand use, which consumes the click without a book.
//! The book menu lives in `menu::lectern` and the application's containers.

use plank_items::ItemStack;
use plank_items::components::{ComponentType, ComponentValue};

use super::state::{get_bool, with_bool, with_dir};
use crate::interaction::place_context::{Hand, PlaceContext};
use crate::interaction::rules::can_use_game_master_blocks;
use crate::interaction::use_on::{InteractionResult, SwingSource};

/// Whether `state` is a lectern.
pub fn is_lectern(state: u16) -> bool {
    super::family(state) == super::Family::Lectern
}

/// `LecternBlock.getStateForPlacement`.
pub fn state_for_placement(fresh: u16, context: &PlaceContext<'_>) -> u16 {
    let placer = context.placer;
    let has_book = can_use_game_master_blocks(placer.mode, placer.op_level)
        && matches!(
            context.item.get(ComponentType::BLOCK_ENTITY_DATA),
            Some(ComponentValue::BlockEntityData(data)) if data.tag.iter().any(|(key, _)| key == "Book")
        );
    with_bool(
        with_dir(fresh, "facing", context.horizontal_direction().opposite()),
        "has_book",
        has_book,
    )
}

/// Whether `stack` is a book a lectern takes (`#lectern_books`).
fn is_lectern_book(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && plank_data::tags::registry_tag("minecraft:item", "minecraft:lectern_books")
            .is_some_and(|tag| tag.contains(u32::from(stack.item().raw())))
}

/// `LecternBlock.useItemOn`, without putting the book on the lectern (see the module
/// documentation).
pub fn use_item_on(state: u16, hand: Hand, stack: &ItemStack) -> InteractionResult {
    if get_bool(state, "has_book") {
        InteractionResult::TryWithEmptyHand
    } else if is_lectern_book(stack) {
        InteractionResult::Success(SwingSource::Client)
    } else if stack.is_empty() && hand == Hand::Main {
        InteractionResult::Pass
    } else {
        InteractionResult::TryWithEmptyHand
    }
}
