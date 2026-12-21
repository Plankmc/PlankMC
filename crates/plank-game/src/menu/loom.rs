//! The loom menu (`LoomMenu`, menu type `minecraft:loom`).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | banner (local 0) |
//! | 1 | dye (local 1) |
//! | 2 | pattern item (local 2) |
//! | 3 | result (local 3) |
//! | 4 .. 31 | main inventory (9-35) |
//! | 31 .. 40 | hotbar (0-8) |
//!
//! With a banner and a dye in place, the selectable patterns are the ones the pattern item
//! provides, or the `no_item_required` set when that slot is empty. A single selectable
//! pattern is selected on its own; otherwise the earlier selection survives only when its
//! pattern is still listed. The result is the banner (one item) with the selected pattern in
//! the dye's colour added on top, and nothing once the banner already has six layers. Taking
//! it removes one banner and one dye (the selection resets when either runs out) and plays
//! `minecraft:ui.loom.take_result` at most once per game tick.

use plank_items::components::deep::BannerLayer;
use plank_items::components::scalar::DyeColor;
use plank_items::registry::{BannerPatterns, Holder, HolderSet, Ref};
use plank_items::{ComponentType, ComponentValue, ItemSlot, ItemStack};
use std::sync::Arc;

use super::chest::menu_type_id;
use super::quick_move::move_item_stack_to;
use super::slot::{Slot, SlotKind, Source, WsRule};
use super::workstation::{
    Pitch, WorkContext, WorkEffect, clear_container, local_stack, may_place, set_local,
};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, MenuPacket, PlayerState};

/// The banner slot.
pub const SLOT_BANNER: usize = 0;
/// The dye slot.
pub const SLOT_DYE: usize = 1;
/// The pattern item slot.
pub const SLOT_PATTERN: usize = 2;
/// The result slot.
pub const SLOT_RESULT: usize = 3;
/// The menu's slot count.
pub const SLOT_COUNT: usize = 40;
/// The most layers a banner can have.
pub const MAX_LAYERS: usize = 6;

/// The `minecraft:loom` menu id.
pub fn loom_menu_type() -> Option<i32> {
    menu_type_id("minecraft:loom")
}

/// `getSelectablePatterns`: the pattern ids a pattern stack offers (all the
/// `no_item_required` ones for an empty stack).
pub fn selectable_patterns(pattern: &ItemStack) -> Vec<u32> {
    let tag_ids = |name: &str| {
        plank_data::tags::registry_tag("minecraft:banner_pattern", name)
            .map_or_else(Vec::new, |tag| tag.ids.to_vec())
    };
    if pattern.is_empty() {
        return tag_ids("minecraft:no_item_required");
    }
    match pattern.get(ComponentType::PROVIDES_BANNER_PATTERNS) {
        Some(ComponentValue::BannerPatternSet(set)) => match &**set {
            HolderSet::Direct(entries) => entries.iter().map(|e| e.id()).collect(),
            HolderSet::Tag(tag) => tag_ids(tag.as_str()),
        },
        _ => Vec::new(),
    }
}

fn layers_of(banner: &ItemStack) -> Vec<BannerLayer> {
    match banner.get(ComponentType::BANNER_PATTERNS) {
        Some(ComponentValue::BannerPatterns(layers)) => (**layers).clone(),
        _ => Vec::new(),
    }
}

/// The loom's rules.
#[derive(Debug)]
pub struct LoomMenu {
    ctx: WorkContext,
    selected: i32,
    selectable: Vec<u32>,
    last_sound_time: i64,
}

impl LoomMenu {
    /// A loom menu's rules.
    pub const fn new(ctx: WorkContext) -> Self {
        Self {
            ctx,
            // Paper's shared data slot starts at 0, not -1.
            selected: 0,
            selectable: Vec::new(),
            last_sound_time: -1,
        }
    }

    fn valid_index(&self, index: i32) -> bool {
        usize::try_from(index).is_ok_and(|i| i < self.selectable.len())
    }

    /// `setupResultSlot`.
    fn setup_result(access: &mut Access<'_>, pattern: u32) {
        let banner = local_stack(access, SLOT_BANNER);
        let dye = local_stack(access, SLOT_DYE);
        let mut result = ItemStack::EMPTY;
        if !banner.is_empty()
            && !dye.is_empty()
            && let Some(ComponentValue::Enum(color)) = dye.get(ComponentType::DYE)
            && let Some(color) = DyeColor::from_index(usize::from(*color))
            && let Some(pattern) = Ref::<BannerPatterns>::from_id(pattern)
        {
            result = banner.copy_with_count(1);
            let mut layers = layers_of(&banner);
            layers.push(BannerLayer {
                pattern: Holder::Reference(pattern),
                color,
            });
            result.set(
                ComponentType::BANNER_PATTERNS,
                ComponentValue::BannerPatterns(Arc::new(layers)),
            );
        }
        if result != local_stack(access, SLOT_RESULT) {
            set_local(access, SLOT_RESULT, result);
        }
    }

