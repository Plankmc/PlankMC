//! The lectern menu (M9b design D35; package ST, `LecternMenu`): the book slot and the page
//! data slot, with the `container_button_click` buttons previous, next, take and jump.
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | the lectern's book (external storage slot 0) |
//!
//! The menu has no player inventory slots. The book slot is a display slot here
//! ([`SlotKind::NonInteractive`]): vanilla's plain slot would let a modified client take the
//! book with a click, which the lectern screen never sends. Quick moves move nothing. The data
//! slot (0, the page) shows the lectern's live page through a shared cell the application
//! refreshes ([`SharedData`]). [`button`] reads a button id (`clickMenuButton`); the
//! application applies it to the lectern (`plank_game::block_entity::lectern::set_page`,
//! `take_book`) and broadcasts the menu.

use std::sync::Arc;

use plank_items::{ItemSlot, ItemStack};

use super::chest::menu_type_id;
use super::slot::{Slot, SlotKind, Source};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState, SharedData};

/// Number of container slots.
pub const SLOTS: usize = 1;
/// `BUTTON_PREV_PAGE`.
pub const BUTTON_PREV_PAGE: i32 = 1;
/// `BUTTON_NEXT_PAGE`.
pub const BUTTON_NEXT_PAGE: i32 = 2;
/// `BUTTON_TAKE_BOOK`.
pub const BUTTON_TAKE_BOOK: i32 = 3;
/// `BUTTON_PAGE_JUMP_RANGE_START`: buttons from 100 jump to page `id − 100`.
pub const BUTTON_PAGE_JUMP_RANGE_START: i32 = 100;

/// What a lectern menu button asks (`LecternMenu.clickMenuButton`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    /// `setData(0, page)`: the lectern's `setPage` (clamped to the book there).
    SetPage(i32),
    /// Take the book (players who may build only).
    TakeBook,
}

/// `clickMenuButton(button_id)` with the menu showing `page`: the jump buttons (100 and up),
/// previous and next (from the page the data slot shows), take; `None` for any other id (the
/// click is refused and nothing is broadcast).
pub fn button(button_id: i32, page: i32) -> Option<Button> {
    if button_id >= BUTTON_PAGE_JUMP_RANGE_START {
        return Some(Button::SetPage(button_id - BUTTON_PAGE_JUMP_RANGE_START));
    }
    match button_id {
        BUTTON_PREV_PAGE => Some(Button::SetPage(page.wrapping_sub(1))),
        BUTTON_NEXT_PAGE => Some(Button::SetPage(page.wrapping_add(1))),
        BUTTON_TAKE_BOOK => Some(Button::TakeBook),
        _ => None,
    }
}

/// The lectern menu's rules.
#[derive(Debug)]
struct LecternMenu {
    menu_type: i32,
    data: Arc<SharedData>,
}

impl MenuLogic for LecternMenu {
    fn menu_type(&self) -> Option<i32> {
        Some(self.menu_type)
    }

    fn quick_move_stack(
        &mut self,
        _core: &mut MenuCore,
        _access: &mut Access<'_>,
        _player: &PlayerState,
        _index: usize,
        _out: &mut MenuOutput,
    ) -> ItemStack {
        ItemStack::EMPTY
    }

    fn data_slots(&self) -> Vec<i32> {
        self.data.values()
    }
}

/// The page data slot of a lectern menu showing page 0.
pub fn empty_data() -> Arc<SharedData> {
    SharedData::new(&[0])
}

/// A lectern menu with window id `container_id` (its page data slot showing 0).
pub fn new_menu(container_id: i32) -> Menu {
    new_menu_with(container_id, empty_data())
}

/// A lectern menu with window id `container_id` whose page data slot shows `data`.
pub fn new_menu_with(container_id: i32, data: Arc<SharedData>) -> Menu {
    Menu::new(
        MenuCore::new(
            container_id,
            vec![Slot::new(Source::External, 0, SlotKind::NonInteractive)],
        ),
        Vec::<ItemSlot>::new(),
        Box::new(LecternMenu {
            menu_type: menu_type_id("minecraft:lectern").unwrap_or(-1),
            data,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_read_like_click_menu_button() {
        assert_eq!(button(1, 4), Some(Button::SetPage(3)));
        assert_eq!(button(2, 4), Some(Button::SetPage(5)));
        assert_eq!(button(3, 4), Some(Button::TakeBook));
        assert_eq!(button(100, 4), Some(Button::SetPage(0)));
        assert_eq!(button(107, 4), Some(Button::SetPage(7)));
        assert_eq!(button(0, 4), None);
        assert_eq!(button(4, 4), None);
        assert_eq!(button(99, 4), None);
        assert_eq!(button(-1, 4), None);
    }

    #[test]
    fn one_display_slot_and_the_page() {
        let data = SharedData::new(&[2]);
        let menu = new_menu_with(5, Arc::clone(&data));
        assert_eq!(menu.container_id(), 5);
        assert_eq!(menu.core.slots.len(), SLOTS);
        assert_eq!(menu.core.slots[0].kind, SlotKind::NonInteractive);
        assert_eq!(menu.logic.menu_type(), menu_type_id("minecraft:lectern"));
        assert_eq!(menu.logic.data_slots(), [2]);
        data.set(&[3]);
        assert_eq!(menu.logic.data_slots(), [3]);
    }
}
