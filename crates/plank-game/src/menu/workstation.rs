//! What the workstation menus share (v1 menus: anvil, enchanting table, grindstone,
//! stonecutter, smithing table, loom, cartography table, beacon).
//!
//! * [`WorkContext`]: the player facts the menu hooks cannot be handed (experience level,
//!   creative mode, the enchantment seed), refreshed by the application before every menu
//!   operation, and the [`WorkEffect`]s a menu asks the application to perform (charging
//!   levels, sounds, level events, the anvil's damage roll, experience orbs), drained after
//!   the operation.
//! * [`WsRule`] placement rules ([`may_place`]) and stack helpers the menus use.
//! * [`clear_container`]: `AbstractContainerMenu.clearContainer` for the menu's input slots.
//!
//! The menus own no block: the application keeps where the station is and when it stops
//! being valid.

use crate::recipe::RecipeIdx;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use plank_items::components::records::Enchantments as EnchantmentsComponent;
use plank_items::registry::Ref;
use plank_items::{ComponentType, ComponentValue, ItemSlot, ItemStack};

use super::quick_move::move_item_stack_to;
use super::slot::WsRule;
use super::{Access, MenuCore, MenuLogic, MenuOutput, PlayerState, drop_or_place_in_inventory};
use crate::inventory::durability::is_damageable;
use crate::loot::random::{LegacyRandom, RandomSource};

/// The pitch of a [`WorkEffect::Sound`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pitch {
    /// A fixed pitch.
    Fixed(f32),
    /// `random.nextFloat() * 0.1 + 0.9` (the enchanting table).
    EnchantRandom,
}

/// Something a menu asks the application to do at the station.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkEffect {
    /// `giveExperienceLevels(-levels)`.
    ChargeLevels(i32),
    /// The anvil was used (`AnvilMenu.onTake`): a chance to damage it, else the use event.
    AnvilUsed,
    /// A sound at the station (`SoundSource.BLOCKS`).
    Sound {
        /// The sound event.
        name: &'static str,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: Pitch,
    },
    /// A level event at the station (`levelEvent(id, pos, 0)`).
    LevelEvent(i32),
    /// Experience orbs dropped at the station (`ExperienceOrb.award`).
    ExperienceOrbs(i32),
    /// An enchantment was performed (`onEnchantmentPerformed`: levels spent, a new seed).
    EnchantPerformed {
        /// The levels the button costs (and the lapis count).
        levels: i32,
        /// The player's new `enchantmentSeed`.
        seed: i32,
    },
    /// The beacon's effects were chosen (`BeaconMenu.updateEffects`).
    BeaconEffects {
        /// The primary effect's `minecraft:mob_effect` id.
        primary: Option<u32>,
        /// The secondary effect's id.
        secondary: Option<u32>,
    },
}

/// The shared state of a [`WorkContext`].
#[derive(Debug)]
pub struct WorkShared {
    /// The player's experience level.
    pub levels: i32,
    /// `hasInfiniteMaterials`.
    pub creative: bool,
    /// The player's `enchantmentSeed` when the menu opened.
    pub seed: i32,
    /// The enchanting table's bookshelf count (`isValidBookShelf` over the offsets), refreshed
    /// by the application.
    pub bookshelves: i32,
    /// The level's game time (for once-per-tick sounds).
    pub game_time: i64,
    /// The beacon's `ContainerData`: pyramid level, primary and secondary effect (encoded
    /// as registry id + 1, 0 for none), refreshed by the application.
    pub beacon: [i32; 3],
    /// The saved maps of the level the station is in, by map id: scale and whether locked
    /// (the cartography table reads them), refreshed by the application.
    pub maps: std::collections::HashMap<i32, (i8, bool)>,
    /// The player's random for the seeds it draws (`Player.random.nextInt()`).
    pub random: LegacyRandom,
    /// What the menus asked for since the application last drained them.
    pub effects: Vec<WorkEffect>,
    /// The player's recipe book, for the `crafted` statistic of a taken result (set by the
    /// application when the menu opens; `None` in tests without a book).
    pub book: Option<super::crafting::CraftingContext>,
}

/// A workstation menu's link to the application (one game thread: the lock is never
/// contended).
#[derive(Debug, Clone)]
pub struct WorkContext(Arc<Mutex<WorkShared>>);