    /// `slotsChanged`.
    fn update(&mut self, access: &mut Access<'_>) {
        let banner = local_stack(access, SLOT_BANNER);
        let dye = local_stack(access, SLOT_DYE);
        let pattern_stack = local_stack(access, SLOT_PATTERN);
        if banner.is_empty() || dye.is_empty() {
            set_local(access, SLOT_RESULT, ItemStack::EMPTY);
            self.selectable.clear();
            self.selected = -1;
            return;
        }
        let previous = std::mem::take(&mut self.selectable);
        let valid = usize::try_from(self.selected).is_ok_and(|i| i < previous.len());
        self.selectable = selectable_patterns(&pattern_stack);
        let display = if self.selectable.len() == 1 {
            self.selected = 0;
            Some(self.selectable[0])
        } else if !valid {
            self.selected = -1;
            None
        } else {
            let value = previous[usize::try_from(self.selected).unwrap_or(0)];
            if let Some(index) = self.selectable.iter().position(|&p| p == value) {
                self.selected = i32::try_from(index).unwrap_or(-1);
                Some(value)
            } else {
                self.selected = -1;
                None
            }
        };
        match display {
            Some(pattern) => {
                if layers_of(&banner).len() >= MAX_LAYERS {
                    self.selected = -1;
                    set_local(access, SLOT_RESULT, ItemStack::EMPTY);
                } else {
                    Self::setup_result(access, pattern);
                }
            }
            None => set_local(access, SLOT_RESULT, ItemStack::EMPTY),
        }
    }
}

/// Destination for a shift-click from `clicked_index` holding `held`.
fn destination_for_shift_click(clicked_index: usize, held: &ItemStack) -> (usize, usize, bool) {
    if clicked_index == SLOT_RESULT {
        (4, SLOT_COUNT, true)
    } else if clicked_index < SLOT_RESULT {
        (4, SLOT_COUNT, false)
    } else if may_place(WsRule::Banner, held) {
        (SLOT_BANNER, SLOT_BANNER + 1, false)
    } else if may_place(WsRule::Dye, held) {
        (SLOT_DYE, SLOT_DYE + 1, false)
    } else if may_place(WsRule::BannerPattern, held) {
        (SLOT_PATTERN, SLOT_PATTERN + 1, false)
    } else if (4..31).contains(&clicked_index) {
        (31, SLOT_COUNT, false)
    } else {
        (4, 31, false)
    }
}

impl MenuLogic for LoomMenu {
    fn menu_type(&self) -> Option<i32> {
        loom_menu_type()
    }

    fn quick_move_stack(
        &mut self,
        menu_core: &mut MenuCore,
        slot_access: &mut Access<'_>,
        _player: &PlayerState,
        clicked_index: usize,
        output: &mut MenuOutput,
    ) -> ItemStack {
        let Some(clicked_entry) = menu_core.slots.get(clicked_index).copied() else {
            return ItemStack::EMPTY;
        };
        let Some(mut clicked_stack) = slot_access.stack(&clicked_entry) else {
            output.refused_locked = true;
            return ItemStack::EMPTY;
        };
        if clicked_stack.is_empty() {
            return ItemStack::EMPTY;
        }
        let stack_before_move = clicked_stack.clone();
        let (range_first, range_past_last, visit_backwards) =
            destination_for_shift_click(clicked_index, &clicked_stack);
        let moved = move_item_stack_to(
            menu_core,
            slot_access,
            output,
            &mut clicked_stack,
            range_first,
            range_past_last,
            visit_backwards,
        );
        if !moved {
            return ItemStack::EMPTY;
        }
        if clicked_stack.is_empty() {
            slot_access.put_by_player(&clicked_entry, ItemStack::EMPTY, output);
        } else {
            slot_access.put_in_place(&clicked_entry, clicked_stack.clone());
        }
        if clicked_stack.count() == stack_before_move.count() {
            return ItemStack::EMPTY;
        }
        self.on_take(
            menu_core,
            slot_access,
            clicked_index,
            &clicked_stack,
            output,
        );
        stack_before_move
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
        for slot in [SLOT_BANNER, SLOT_DYE] {
            let mut stack = local_stack(access, slot);
            stack.shrink(1);
            set_local(access, slot, stack);
        }
        if local_stack(access, SLOT_BANNER).is_empty() || local_stack(access, SLOT_DYE).is_empty() {
            self.selected = -1;
        }
        let time = self.ctx.lock().game_time;
        if self.last_sound_time != time {
            self.ctx.push(WorkEffect::Sound {
                name: "minecraft:ui.loom.take_result",
                volume: 1.0,
                pitch: Pitch::Fixed(1.0),
            });
            self.last_sound_time = time;
        }
        // `Slot.remove` runs `setChanged`, which is `slotsChanged` of the input container.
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

    fn click_button(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        _player: &PlayerState,
        button: i32,
        out: &mut MenuOutput,
    ) -> bool {
        if !self.valid_index(button) {
            return false;
        }
        // Paper: `sendAllDataToRemote` before the new index is stored.
        core.send_all_data(&*self, access, out);
        out.packets.push(MenuPacket::OffHand);
        self.selected = button;
        let pattern = self.selectable[usize::try_from(button).unwrap_or(0)];
        Self::setup_result(access, pattern);
        true
    }

    fn removed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        set_local(access, SLOT_RESULT, ItemStack::EMPTY);
        clear_container(access, player, out, 3);
    }

    fn data_slots(&self) -> Vec<i32> {
        vec![self.selected]
    }
}

/// `LoomMenu` with window id `container_id`.
pub fn new_menu(container_id: i32, ctx: WorkContext) -> Menu {
    let mut slots = Vec::with_capacity(SLOT_COUNT);
    slots.push(Slot::new(
        Source::Local,
        SLOT_BANNER,
        SlotKind::Ws(WsRule::Banner),
    ));
    slots.push(Slot::new(
        Source::Local,
        SLOT_DYE,
        SlotKind::Ws(WsRule::Dye),
    ));
    slots.push(Slot::new(
        Source::Local,
        SLOT_PATTERN,
        SlotKind::Ws(WsRule::BannerPattern),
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
        vec![ItemSlot::Empty; 4],
        Box::new(LoomMenu::new(ctx)),
    )
}

#[cfg(test)]
mod tests;
