//! The cartography table menu (`CartographyTableMenu`, menu type
//! `minecraft:cartography_table`).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | map (local 0) |
//! | 1 | paper, map or glass pane (local 1) |
//! | 2 | result (local 2) |
//! | 3 .. 30 | main inventory (9-35) |
//! | 30 .. 39 | hotbar (0-8) |
//!
//! The result needs the map's saved data (the application hands the level's maps' scale and
//! lock over in the [`WorkContext`]): with paper and a map that is neither locked nor of the
//! largest scale, the map again with the `scale` post-processing; with a glass pane and an
//! unlocked map, the map with the `lock` post-processing; with an empty map (the item `map`),
//! two stacks of the same map (a copy). A map without saved data gives no result. Taking the
//! result removes one of each input and plays the take sound once per tick; the application
//! gives the post-processed map its new id and data (`map_post_processing`).

use plank_items::components::scalar::MapPostProcessing;
use plank_items::{ComponentType, ComponentValue, ItemSlot, ItemStack};

use super::chest::menu_type_id;
use super::quick_move::move_item_stack_to;
use super::slot::{Slot, SlotKind, Source, WsRule};
use super::workstation::{
    Pitch, WorkContext, WorkEffect, clear_container, in_item_tag, is_item, local_stack, may_place,
    set_local,
};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState};

/// The map slot.
pub const SLOT_MAP: usize = 0;
/// The additional slot.
pub const SLOT_ADDITIONAL: usize = 1;
/// The result slot.
pub const SLOT_RESULT: usize = 2;
/// The menu's slot count.
pub const SLOT_COUNT: usize = 39;

/// The `minecraft:cartography_table` menu id.
pub fn cartography_menu_type() -> Option<i32> {
    menu_type_id("minecraft:cartography_table")
}

/// The cartography table's rules.
#[derive(Debug)]
pub struct CartographyMenu {
    ctx: WorkContext,
    last_sound_time: i64,
}

impl CartographyMenu {
    /// A cartography table's rules.
    pub const fn new(ctx: WorkContext) -> Self {
        Self {
            ctx,
            last_sound_time: -1,
        }
    }

    /// `slotsChanged` and `setupResultSlot`.
    fn update(&self, access: &mut Access<'_>) {
        let map = local_stack(access, SLOT_MAP);
        let additional = local_stack(access, SLOT_ADDITIONAL);
        let result = local_stack(access, SLOT_RESULT);
        if result.is_empty() || (!map.is_empty() && !additional.is_empty()) {
            if map.is_empty() || additional.is_empty() {
                return;
            }
            let Some(ComponentValue::Int(id)) = map.get(ComponentType::MAP_ID).cloned() else {
                return;
            };
            let Some((scale, locked)) = self.ctx.lock().maps.get(&id).copied() else {
                return;
            };
            let new_result = if is_item(&additional, "minecraft:paper")
                && in_item_tag(&map, "minecraft:extendable_maps")
                && !locked
                && scale < 4
            {
                let mut stack = map.copy_with_count(1);
                stack.set(
                    ComponentType::MAP_POST_PROCESSING,
                    ComponentValue::Enum(MapPostProcessing::Scale as u8),
                );
                stack
            } else if is_item(&additional, "minecraft:glass_pane") && !locked {
                let mut stack = map.copy_with_count(1);
                stack.set(
                    ComponentType::MAP_POST_PROCESSING,
                    ComponentValue::Enum(MapPostProcessing::Lock as u8),
                );
                stack
            } else if is_item(&additional, "minecraft:map") {
                map.copy_with_count(2)
            } else {
                set_local(access, SLOT_RESULT, ItemStack::EMPTY);
                return;
            };
            set_local(access, SLOT_RESULT, new_result);
        } else {
            set_local(access, SLOT_RESULT, ItemStack::EMPTY);
        }
    }
}