impl Default for WorkContext {
    fn default() -> Self {
        Self::new(0, false, 0, 0)
    }
}

impl WorkContext {
    /// A context with the player's facts; `random_seed` seeds the draws of new enchantment
    /// seeds.
    pub fn new(levels: i32, creative: bool, seed: i32, random_seed: i64) -> Self {
        Self(Arc::new(Mutex::new(WorkShared {
            levels,
            creative,
            seed,
            bookshelves: 0,
            game_time: 0,
            beacon: [0; 3],
            maps: std::collections::HashMap::new(),
            random: LegacyRandom::new(random_seed),
            effects: Vec::new(),
            book: None,
        })))
    }

    /// Locks the shared state.
    pub fn lock(&self) -> MutexGuard<'_, WorkShared> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Refreshes the player's facts.
    pub fn refresh(&self, levels: i32, creative: bool) {
        let mut shared = self.lock();
        shared.levels = levels;
        shared.creative = creative;
    }

    /// The next `Player.random.nextInt()`.
    pub fn next_int(&self) -> i32 {
        self.lock().random.next_int()
    }

    /// Asks the application to perform `effect`.
    pub fn push(&self, effect: WorkEffect) {
        self.lock().effects.push(effect);
    }

    /// The effects asked since the last call, in order.
    pub fn take_effects(&self) -> Vec<WorkEffect> {
        std::mem::take(&mut self.lock().effects)
    }

    /// Sets the player's recipe book (the application, when the menu opens).
    pub fn set_book(&self, book: super::crafting::CraftingContext) {
        self.lock().book = Some(book);
    }

    /// `awardUsedRecipes` of a take that consumed `ingredients`: the `recipe_crafted`
    /// trigger, and a recipe that is not special becomes known.
    pub fn note_used_recipe(&self, recipe: RecipeIdx, ingredients: Vec<ItemStack>) {
        let book = self.lock().book.clone();
        if let Some(book) = book {
            let manager = crate::recipe::manager();
            let mut context = book.lock();
            context.book.note_crafted(recipe, ingredients);
            if manager
                .get(recipe)
                .is_some_and(|recipe| !recipe.is_special())
            {
                context.book.award_crafted(manager, recipe);
            }
        }
    }

    /// Remembers a taken result for the `crafted` statistic, when a book is set.
    pub fn note_result(&self, stack: ItemStack) {
        let book = self.lock().book.clone();
        if let Some(book) = book {
            book.lock().book.note_result(stack);
        }
    }
}

/// Whether `stack`'s item is in the item tag `tag` (`minecraft:...`, without `#`).
pub fn in_item_tag(stack: &ItemStack, tag: &str) -> bool {
    !stack.is_empty()
        && plank_data::tags::registry_tag("minecraft:item", tag)
            .is_some_and(|tag| tag.contains(u32::from(stack.item().raw())))
}

/// `ItemStack.is(item)` by name.
pub fn is_item(stack: &ItemStack, name: &str) -> bool {
    !stack.is_empty() && stack.item().name() == name
}

/// The levels of an `enchantments` or `stored_enchantments` component.
pub fn enchantment_levels(stack: &ItemStack, ty: ComponentType) -> Vec<(u32, i32)> {
    match stack.get(ty) {
        Some(ComponentValue::Enchantments(enchantments)) => enchantments
            .levels
            .iter()
            .map(|(enchantment, level)| (enchantment.id(), *level))
            .collect(),
        _ => Vec::new(),
    }
}

/// `EnchantmentHelper.hasAnyEnchantments`.
pub fn has_any_enchantments(stack: &ItemStack) -> bool {
    !enchantment_levels(stack, ComponentType::ENCHANTMENTS).is_empty()
        || !enchantment_levels(stack, ComponentType::STORED_ENCHANTMENTS).is_empty()
}

