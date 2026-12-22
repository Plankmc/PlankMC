//! The debug stick (`DebugStickItem`): a game-master tool that edits one block state
//! property at a time.
//!
//! A right-click (`useOn`) selects the next property of the clicked block (the previous
//! one when the player sneaks) and stores it, per block, in the stack's
//! `debug_stick_state`; a left-click (`canDestroyBlock`, which always answers false)
//! sets the selected property to its next value (the previous one when sneaking). Each
//! action sends a message above the hotbar: the property and its value, or the block's
//! name when it has no property. A player who may not use game-master blocks gets
//! nothing, and the stick never breaks a block.

use std::sync::Arc;

use plank_data::blocks::Property;
use plank_items::ItemStack;
use plank_items::components::nbt::DebugStickState;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::registry::{Blocks, Ref};
use plank_types::BlockPos;

use crate::blocks::families::state;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;

/// `item.minecraft.debug_stick.empty`: the block has no property.
pub const EMPTY: &str = "item.minecraft.debug_stick.empty";
/// `item.minecraft.debug_stick.update`: a property was set.
pub const UPDATE: &str = "item.minecraft.debug_stick.update";
/// `item.minecraft.debug_stick.select`: a property was selected.
pub const SELECT: &str = "item.minecraft.debug_stick.select";

/// What one interaction did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Interaction {
    /// `handleInteraction`'s answer: whether it acted.
    pub handled: bool,
    /// The message above the hotbar: its translation key and arguments.
    pub message: Option<(&'static str, Vec<String>)>,
}

/// `Util.findNextInIterable` / `findPreviousInIterable`: the element after (or before)
/// `current`, wrapping around; without a current element, the first (or last).
fn relative<'a, T: PartialEq>(values: &'a [T], current: Option<&T>, backward: bool) -> &'a T {
    let Some(index) = current.and_then(|current| values.iter().position(|v| v == current)) else {
        return if backward {
            &values[values.len() - 1]
        } else {
            &values[0]
        };
    };
    if backward {
        if index == 0 {
            &values[values.len() - 1]
        } else {
            &values[index - 1]
        }
    } else {
        &values[(index + 1) % values.len()]
    }
}

/// `Util.findNextInIterable` / `findPreviousInIterable` over the block's properties: the
/// next property after the stored one, wrapping; without one, the first (or the last when
/// going backwards).
fn select_property<'a>(
    properties: &'a [&'a Property],
    current: Option<&str>,
    backward: bool,
) -> &'a Property {
    let index = current.and_then(|name| properties.iter().position(|p| p.name == name));
    match (index, backward) {
        (Some(index), false) => properties[(index + 1) % properties.len()],
        (Some(0) | None, true) => properties[properties.len() - 1],
        (Some(index), true) => properties[index - 1],
        (None, false) => properties[0],
    }
}

/// One debug stick interaction.
#[derive(Debug, Clone, Copy)]
pub struct Click {
    /// The clicked block.
    pub pos: BlockPos,
    /// Its state.
    pub state: u16,
    /// Set the selected property's value (a right-click) instead of selecting the next
    /// property (a left-click).
    pub cycle: bool,
    /// `isSecondaryUseActive`: the sneak key walks the lists backwards.
    pub backward: bool,
}

/// `DebugStickItem.handleInteraction`: with `click.cycle`, set the selected property of
/// the clicked block to its next value; otherwise select the next property of the block
/// and store it on `stack`. `may_use_game_master_blocks` is the player's
/// `canUseGameMasterBlocks`.
pub fn handle_interaction(
    world: &mut dyn BlockWorld,
    stack: &mut ItemStack,
    click: Click,
    may_use_game_master_blocks: bool,
) -> Interaction {
    let Click {
        pos,
        state,
        cycle,
        backward,
    } = click;
    let none = Interaction::default();
    if !may_use_game_master_blocks {
        return none;
    }
    let Some(block) = state::block(state) else {
        return none;
    };
    // The properties of the running version, in the state definition's (name-sorted) order.
    let properties: Vec<&Property> = block
        .properties
        .iter()
        .filter(|property| plank_data::blocks::property_in_version(block, property.name).is_some())
        .collect();
    if properties.is_empty() {
        return Interaction {
            handled: false,
            message: Some((EMPTY, vec![block.name.to_owned()])),
        };
    }
    let Some(ComponentValue::DebugStickState(stick)) = stack.get(ComponentType::DEBUG_STICK_STATE)
    else {
        return none;
    };
    let mut stick = DebugStickState::clone(stick);
    let key = Ref::<Blocks>::from_name_in_version(block.name);
    let stored = key.and_then(|key| stick.properties.get(&key).cloned());
    let selected = stored
        .as_deref()
        .and_then(|name| properties.iter().find(|property| property.name == name));
    let value_of = |property: &Property| {
        state::get(state, property.name).unwrap_or_else(|| property.values[0])
    };
    if cycle {
        let property = selected.copied().unwrap_or(properties[0]);
        let value = *relative(property.values, Some(&value_of(property)), backward);
        let new_state = state::with(state, property.name, value);
        // Flags 18: clients and known shape, no neighbour update.
        world.set_block_default(
            pos,
            new_state,
            UpdateFlags::CLIENTS | UpdateFlags::KNOWN_SHAPE,
        );
        Interaction {
            handled: true,
            message: Some((UPDATE, vec![property.name.to_owned(), value.to_owned()])),
        }
    } else {
        let property = select_property(&properties, stored.as_deref(), backward);
        if let Some(key) = key {
            stick.properties.insert(key, property.name.to_owned());
            stack.set(
                ComponentType::DEBUG_STICK_STATE,
                ComponentValue::DebugStickState(Arc::new(stick)),
            );
        }
        Interaction {
            handled: true,
            message: Some((
                SELECT,
                vec![property.name.to_owned(), value_of(property).to_owned()],
            )),
        }
    }
}

#[cfg(test)]
mod tests;