/// Destination for a shift-click from `clicked_index` holding `held`.
fn destination_for_shift_click(clicked_index: usize, held: &ItemStack) -> (usize, usize, bool) {
    if clicked_index == SLOT_RESULT {
        (3, SLOT_COUNT, true)
    } else if clicked_index < SLOT_RESULT {
        (3, SLOT_COUNT, false)
    } else if may_place(WsRule::Map, held) {
        (SLOT_MAP, SLOT_MAP + 1, false)
    } else if may_place(WsRule::MapExtra, held) {
        (SLOT_ADDITIONAL, SLOT_ADDITIONAL + 1, false)
    } else if (3..30).contains(&clicked_index) {
        (30, SLOT_COUNT, false)
    } else {
        (3, 30, false)
    }
}

impl MenuLogic for CartographyMenu {
    fn menu_type(&self) -> Option<i32> {
        cartography_menu_type()
    }

    fn quick_move_stack(
        &mut self,
        menu_core: &mut MenuCore,
        slot_access: &mut Access<'_>,
        _player: &PlayerState,
        clicked_index: usize,
        output: &mut MenuOutput,
    ) -> ItemStack {
        let Some(clicked_slot) = menu_core.slots.get(clicked_index).copied() else {
            return ItemStack::EMPTY;
        };
        let Some(mut held) = slot_access.stack(&clicked_slot) else {
            output.refused_locked = true;
            return ItemStack::EMPTY;
        };
        if held.is_empty() {
            return ItemStack::EMPTY;
        }
        let original_held = held.clone();
        let (target_first, target_past_last, target_backwards) =
            destination_for_shift_click(clicked_index, &held);
        let moved = move_item_stack_to(
            menu_core,
            slot_access,
            output,
            &mut held,
            target_first,
            target_past_last,
            target_backwards,
        );
        if !moved {
            return ItemStack::EMPTY;
        }
        if held.is_empty() {
            slot_access.put_by_player(&clicked_slot, ItemStack::EMPTY, output);
        } else {
            slot_access.put_in_place(&clicked_slot, held.clone());
        }
        if held.count() == original_held.count() {
            return ItemStack::EMPTY;
        }
        self.on_take(menu_core, slot_access, clicked_index, &held, output);
        original_held
    }

    fn can_take_item_for_pick_all(&self, _core: &MenuCore, slot: usize) -> bool {
        slot != SLOT_RESULT
    }

    fn on_take(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        index: usize,
        _taken: &ItemStack,
        _out: &mut MenuOutput,
    ) {
        if index != SLOT_RESULT {
            return;
        }
        for slot in [SLOT_MAP, SLOT_ADDITIONAL] {
            let mut stack = local_stack(access, slot);
            stack.shrink(1);
            set_local(access, slot, stack);
        }
        let time = self.ctx.lock().game_time;
        if self.last_sound_time != time {
            self.ctx.push(WorkEffect::Sound {
                name: "minecraft:ui.cartography_table.take_result",
                volume: 1.0,
                pitch: Pitch::Fixed(1.0),
            });
            self.last_sound_time = time;
        }
        self.update(access);
    }

    fn slots_changed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        _out: &mut MenuOutput,
    ) {
        self.update(access);
    }

    fn removed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        set_local(access, SLOT_RESULT, ItemStack::EMPTY);
        clear_container(access, player, out, 2);
    }
}

/// `CartographyTableMenu` with window id `container_id`.
pub fn new_menu(container_id: i32, ctx: WorkContext) -> Menu {
    let mut slots = Vec::with_capacity(SLOT_COUNT);
    slots.push(Slot::new(
        Source::Local,
        SLOT_MAP,
        SlotKind::Ws(WsRule::Map),
    ));
    slots.push(Slot::new(
        Source::Local,
        SLOT_ADDITIONAL,
        SlotKind::Ws(WsRule::MapExtra),
    ));
    slots.push(Slot::new(Source::Local, SLOT_RESULT, SlotKind::Result));
    for i in 9..36 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    for i in 0..9 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    Menu::new(
        MenuCore::new(container_id, slots),
        vec![ItemSlot::Empty; 3],
        Box::new(CartographyMenu::new(ctx)),
    )
}

#[cfg(test)]
mod tests;