/// `ItemStack.getHoverName().getString()`: the custom name, else the item name component,
/// else the item's translated name.
pub fn hover_name(stack: &ItemStack) -> String {
    for ty in [ComponentType::CUSTOM_NAME, ComponentType::ITEM_NAME] {
        if let Some(ComponentValue::Text(text)) = stack.get(ty)
            && let Some(component) = text.component()
        {
            // `getString` renders translatables through the language; the installed
            // English table carries the item and block names.
            if let plank_types::text::Content::Translatable { key, args, .. } = &component.content
                && let Some(template) = plank_data::lang::get(key)
            {
                let rendered: Vec<String> = args
                    .iter()
                    .map(plank_types::text::TranslationArg::to_plain_string)
                    .collect();
                return plank_data::lang::format(
                    template,
                    &rendered.iter().map(String::as_str).collect::<Vec<_>>(),
                );
            }
            return component.to_plain_string();
        }
    }
    let name = stack.item().name();
    let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
    for kind in ["item", "block"] {
        let key = format!("{kind}.{namespace}.{}", path.replace('/', "."));
        if let Some(text) = plank_data::lang::get(&key) {
            return text.to_owned();
        }
    }
    name.to_owned()
}

/// `EnchantmentHelper.getComponentType`.
pub fn enchantment_component(stack: &ItemStack) -> ComponentType {
    if is_item(stack, "minecraft:enchanted_book") {
        ComponentType::STORED_ENCHANTMENTS
    } else {
        ComponentType::ENCHANTMENTS
    }
}

/// `EnchantmentHelper.setEnchantments`.
pub fn set_enchantments(stack: &mut ItemStack, levels: &[(u32, i32)]) {
    let ty = enchantment_component(stack);
    let mut map = std::collections::BTreeMap::new();
    for &(id, level) in levels {
        if let Some(enchantment) = Ref::from_id(id)
            && level > 0
        {
            map.insert(enchantment, level);
        }
    }
    stack.set(
        ty,
        ComponentValue::Enchantments(Arc::new(EnchantmentsComponent { levels: map })),
    );
}

/// `ItemStack.enchant(enchantment, level)`: raises the enchantment to `level` when it is
/// lower (`ItemEnchantments.Mutable.upgrade`).
pub fn upgrade_enchantment(stack: &mut ItemStack, id: u32, level: i32) {
    let mut levels = enchantment_levels(stack, enchantment_component(stack));
    match levels.iter_mut().find(|(other, _)| *other == id) {
        Some(entry) => entry.1 = entry.1.max(level),
        None => levels.push((id, level)),
    }
    set_enchantments(stack, &levels);
}

/// `ItemStack.isValidRepairItem(other)`: `other` is in the `repairable` items of `stack`.
pub fn is_valid_repair_item(stack: &ItemStack, other: &ItemStack) -> bool {
    use plank_items::registry::HolderSet;
    let Some(ComponentValue::Repairable(repairable)) = stack.get(ComponentType::REPAIRABLE) else {
        return false;
    };
    if other.is_empty() {
        return false;
    }
    match &repairable.items {
        HolderSet::Tag(tag) => in_item_tag(other, tag.as_str()),
        direct @ HolderSet::Direct(_) => direct.contains_direct(u32::from(other.item().raw())),
    }
}

/// `ItemStack.setDamageValue`: clamped to `0..=max_damage`.
pub fn set_damage(stack: &mut ItemStack, damage: i32) {
    let max = stack.max_damage().unwrap_or(0);
    stack.set(
        ComponentType::DAMAGE,
        ComponentValue::Int(damage.clamp(0, max)),
    );
}

/// `Slot.mayPlace` of a workstation input slot.
pub fn may_place(rule: WsRule, stack: &ItemStack) -> bool {
    match rule {
        WsRule::Any | WsRule::EnchantTarget => true,
        WsRule::Lapis => is_item(stack, "minecraft:lapis_lazuli"),
        WsRule::Grindable => is_damageable(stack) || has_any_enchantments(stack),
        WsRule::Banner => in_item_tag(stack, "minecraft:banners"),
        WsRule::Dye => in_item_tag(stack, "minecraft:loom_dyes") && stack.has(ComponentType::DYE),
        WsRule::BannerPattern => {
            in_item_tag(stack, "minecraft:loom_patterns")
                && stack.has(ComponentType::PROVIDES_BANNER_PATTERNS)
        }
        WsRule::Map => stack.has(ComponentType::MAP_ID),
        WsRule::MapExtra => {
            is_item(stack, "minecraft:paper")
                || is_item(stack, "minecraft:map")
                || is_item(stack, "minecraft:glass_pane")
        }
        WsRule::BeaconPayment => in_item_tag(stack, "minecraft:beacon_payment_items"),
        WsRule::SmithTemplate | WsRule::SmithBase | WsRule::SmithAddition => {
            super::smithing::may_place(rule, stack)
        }
    }
}

/// `clearContainer(player, container)` for the first `count` local slots: every stack goes
/// back into the inventory, or is dropped when the player is gone.
pub fn clear_container(
    access: &mut Access<'_>,
    player: &PlayerState,
    out: &mut MenuOutput,
    count: usize,
) {
    for index in 0..count {
        let Some(slot) = access.local.get_mut(index) else {
            continue;
        };
        if let ItemSlot::Stack(stack) = std::mem::take(slot) {
            drop_or_place_in_inventory(access.inventory, stack, player, out);
        }
    }
}

/// The local stack at `index` (empty when none).
pub fn local_stack(access: &Access<'_>, index: usize) -> ItemStack {
    access
        .local
        .get(index)
        .and_then(ItemSlot::stack)
        .cloned()
        .unwrap_or_default()
}

/// Writes the local slot `index` without marking the access changed (a menu's own
/// bookkeeping: results and consumed inputs).
pub fn set_local(access: &mut Access<'_>, index: usize, stack: ItemStack) {
    if let Some(slot) = access.local.get_mut(index) {
        *slot = ItemSlot::from_stack(stack);
    }
}

/// The quick move of the item-combiner menus (`ItemCombinerMenu.quickMoveStack`: anvil,
/// smithing table): `result` is the result slot's index, the inputs come before it, then the
/// 27 main-inventory slots and the 9 hotbar slots. `can_move_into_inputs` is
/// `canMoveIntoInputSlots` for the clicked stack.
#[allow(clippy::too_many_arguments)]
pub fn combiner_quick_move<L: MenuLogic>(
    logic: &mut L,
    core: &mut MenuCore,
    access: &mut Access<'_>,
    _player: &PlayerState,
    index: usize,
    result: usize,
    can_move_into_inputs: &dyn Fn(&ItemStack) -> bool,
    out: &mut MenuOutput,
) -> ItemStack {
    let Some(slot) = core.slots.get(index).copied() else {
        return ItemStack::EMPTY;
    };
    let Some(mut stack) = access.stack(&slot) else {
        out.refused_locked = true;
        return ItemStack::EMPTY;
    };
    if stack.is_empty() {
        return ItemStack::EMPTY;
    }
    let clicked = stack.clone();
    let inventory_start = result + 1;
    let inventory_end = inventory_start + 27;
    let use_row_end = inventory_end + 9;
    let moved = if index == result {
        move_item_stack_to(
            core,
            access,
            out,
            &mut stack,
            inventory_start,
            use_row_end,
            true,
        )
    } else if index < result {
        move_item_stack_to(
            core,
            access,
            out,
            &mut stack,
            inventory_start,
            use_row_end,
            false,
        )
    } else if can_move_into_inputs(&stack) && index >= inventory_start && index < use_row_end {
        move_item_stack_to(core, access, out, &mut stack, 0, result, false)
    } else if index >= inventory_start && index < inventory_end {
        move_item_stack_to(
            core,
            access,
            out,
            &mut stack,
            inventory_end,
            use_row_end,
            false,
        )
    } else if index >= inventory_end && index < use_row_end {
        move_item_stack_to(
            core,
            access,
            out,
            &mut stack,
            inventory_start,
            inventory_end,
            false,
        )
    } else {
        true
    };
    if !moved {
        return ItemStack::EMPTY;
    }
    if stack.is_empty() {
        access.put_by_player(&slot, ItemStack::EMPTY, out);
    } else {
        access.put_in_place(&slot, stack.clone());
    }
    if stack.count() == clicked.count() {
        return ItemStack::EMPTY;
    }
    logic.on_take(core, access, index, &stack, out);
    clicked
}

/// A test harness for the workstation menus: a player's menus and inventory with one open
/// workstation menu.
#[cfg(test)]
pub(crate) mod harness {
    use plank_items::hash::HashedStackRef;
    use plank_items::{ItemId, ItemSlot, ItemStack};

    use super::WorkContext;
    use crate::inventory::player::PlayerInventory;
    use crate::menu::click::{Click, ClickInput};
    use crate::menu::{Menu, MenuOutput, PlayerMenus, PlayerState, split};

    /// A stack of `count` items named `name`.
    pub fn stack(name: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).expect(name), count)
    }

    /// The open menu of a test.
    pub struct Harness {
        pub menus: PlayerMenus,
        pub inventory: PlayerInventory,
        pub ctx: WorkContext,
        pub player: PlayerState,
    }

    impl Harness {
        /// Opens `menu` (window id 1) for a survival player of `levels` levels.
        pub fn new(menu: Menu, ctx: WorkContext, levels: i32) -> Self {
            plank_mojang::testing::install_registries().expect("official server jar");
            let player = PlayerState {
                creative: false,
                spectator: false,
                present: true,
                immobile: false,
                levels,
            };
            ctx.refresh(levels, false);
            let mut menus = PlayerMenus::new();
            let mut inventory = PlayerInventory::default();
            let mut out = MenuOutput::default();
            menus.set_open(menu, &mut inventory, None, &player, &mut out);
            menus.send_all_data(&mut inventory, None, &mut out);
            Self {
                menus,
                inventory,
                ctx,
                player,
            }
        }

        /// The open menu.
        pub fn menu(&mut self) -> &mut Menu {
            self.menus.open_menu_mut().expect("a menu is open")
        }

        /// The local stack at `index`.
        pub fn local(&mut self, index: usize) -> ItemStack {
            self.menu().local[index]
                .stack()
                .cloned()
                .unwrap_or_default()
        }

        /// Writes the local slot `index` the way a click does and runs the menu's
        /// `slotsChanged`.
        pub fn put(&mut self, index: usize, stack: ItemStack) {
            self.menu().local[index] = ItemSlot::from_stack(stack);
            self.slots_changed();
        }

        /// `slotsChanged` of the open menu.
        pub fn slots_changed(&mut self) {
            let mut out = MenuOutput::default();
            let inventory = &mut self.inventory;
            let menu = self.menus.open_menu_mut().expect("a menu is open");
            let (core, logic, mut access) = split!(menu, inventory, None);
            logic.slots_changed(core, &mut access, &mut out);
        }

        /// Runs `f` with the menu's logic parts.
        pub fn with_logic<R>(
            &mut self,
            f: impl FnOnce(
                &mut crate::menu::MenuCore,
                &mut dyn crate::menu::MenuLogic,
                &mut crate::menu::Access<'_>,
            ) -> R,
        ) -> R {
            let inventory = &mut self.inventory;
            let menu = self.menus.open_menu_mut().expect("a menu is open");
            let (core, logic, mut access) = split!(menu, inventory, None);
            f(core, logic.as_mut(), &mut access)
        }

        /// A click on the open menu.
        pub fn click(&mut self, slot: i32, button: i32, input: ClickInput) -> MenuOutput {
            let state_id = self.menu().core.state_id();
            let click = Click {
                container_id: 1,
                state_id,
                slot,
                button,
                input,
                changed: Vec::new(),
                carried: HashedStackRef::default(),
            };
            let mut out = MenuOutput::default();
            self.menus.handle_click(
                &click,
                &mut self.inventory,
                None,
                &self.player,
                true,
                &mut crate::loot::random::LegacyRandom::new(0),
                &mut out,
            );
            out
        }

        /// The carried stack.
        pub fn carried(&mut self) -> ItemStack {
            self.menu().core.carried.clone()
        }

        /// The slot of the open menu as the access sees it.
        pub fn slot(&mut self, index: usize) -> ItemStack {
            let slot = self.menu().core.slots[index];
            self.with_logic(|_, _, access| access.stack(&slot).unwrap_or_default())
        }

        /// Puts `stack` into inventory slot `index`.
        pub fn give(&mut self, index: usize, stack: ItemStack) {
            self.inventory.set_stack(index, stack);
        }

        /// The data slots of the open menu.
        pub fn data(&mut self) -> Vec<i32> {
            self.menu().logic.data_slots()
        }
    }
}
