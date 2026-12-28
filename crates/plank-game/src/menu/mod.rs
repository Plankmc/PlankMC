//! The menu engine (D21): slots bound to storages, remote slots (what the client is believed
//! to hold, forced or hashed), the carried stack, data slots, the 15-bit `stateId`,
//! `broadcastChanges`, full sends, the click table ([`click`]) and quick moves
//! ([`quick_move`]), with Paper's client-visible behaviours (II §6.3).
//!
//! The domain sends nothing: every operation appends [`MenuPacket`]s, item drops and
//! equipment sounds to a [`MenuOutput`] in the order vanilla would have sent or performed
//! them, and the application encodes them.
//!
//! A menu is a [`Menu`]: a [`MenuCore`] (slots and synchronisation state), the slots the menu
//! owns itself ([`Menu::local`]: crafting grids) and a [`MenuLogic`] with the menu type's
//! rules (quick move targets, cleanup on close). Stacks live in three places, chosen per slot
//! by [`Source`]: the player's [`PlayerInventory`], the menu's local slots, and an external
//! [`Storage`] (a chest's items) lent for each operation by whoever owns it. New menu types
//! (W4-M containers, W4-N crafting) only add a [`MenuLogic`] and a slot layout.
//!
//! [`PlayerMenus`] holds a player's window 0 (always present) and the open container menu.

pub mod anvil;
pub mod beacon;
pub mod brewing;
pub mod cartography;
pub mod chest;
pub mod click;
pub mod crafter;
pub mod crafting;
pub mod enchanting;
pub mod furnace;
pub mod generic_3x3;
pub mod grindstone;
pub mod hopper;
pub mod horse;
pub mod inventory_menu;
pub mod jukebox;
pub mod lectern;
pub mod loom;
pub mod merchant;
pub mod quick_move;
pub mod remote;
pub mod result_slot;
pub mod shulker;
pub mod slot;
pub mod smithing;
pub mod stonecutter;
pub mod workstation;

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use plank_items::components::equippable::EquipmentSlot;
use plank_items::components::records::SoundHolder;
use plank_items::hash::{HashCache, HashedStackRef};
use plank_items::{ItemSlot, ItemStack};

pub use self::click::{Click, ClickInput};
pub use self::remote::RemoteSlot;
pub use self::slot::{Slot, SlotKind, Source};
use self::slot::{equippable, stacks_match};
use crate::inventory::player::{ItemDrop, PlayerInventory, SLOT_OFFHAND};

/// Window 0's id.
pub const INVENTORY_CONTAINER_ID: i32 = 0;
/// The off-hand's slot in window 0 (`InventoryMenu.SHIELD_SLOT`).
pub const SHIELD_SLOT: usize = 45;
/// `stateId` is 15 bits.
const STATE_ID_MASK: i32 = 0x7FFF;

/// The player facts menu operations depend on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "four independent player facts, each read by name"
)]
pub struct PlayerState {
    /// Creative mode: infinite materials (`hasInfiniteMaterials`) and `isCreative`.
    pub creative: bool,
    /// Spectator mode.
    pub spectator: bool,
    /// Alive and connected: a returned carried stack goes back into the inventory; otherwise
    /// it is dropped (`dropOrPlaceInInventory`).
    pub present: bool,
    /// `Player.isImmobile` (dead or dying, sleeping, removed or disconnected): container
    /// clicks and button clicks from such a player are ignored outright.
    pub immobile: bool,
    /// The experience level (workstation menus charge and check it).
    pub levels: i32,
}

impl PlayerState {
    /// `Player.canDropItems`.
    pub const fn can_drop_items(&self) -> bool {
        self.present && !self.spectator
    }
}

/// A packet a menu operation produced.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuPacket {
    /// `container_set_content`.
    SetContent {
        /// Window id.
        container_id: i32,
        /// State id after the increment.
        state_id: i32,
        /// Every slot, in menu order.
        items: Vec<ItemStack>,
        /// The carried stack.
        carried: ItemStack,
    },
    /// `container_set_slot`.
    SetSlot {
        /// Window id.
        container_id: i32,
        /// State id after the increment.
        state_id: i32,
        /// Menu slot.
        slot: i16,
        /// The stack.
        stack: ItemStack,
    },
    /// `set_cursor_item`.
    SetCursor(ItemStack),
    /// `container_set_data`.
    SetData {
        /// Window id.
        container_id: i32,
        /// Data slot.
        id: i16,
        /// Value.
        value: i16,
    },
    /// Paper's off-hand resend after a full send made inside a menu operation: the caller
    /// replaces it with window 0's off-hand `container_set_slot` (it needs window 0's state id
    /// and the inventory).
    OffHand,
    /// `set_player_inventory` (an inventory index, applied by the client without a state id).
    SetPlayerInventory {
        /// Inventory index.
        slot: i32,
        /// The stack.
        stack: ItemStack,
    },
    /// `container_close`.
    Close {
        /// Window id.
        container_id: i32,
    },
}

/// Where a menu sound is played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuSoundPos {
    /// At the player who acted (vanilla `Entity.playSound`).
    Player,
    /// At the centre of the block the player stands in (vanilla `Level.playSound` with a
    /// block position).
    Block,
}

/// The pitch of a menu sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MenuPitch {
    /// A fixed pitch.
    Fixed(f32),
    /// `base + spread × nextFloat` from the level random (vanilla's random pitches).
    Random {
        /// The lowest pitch.
        base: f32,
        /// The range above it.
        spread: f32,
    },
}

/// A sound a menu operation played (`Entity.playSound` / `Level.playSound`).
#[derive(Debug, Clone, PartialEq)]
pub struct MenuSound {
    /// The sound (a registry entry or an inline holder).
    pub sound: SoundHolder,
    /// Where it is played.
    pub pos: MenuSoundPos,
    /// Volume.
    pub volume: f32,
    /// Pitch.
    pub pitch: MenuPitch,
    /// The player who acted does not hear it (vanilla `Player.playSound` passes itself as the
    /// excepted entity; `Level.playSound` passes none).
    pub except_player: bool,
    /// How many of the operation's packets came before it: vanilla plays the sound while the
    /// operation runs, before the packets it sends afterwards.
    pub at: usize,
}

/// An advancement award a menu operation fired (`Slot.onTake` of the brewing stand,
/// the enchanting button): the application fires it for the clicking player at `at`,
/// the packet count where it happened.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuAward {
    /// `CriteriaTriggers.BREWED_POTION` of a taken potion: the taken stack and its
    /// potion id.
    BrewedPotion {
        /// Packets sent before it.
        at: usize,
        /// The taken stack.
        item: ItemStack,
        /// The potion's effect id.
        potion: Option<String>,
    },
    /// `CriteriaTriggers.ENCHANTED_ITEM` of a performed enchantment: the enchanted
    /// stack and the levels paid.
    EnchantedItem {
        /// Packets sent before it.
        at: usize,
        /// The enchanted stack.
        item: ItemStack,
        /// The levels paid.
        levels: i32,
    },
}

/// An equipment slot the player set through a menu (`onEquipItem`): its game event is told
/// by the application, which knows where the player is.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuEquip {
    /// The equipment slot.
    pub slot: EquipmentSlot,
    /// What it held.
    pub previous: ItemStack,
    /// What it holds now.
    pub new: ItemStack,
}

/// What a menu operation produced besides state changes, in order of occurrence per kind.
#[derive(Debug, Default)]
pub struct MenuOutput {
    /// Packets for the player.
    pub packets: Vec<MenuPacket>,
    /// Stacks the player throws.
    pub drops: Vec<ItemDrop>,
    /// For each drop pushed with [`MenuOutput::push_drop`], how many packets came before it:
    /// vanilla spawns the item during the operation, between those packets and the next.
    pub drop_marks: Vec<usize>,
    /// Sounds played during the operation (equipment, bundles).
    pub sounds: Vec<MenuSound>,
    /// A click touched a locked slot (D19) and was refused.
    pub refused_locked: bool,
    /// Advancement awards the operation fired, in order.
    pub awards: Vec<MenuAward>,
    /// Equipment slots the player changed, in order.
    pub equips: Vec<MenuEquip>,
}

impl MenuOutput {
    /// Records a drop at the current point of the operation (see [`MenuOutput::drop_marks`]).
    pub fn push_drop(&mut self, drop: ItemDrop) {
        self.drop_marks.push(self.packets.len());
        self.drops.push(drop);
    }

    /// Records that `slot` went from `previous` to `new`; nothing when the item and its
    /// components stay.
    pub fn record_equip(&mut self, slot: EquipmentSlot, previous: ItemStack, new: ItemStack) {
        if !previous.is_same_item_same_components(&new) {
            self.equips.push(MenuEquip {
                slot,
                previous,
                new,
            });
        }
    }
}

/// A block entity's data slots shared between its menus and whoever refreshes them from the
/// live store (`ContainerData`; M9b design D30): furnaces and brewing stands. The application
/// refreshes the values before each menu operation and broadcast, so a change a ticker made in
/// one tick reaches the viewers with the next tick's menu broadcast.
#[derive(Debug, Default)]
pub struct SharedData(Vec<AtomicI32>);

impl SharedData {
    /// Data slots showing `values`.
    pub fn new(values: &[i32]) -> Arc<Self> {
        Arc::new(Self(values.iter().map(|&v| AtomicI32::new(v)).collect()))
    }

    /// Shows `values` (extra values are ignored, missing ones keep theirs).
    pub fn set(&self, values: &[i32]) {
        for (slot, &value) in self.0.iter().zip(values) {
            slot.store(value, Ordering::Relaxed);
        }
    }

    /// The current values.
    pub fn values(&self) -> Vec<i32> {
        self.0
            .iter()
            .map(|slot| slot.load(Ordering::Relaxed))
            .collect()
    }
}

/// A storage outside the player and the menu (a container block's items).
pub trait Storage {
    /// Number of slots.
    fn size(&self) -> usize;
    /// The slot at `index`.
    fn get(&self, index: usize) -> &ItemSlot;
    /// Replaces the slot at `index`.
    fn set(&mut self, index: usize, slot: ItemSlot);
    /// Writes the slot at `index` as a stack modified in place (`grow`, `shrink`): no
    /// `setItem`, so nothing is counted. Storages whose [`Storage::set`] counts a `setChanged`
    /// or applies a rule override it.
    fn set_in_place(&mut self, index: usize, slot: ItemSlot) {
        self.set(index, slot);
    }
    /// `Container.setChanged` (block entities mark their chunk dirty).
    fn set_changed(&mut self) {}
    /// `Container.removeItem` after the caller split the taken items off slot `index`: `rest`
    /// is what stays (the stack shrank in place: no `setItem`), then the removal's own
    /// `setChanged`. Storages whose [`Storage::set`] counts a `setChanged` override it.
    fn remove_item(&mut self, index: usize, rest: ItemSlot) {
        self.set(index, rest);
        self.set_changed();
    }
    /// The data slots of the block entity behind the storage, when the lending carries its
    /// keys (a furnace's kind-aware slots): menus with data slots read them in their slot
    /// listener, so a click that changed them (the slot-0 rule) shows them in its own
    /// broadcast, as vanilla's live `ContainerData` does. `None` otherwise.
    fn data_slots(&self) -> Option<Vec<i32>> {
        None
    }
}

impl Storage for Vec<ItemSlot> {
    fn size(&self) -> usize {
        self.len()
    }

    fn get(&self, index: usize) -> &ItemSlot {
        self.as_slice().get(index).unwrap_or(&ItemSlot::Empty)
    }

    fn set(&mut self, index: usize, slot: ItemSlot) {
        if let Some(target) = self.get_mut(index) {
            *target = slot;
        }
    }
}

/// How the next result `onTake` counts its `crafted` statistic (vanilla's `ResultSlot`
/// `removeCount`, which grows in `remove`, `onQuickCraft` and `onSwapCraft` and is spent by
/// `checkTakeAchievements`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TakeCraft {
    /// The take came through `Slot.remove` (`tryRemove`): the taken stack's count.
    #[default]
    Removed,
    /// The take came through `Slot.remove` of a result slot, which gives the whole stack
    /// but adds only the amount asked for to `removeCount`.
    Asked(i32),
    /// A number-key swap take: `onSwapCraft(count)` (only the empty-source branch passes the
    /// target's count; the other swap branches pass 0).
    Swap(i32),
    /// A quick-move take: `onQuickCraft` counted what moved.
    Quick(i32),
}

/// The storages a menu operation reads and writes.
pub struct Access<'a> {
    /// The player's inventory.
    pub inventory: &'a mut PlayerInventory,
    /// The menu's own slots.
    pub local: &'a mut Vec<ItemSlot>,
    /// An external storage, when the menu shows one.
    pub external: Option<&'a mut dyn Storage>,
    /// Whether a local slot was written (crafting grids recompute their result).
    pub local_changed: bool,
    /// How many times vanilla notifies the menu of a change to its input container during
    /// this operation (`Container.setChanged`, once per `setItem`, `Slot.set`, `removeItem`
    /// and explicit `Slot.setChanged`): menus that send their whole state on each notification
    /// repeat it that many times.
    pub local_notifications: u32,
    /// The mount equipment slots (a bit per local index) that the operation set
    /// (`Slot.set`, as opposed to a change in place).
    pub equipment_sets: u32,
    /// How the next result `onTake` counts its `crafted` statistic (see [`TakeCraft`]); the
    /// click engine sets it for swap takes, a menu's quick move for its own, and a result
    /// menu that counts spends it (`std::mem::take`).
    pub take_craft: TakeCraft,
    /// The level random of a click (`Entity.level().getRandom()`), where a menu sound's
    /// pitch is drawn as vanilla draws it; `None` off the click path.
    pub random: Option<&'a mut dyn crate::loot::random::RandomSource>,
}

impl Access<'_> {
    /// The storage slot behind a menu slot.
    pub fn slot(&self, slot: &Slot) -> &ItemSlot {
        match slot.source {
            Source::Inventory => self.inventory.get(slot.index),
            Source::Local => self
                .local
                .as_slice()
                .get(slot.index)
                .unwrap_or(&ItemSlot::Empty),
            Source::External => self
                .external
                .as_deref()
                .map_or(&ItemSlot::Empty, |storage| storage.get(slot.index)),
        }
    }

    /// The decoded stack behind a menu slot (`None` when locked).
    pub fn stack(&self, slot: &Slot) -> Option<ItemStack> {
        match self.slot(slot) {
            ItemSlot::Empty => Some(ItemStack::EMPTY),
            ItemSlot::Stack(stack) => Some(stack.clone()),
            ItemSlot::Locked(_) => None,
        }
    }

    /// Writes a stack (`Slot.set`, which also marks the storage changed). A locked slot is
    /// never overwritten.
    pub fn put(&mut self, slot: &Slot, stack: ItemStack) {
        if self.slot(slot).is_locked() {
            debug_assert!(false, "write to a locked slot");
            return;
        }
        let value = ItemSlot::from_stack(stack);
        match slot.source {
            Source::Inventory => self.inventory.set(slot.index, value),
            Source::Local => {
                if let Some(target) = self.local.get_mut(slot.index) {
                    *target = value;
                    self.local_changed = true;
                    if matches!(slot.kind, SlotKind::MountArmor(..)) {
                        self.equipment_sets |= 1 << slot.index;
                    }
                    // `setItem` and `Slot.set`'s own `setChanged`.
                    self.notify_local(slot, 2);
                }
            }
            Source::External => {
                if let Some(storage) = self.external.as_deref_mut() {
                    storage.set(slot.index, value);
                    storage.set_changed();
                }
            }
        }
    }

    /// A stack modified in place (`grow`, `shrink`), then `Slot.setChanged`: an external
    /// storage counts one `setChanged` and no `setItem`. A locked slot is never overwritten.
    pub fn put_in_place(&mut self, slot: &Slot, stack: ItemStack) {
        if self.slot(slot).is_locked() {
            debug_assert!(false, "write to a locked slot");
            return;
        }
        if slot.source == Source::External {
            if let Some(storage) = self.external.as_deref_mut() {
                storage.set_in_place(slot.index, ItemSlot::from_stack(stack));
                storage.set_changed();
            }
        } else if let Some(target) = self.local.get_mut(slot.index)
            && slot.source == Source::Local
        {
            *target = ItemSlot::from_stack(stack);
            self.local_changed = true;
            self.notify_local(slot, 1);
        } else {
            self.put(slot, stack);
        }
    }

    /// Counts `times` notifications of the menu's input container for a write to `slot` (the
    /// result slot's container has no listener).
    fn notify_local(&mut self, slot: &Slot, times: u32) {
        if slot.source == Source::Local && !slot.is_result() {
            self.local_notifications += times;
        }
    }

    /// `Slot.setByPlayer`: writes the stack and runs `onEquipItem` for armor and off-hand
    /// slots (the equip sound when a new equippable item for that slot arrives).
    pub fn put_by_player(&mut self, slot: &Slot, stack: ItemStack, out: &mut MenuOutput) {
        let previous = self.stack(slot).unwrap_or_default();
        if let Some(equipment) = slot.equipment_slot() {
            on_equip_item(equipment, &previous, &stack, out);
            out.record_equip(equipment, previous, stack.clone());
        }
        self.put(slot, stack);
    }

    /// `Slot.remove` (`Container.removeItem`) after the caller split the taken items off the
    /// slot's stack: `rest` stays in the slot, written without a `setItem` (the stack shrank
    /// in place), and an external storage counts the removal's own `setChanged` (block-entity
    /// containers one, hoppers none). A locked slot is never overwritten.
    pub fn remove(&mut self, slot: &Slot, rest: ItemStack) {
        if self.slot(slot).is_locked() {
            debug_assert!(false, "removal from a locked slot");
            return;
        }
        let value = ItemSlot::from_stack(rest);
        match slot.source {
            Source::Inventory => self.inventory.set(slot.index, value),
            Source::Local => {
                if let Some(target) = self.local.get_mut(slot.index) {
                    *target = value;
                    self.local_changed = true;
                    self.notify_local(slot, 1);
                }
            }
            Source::External => {
                if let Some(storage) = self.external.as_deref_mut() {
                    storage.remove_item(slot.index, value);
                }
            }
        }
    }

    /// A stack modified in place without `Slot.set` or `setChanged` (vanilla's
    /// `ItemStack.set` on the object a slot holds: the bundle's selected entry): the slot gets
    /// the new value, nothing is notified.
    pub fn put_silent(&mut self, slot: &Slot, stack: ItemStack) {
        let value = ItemSlot::from_stack(stack);
        match slot.source {
            Source::Inventory => self.inventory.set(slot.index, value),
            Source::Local => {
                if let Some(target) = self.local.get_mut(slot.index) {
                    *target = value;
                }
            }
            Source::External => {
                if let Some(storage) = self.external.as_deref_mut() {
                    // The write without the `setChanged` a `Slot.set` would count.
                    storage.set_in_place(slot.index, value);
                }
            }
        }
    }

    /// `Slot.setChanged` for a slot whose stack was modified in place.
    pub fn set_changed(&mut self, slot: &Slot) {
        if slot.source == Source::External
            && let Some(storage) = self.external.as_deref_mut()
        {
            storage.set_changed();
        }
        self.notify_local(slot, 1);
    }
}

/// `LivingEntity.onEquipItem`: an equip sound when the slot now holds a different item whose
/// `equippable` component targets that slot. (Spectators never get here: their clicks are
/// skipped.)
pub fn on_equip_item(
    slot: EquipmentSlot,
    previous: &ItemStack,
    new: &ItemStack,
    out: &mut MenuOutput,
) {
    if previous.is_same_item_same_components(new) {
        return;
    }
    if let Some(equippable) = equippable(new)
        && equippable.slot == slot
        && let Some(sound) = &equippable.equip_sound
    {
        out.sounds.push(MenuSound {
            sound: sound.clone(),
            pos: MenuSoundPos::Player,
            volume: 1.0,
            pitch: MenuPitch::Fixed(1.0),
            except_player: false,
            at: out.packets.len(),
        });
    }
}

/// A menu type's rules.
pub trait MenuLogic: Send + std::fmt::Debug {
    /// The `minecraft:menu` id (`None` for window 0).
    fn menu_type(&self) -> Option<i32>;

    /// `quickMoveStack`: moves (part of) slot `index` elsewhere and returns a copy of the
    /// stack before the move, or the empty stack when nothing (more) can move.
    fn quick_move_stack(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        index: usize,
        out: &mut MenuOutput,
    ) -> ItemStack;

    /// Before a click: the menu brings its slots' rules up to date (a merchant's result slot
    /// asks for its active offer and the payment at every pickup).
    fn before_click(&mut self, _core: &mut MenuCore, _access: &Access<'_>) {}

    /// `canTakeItemForPickAll`.
    fn can_take_item_for_pick_all(&self, _core: &MenuCore, _slot: usize) -> bool {
        true
    }

    /// `canDragTo`.
    fn can_drag_to(&self, _core: &MenuCore, _slot: usize) -> bool {
        true
    }

    /// `Slot.onTake` for slot `index` after `taken` left it (result slots craft here). The
    /// default is the plain slot's: one `Slot.setChanged` (a result slot's own `onTake`, and
    /// the crafter's display slot, have none).
    fn on_take(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        index: usize,
        _taken: &ItemStack,
        _out: &mut MenuOutput,
    ) {
        if let Some(slot) = core.slots.get(index)
            && !slot.is_result()
            && slot.kind != SlotKind::NonInteractive
        {
            access.set_changed(slot);
        }
    }

    /// `slotsChanged`: called after an operation that wrote one of the menu's local slots
    /// (crafting grids recompute their result and send it).
    fn slots_changed(
        &mut self,
        _core: &mut MenuCore,
        _access: &mut Access<'_>,
        _out: &mut MenuOutput,
    ) {
    }

    /// `slotsChanged` after an operation wrote a local slot; `times` is how often vanilla
    /// notifies the menu for it (once per container write, possibly none for the result slot).
    /// Only menus whose reaction is visible each time (a full send) honour the count; the rest
    /// react once.
    fn slots_changed_times(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        out: &mut MenuOutput,
        _times: u32,
    ) {
        self.slots_changed(core, access, out);
    }

    /// `slotChangedCraftingGrid` once for the grid as it is now (a grid cell set outside a
    /// click, `InventoryMenu.slotsChanged` after `/clear`): crafting grids recompute their
    /// result and send it.
    fn grid_changed(
        &mut self,
        _core: &mut MenuCore,
        _access: &mut Access<'_>,
        _out: &mut MenuOutput,
    ) {
    }

    /// Menu-specific cleanup when the menu closes, after the carried stack was handled
    /// (`removed`: crafting grids give their items back).
    fn removed(
        &mut self,
        _core: &mut MenuCore,
        _access: &mut Access<'_>,
        _player: &PlayerState,
        _out: &mut MenuOutput,
    ) {
    }

    /// Whether this is a crafting menu (window 0 or a crafting table): Paper resends the result
    /// slot after a `PICKUP` on a slot whose limit is not 99.
    fn is_crafting(&self) -> bool {
        false
    }

    /// Paper's full send after a click on the result slot of a crafting or smithing menu with
    /// a matching recipe (`CraftItemEvent`, `SmithItemEvent`).
    fn full_send_after_click(&self, _access: &Access<'_>, _slot: i32) -> bool {
        false
    }

    /// The current data slot values (`container_set_data`; furnaces and other workstations).
    fn data_slots(&self) -> Vec<i32> {
        Vec::new()
    }

    /// The menu's own slot listener (`ContainerListener.slotChanged`, which `broadcastChanges`
    /// and `broadcastFullState` trigger before the slots reach the client): a slot derived
    /// from the others (the crafter's result preview) catches up with them.
    fn update_derived_slots(&mut self, _access: &mut Access<'_>) {}

    /// `rename_item`: the client renamed the item (the anvil). Returns whether the menu
    /// recomputed its result.
    fn rename_item(
        &mut self,
        _core: &mut MenuCore,
        _access: &mut Access<'_>,
        _name: &str,
        _out: &mut MenuOutput,
    ) -> bool {
        false
    }

    /// `clickMenuButton` (`container_button_click` of the enchanting table, stonecutter and
    /// loom): returns whether the click was accepted (the menu then broadcasts its changes).
    fn click_button(
        &mut self,
        _core: &mut MenuCore,
        _access: &mut Access<'_>,
        _player: &PlayerState,
        _button: i32,
        _out: &mut MenuOutput,
    ) -> bool {
        false
    }

    /// `BeaconMenu.updateEffects` (`set_beacon`): `Some(accepted)` for a beacon menu, `None`
    /// for any other menu.
    fn set_beacon_effects(
        &mut self,
        _access: &mut Access<'_>,
        _primary: Option<i32>,
        _secondary: Option<i32>,
    ) -> Option<bool> {
        None
    }

    /// The merchant menu behind this logic (M11e ME), for the application's trade session.
    fn as_merchant(&mut self) -> Option<&mut merchant::MerchantMenu> {
        None
    }
}

/// The synchronisation state of a menu (vanilla `AbstractContainerMenu` minus the type's
/// rules).
#[derive(Debug)]
pub struct MenuCore {
    /// The window id.
    pub container_id: i32,
    /// The slots, in menu order.
    pub slots: Vec<Slot>,
    remote_slots: Vec<RemoteSlot>,
    remote_carried: RemoteSlot,
    remote_data: Vec<i32>,
    /// The stack on the cursor.
    pub carried: ItemStack,
    /// [`Access::equipment_sets`] of the clicks since the owner of the mount cleared it.
    pub equipment_sets: u32,
    state_id: i32,
    pub(crate) quickcraft_status: i32,
    pub(crate) quickcraft_type: i32,
    pub(crate) quickcraft_slots: Vec<usize>,
    suppress_remote_updates: bool,
}

impl MenuCore {
    /// A menu with `slots`, never synchronised.
    pub fn new(container_id: i32, slots: Vec<Slot>) -> Self {
        let n = slots.len();
        Self {
            container_id,
            slots,
            remote_slots: vec![RemoteSlot::default(); n],
            remote_carried: RemoteSlot::default(),
            remote_data: Vec::new(),
            carried: ItemStack::EMPTY,
            equipment_sets: 0,
            state_id: 0,
            quickcraft_status: 0,
            quickcraft_type: 0,
            quickcraft_slots: Vec::new(),
            suppress_remote_updates: false,
        }
    }

    /// The current state id.
    pub const fn state_id(&self) -> i32 {
        self.state_id
    }

    /// `incrementStateId`.
    pub fn increment_state_id(&mut self) -> i32 {
        self.state_id = (self.state_id + 1) & STATE_ID_MASK;
        self.state_id
    }

    /// `isValidSlotIndex`: −1, −999 or any index below the slot count (other negative
    /// values pass too; Paper ignores them later).
    pub fn is_valid_slot_index(&self, index: i32) -> bool {
        index == -1 || index == click::SLOT_CLICKED_OUTSIDE || index < self.slot_count()
    }

    fn slot_count(&self) -> i32 {
        i32::try_from(self.slots.len()).unwrap_or(i32::MAX)
    }

    /// The remote state of slot `index` (tests and diagnostics).
    pub fn remote_slot(&self, index: usize) -> Option<&RemoteSlot> {
        self.remote_slots.get(index)
    }

    /// `setRemoteSlot`: the client already holds `stack` in slot `index`.
    pub fn set_remote_slot(&mut self, index: usize, stack: &ItemStack) {
        if let Some(remote) = self.remote_slots.get_mut(index) {
            remote.force(stack);
        }
    }

    /// `setRemoteSlotUnsafe`: the client reported `hashed` for slot `index` (out-of-range
    /// indices are ignored).
    pub fn set_remote_slot_unsafe(&mut self, index: i32, hashed: HashedStackRef<'static>) {
        if let Some(remote) = usize::try_from(index)
            .ok()
            .and_then(|i| self.remote_slots.get_mut(i))
        {
            remote.receive(hashed);
        }
    }

    /// `setRemoteCarried`.
    pub fn set_remote_carried(&mut self, hashed: HashedStackRef<'static>) {
        self.remote_carried.receive(hashed);
    }

    /// `suppressRemoteUpdates`.
    pub fn suppress_remote_updates(&mut self) {
        self.suppress_remote_updates = true;
    }

    /// `resumeRemoteUpdates`.
    pub fn resume_remote_updates(&mut self) {
        self.suppress_remote_updates = false;
    }

    /// What the client is shown for slot `index`.
    pub fn view(&self, access: &Access<'_>, index: usize) -> ItemStack {
        self.slots
            .get(index)
            .map_or(ItemStack::EMPTY, |slot| access.slot(slot).client_view())
    }

    /// `synchronizeSlotToRemote` for one slot.
    fn synchronize_slot(
        &mut self,
        index: usize,
        access: &Access<'_>,
        cache: &mut HashCache,
        out: &mut MenuOutput,
    ) {
        if self.suppress_remote_updates {
            return;
        }
        let current = self.view(access, index);
        let remote = &mut self.remote_slots[index];
        if !remote.matches(&current, cache) {
            remote.force(&current);
            let state_id = self.increment_state_id();
            out.packets.push(MenuPacket::SetSlot {
                container_id: self.container_id,
                state_id,
                slot: i16::try_from(index).unwrap_or(i16::MAX),
                stack: current,
            });
        }
    }

    /// `broadcastChanges`: every slot whose remote differs, then the carried stack, then the
    /// data slots. Nothing while remote updates are suppressed.
    pub fn broadcast_changes(
        &mut self,
        logic: &dyn MenuLogic,
        access: &Access<'_>,
        cache: &mut HashCache,
        out: &mut MenuOutput,
    ) {
        for index in 0..self.slots.len() {
            self.synchronize_slot(index, access, cache, out);
        }
        if !self.suppress_remote_updates && !self.remote_carried.matches(&self.carried, cache) {
            self.remote_carried.force(&self.carried);
            out.packets
                .push(MenuPacket::SetCursor(self.carried.clone()));
        }
        let data = logic.data_slots();
        self.remote_data.resize(data.len(), 0);
        if !self.suppress_remote_updates {
            for (id, value) in data.into_iter().enumerate() {
                if self.remote_data[id] != value {
                    self.remote_data[id] = value;
                    out.packets.push(self.data_packet(id, value));
                }
            }
        }
    }

    /// Paper's `broadcastNonContainerSlotChanges` for a set of slots (MC-297508).
    pub fn broadcast_slots(
        &mut self,
        indices: impl IntoIterator<Item = usize>,
        access: &Access<'_>,
        cache: &mut HashCache,
        out: &mut MenuOutput,
    ) {
        for index in indices {
            if index < self.slots.len() {
                self.synchronize_slot(index, access, cache, out);
            }
        }
    }

    /// `sendAllDataToRemote` without Paper's off-hand resend (see
    /// [`PlayerMenus::send_all_data`]): every remote forced, then `container_set_content` and
    /// one `container_set_data` per data slot.
    pub fn send_all_data(
        &mut self,
        logic: &dyn MenuLogic,
        access: &Access<'_>,
        out: &mut MenuOutput,
    ) {
        let items: Vec<ItemStack> = (0..self.slots.len())
            .map(|i| self.view(access, i))
            .collect();
        for (remote, item) in self.remote_slots.iter_mut().zip(&items) {
            remote.force(item);
        }
        self.remote_carried.force(&self.carried);
        let data = logic.data_slots();
        self.remote_data.clone_from(&data);
        let state_id = self.increment_state_id();
        out.packets.push(MenuPacket::SetContent {
            container_id: self.container_id,
            state_id,
            items,
            carried: self.carried.clone(),
        });
        for (id, value) in data.into_iter().enumerate() {
            out.packets.push(self.data_packet(id, value));
        }
    }

    fn data_packet(&self, id: usize, value: i32) -> MenuPacket {
        // Data slots are shorts on the wire; vanilla truncates.
        #[allow(clippy::cast_possible_truncation)]
        MenuPacket::SetData {
            container_id: self.container_id,
            id: i16::try_from(id).unwrap_or(i16::MAX),
            value: value as i16,
        }
    }

    /// `transferState(other)`: slots of this menu bound to the same storage slot as a slot of
    /// `other` take over that slot's remote state (only the player's inventory is shared
    /// between menus).
    pub fn transfer_state(&mut self, other: &Self) {
        for (index, slot) in self.slots.iter().enumerate() {
            if slot.source != Source::Inventory {
                continue;
            }
            if let Some(position) = other
                .slots
                .iter()
                .position(|o| o.source == Source::Inventory && o.index == slot.index)
            {
                self.remote_slots[index] = other.remote_slots[position].clone();
            }
        }
    }

    /// `resetQuickCraft`.
    pub(crate) fn reset_quick_craft(&mut self) {
        self.quickcraft_status = 0;
        self.quickcraft_slots.clear();
    }
}

/// A menu: synchronisation state, the menu's own slots and the type's rules.
#[derive(Debug)]
pub struct Menu {
    /// Slots and synchronisation state.
    pub core: MenuCore,
    /// Slots the menu owns ([`Source::Local`]).
    pub local: Vec<ItemSlot>,
    /// The type's rules.
    pub logic: Box<dyn MenuLogic>,
}

impl Menu {
    /// A menu.
    pub fn new(core: MenuCore, local: Vec<ItemSlot>, logic: Box<dyn MenuLogic>) -> Self {
        Self { core, local, logic }
    }

    /// The window id.
    pub const fn container_id(&self) -> i32 {
        self.core.container_id
    }
}

/// A player's menus: window 0 and the open container menu (vanilla `inventoryMenu` and
/// `containerMenu`), the window counter and the component hash cache.
#[derive(Debug)]
pub struct PlayerMenus {
    /// Window 0.
    pub inventory: Menu,
    open: Option<Menu>,
    counter: i32,
    cache: HashCache,
}

impl Default for PlayerMenus {
    fn default() -> Self {
        Self::new()
    }
}

/// Shortens the trait object lifetime of a lent storage (coercions do not apply inside
/// `Option`).
pub(crate) fn shorten<'a>(
    external: Option<&'a mut (dyn Storage + '_)>,
) -> Option<&'a mut dyn Storage> {
    match external {
        Some(storage) => Some(storage),
        None => None,
    }
}

/// Splits a menu into its core, logic and an [`Access`] over its storages.
macro_rules! split {
    ($menu:expr, $inventory:expr, $external:expr) => {{ $crate::menu::split!($menu, $inventory, $external, None) }};
    ($menu:expr, $inventory:expr, $external:expr, $random:expr) => {{
        let $crate::menu::Menu { core, local, logic } = $menu;
        (
            core,
            logic,
            $crate::menu::Access {
                inventory: &mut *$inventory,
                local,
                external: $crate::menu::shorten($external),
                local_changed: false,
                local_notifications: 0,
                equipment_sets: 0,
                take_craft: $crate::menu::TakeCraft::Removed,
                random: $random,
            },
        )
    }};
}
pub(crate) use split;

impl PlayerMenus {
    /// Window 0 only.
    pub fn new() -> Self {
        Self {
            inventory: inventory_menu::new_menu(),
            open: None,
            counter: 0,
            cache: HashCache::new(),
        }
    }

    /// The open container menu, if any (`containerMenu != inventoryMenu`).
    pub fn open_menu(&self) -> Option<&Menu> {
        self.open.as_ref()
    }

    /// The open container menu, mutably.
    pub fn open_menu_mut(&mut self) -> Option<&mut Menu> {
        self.open.as_mut()
    }

    /// `containerMenu`: the open menu, else window 0.
    pub fn container_menu(&self) -> &Menu {
        self.open.as_ref().unwrap_or(&self.inventory)
    }

    /// `containerMenu`, mutably: the open menu, else window 0.
    pub fn container_menu_mut(&mut self) -> &mut Menu {
        match &mut self.open {
            Some(menu) => menu,
            None => &mut self.inventory,
        }
    }

    /// `nextContainerCounter`: 1..=100, cycling.
    pub fn next_container_id(&mut self) -> i32 {
        self.counter = self.counter % 100 + 1;
        self.counter
    }

    /// The component hash cache (shared by every menu of the player).
    pub fn cache_mut(&mut self) -> &mut HashCache {
        &mut self.cache
    }

    /// Paper's `sendOffHandSlotChange`: window 0's off-hand slot with the next window-0 state
    /// id (the remote slot is not forced).
    pub fn send_off_hand(&mut self, inventory: &PlayerInventory, out: &mut MenuOutput) {
        let state_id = self.inventory.core.increment_state_id();
        out.packets.push(MenuPacket::SetSlot {
            container_id: INVENTORY_CONTAINER_ID,
            state_id,
            slot: i16::try_from(SHIELD_SLOT).unwrap_or(i16::MAX),
            stack: inventory.client_view(SLOT_OFFHAND),
        });
    }

    /// Replaces each [`MenuPacket::OffHand`] marker pushed since `from` with window 0's
    /// off-hand slot ([`PlayerMenus::send_off_hand`]).
    pub fn resolve_off_hand(
        &mut self,
        inventory: &PlayerInventory,
        out: &mut MenuOutput,
        from: usize,
    ) {
        for index in from..out.packets.len() {
            if matches!(out.packets[index], MenuPacket::OffHand) {
                let state_id = self.inventory.core.increment_state_id();
                out.packets[index] = MenuPacket::SetSlot {
                    container_id: INVENTORY_CONTAINER_ID,
                    state_id,
                    slot: i16::try_from(SHIELD_SLOT).unwrap_or(i16::MAX),
                    stack: inventory.client_view(SLOT_OFFHAND),
                };
            }
        }
    }

    /// `containerMenu.sendAllDataToRemote()` with Paper's off-hand resend after it.
    pub fn send_all_data(
        &mut self,
        inventory: &mut PlayerInventory,
        external: Option<&mut dyn Storage>,
        out: &mut MenuOutput,
    ) {
        self.send_all(inventory, external, false, out);
    }

    /// [`PlayerMenus::send_all_data`], first running the menu's slot listener when
    /// `listeners` ([`MenuLogic::update_derived_slots`]).
    fn send_all(
        &mut self,
        inventory: &mut PlayerInventory,
        external: Option<&mut dyn Storage>,
        listeners: bool,
        out: &mut MenuOutput,
    ) {
        if let Some(menu) = self.open.as_mut() {
            let (core, logic, mut access) = split!(menu, inventory, external);
            if listeners {
                logic.update_derived_slots(&mut access);
            }
            core.send_all_data(logic.as_ref(), &access, out);
        } else {
            let (core, logic, mut access) = split!(&mut self.inventory, inventory, None);
            if listeners {
                logic.update_derived_slots(&mut access);
            }
            core.send_all_data(logic.as_ref(), &access, out);
        }
        self.send_off_hand(inventory, out);
    }

    /// Paper's `containerMenu.forceHeldSlot(hand)` (its "fix inventory desync" after a
    /// refused interaction): with window 0 open, the slot of the selected hotbar stack (or
    /// the off hand) is forced and sent with the next state id; another open menu sends
    /// everything ([`PlayerMenus::send_all_data`]).
    pub fn force_held_slot(
        &mut self,
        inventory: &mut PlayerInventory,
        external: Option<&mut dyn Storage>,
        off_hand: bool,
        out: &mut MenuOutput,
    ) {
        if self.open.is_some() {
            self.send_all_data(inventory, external, out);
            return;
        }
        let index = if off_hand {
            SLOT_OFFHAND
        } else {
            usize::from(inventory.selected())
        };
        let Some(slot) = inventory_menu::menu_slot_of(index) else {
            return;
        };
        let (core, _, access) = split!(&mut self.inventory, inventory, None);
        let current = core.view(&access, slot);
        core.remote_slots[slot].force(&current);
        let state_id = core.increment_state_id();
        out.packets.push(MenuPacket::SetSlot {
            container_id: core.container_id,
            state_id,
            slot: i16::try_from(slot).unwrap_or(i16::MAX),
            stack: current,
        });
    }

    /// `broadcastFullState` of the container menu: the menu's slot listener
    /// ([`MenuLogic::update_derived_slots`]), then a full send.
    pub fn broadcast_full_state(
        &mut self,
        inventory: &mut PlayerInventory,
        external: Option<&mut dyn Storage>,
        out: &mut MenuOutput,
    ) {
        self.send_all(inventory, external, true, out);
    }

    /// `containerMenu.broadcastChanges()`, after the menu's slot listener
    /// ([`MenuLogic::update_derived_slots`]).
    pub fn broadcast_changes(
        &mut self,
        inventory: &mut PlayerInventory,
        external: Option<&mut dyn Storage>,
        out: &mut MenuOutput,
    ) {
        let cache = &mut self.cache;
        let menu = self.open.as_mut().unwrap_or(&mut self.inventory);
        let (core, logic, mut access) = split!(menu, inventory, external);
        logic.update_derived_slots(&mut access);
        core.broadcast_changes(logic.as_ref(), &access, cache, out);
    }

    /// `rename_item` for the open menu (the anvil): whether the menu changed its result. The
    /// caller broadcasts.
    pub fn rename_item(
        &mut self,
        inventory: &mut PlayerInventory,
        name: &str,
        out: &mut MenuOutput,
    ) -> bool {
        let Some(menu) = self.open.as_mut() else {
            return false;
        };
        let (core, logic, mut access) = split!(menu, inventory, None);
        let from = out.packets.len();
        let changed = logic.rename_item(core, &mut access, name, out);
        self.resolve_off_hand(inventory, out, from);
        changed
    }

    /// `clickMenuButton` for the open menu: whether the click was accepted (the caller
    /// broadcasts).
    pub fn click_menu_button(
        &mut self,
        inventory: &mut PlayerInventory,
        player: &PlayerState,
        button: i32,
        out: &mut MenuOutput,
    ) -> bool {
        let Some(menu) = self.open.as_mut() else {
            return false;
        };
        let (core, logic, mut access) = split!(menu, inventory, None);
        let from = out.packets.len();
        let accepted = logic.click_button(core, &mut access, player, button, out);
        self.resolve_off_hand(inventory, out, from);
        accepted
    }

    /// `BeaconMenu.updateEffects` for the open menu: `None` when it is not a beacon menu.
    pub fn set_beacon_effects(
        &mut self,
        inventory: &mut PlayerInventory,
        primary: Option<i32>,
        secondary: Option<i32>,
    ) -> Option<bool> {
        let menu = self.open.as_mut()?;
        let (_, logic, mut access) = split!(menu, inventory, None);
        logic.set_beacon_effects(&mut access, primary, secondary)
    }

    /// `inventoryMenu.broadcastChanges()` (after creative slot changes and pick block).
    pub fn broadcast_inventory_changes(
        &mut self,
        inventory: &mut PlayerInventory,
        out: &mut MenuOutput,
    ) {
        let (core, logic, access) = split!(&mut self.inventory, inventory, None);
        core.broadcast_changes(logic.as_ref(), &access, &mut self.cache, out);
    }

    /// The per-tick part of `ServerPlayer.tick` (Paper): the container menu's
    /// `broadcastChanges`, then, while another menu is open, window 0's slots 0–8 and 45
    /// (MC-297508).
    pub fn tick(
        &mut self,
        inventory: &mut PlayerInventory,
        external: Option<&mut dyn Storage>,
        out: &mut MenuOutput,
    ) {
        self.broadcast_changes(inventory, external, out);
        if self.open.is_some() {
            let (core, _, access) = split!(&mut self.inventory, inventory, None);
            core.broadcast_slots((0..9).chain([SHIELD_SLOT]), &access, &mut self.cache, out);
        }
    }

    /// Opens a container menu (`openMenu` after the menu was created): the previous container
    /// menu is closed without a `container_close` (Paper, spike S4), then the caller sends
    /// `open_screen` and calls [`PlayerMenus::send_all_data`] (`initMenu`).
    pub fn set_open(
        &mut self,
        menu: Menu,
        inventory: &mut PlayerInventory,
        previous_external: Option<&mut dyn Storage>,
        player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        if self.open.is_some() {
            self.close(inventory, previous_external, player, out);
        }
        self.open = Some(menu);
    }

    /// `doCloseContainer`: the container menu's `removed` (the carried stack goes back into
    /// the inventory with `set_player_inventory` packets, or is dropped when the player is
    /// gone; then the type's cleanup), then window 0 takes over the remote state of the shared
    /// slots and becomes the container menu again. Closing window 0 itself runs its `removed`
    /// (the 2x2 grid is emptied into the inventory).
    pub fn close(
        &mut self,
        inventory: &mut PlayerInventory,
        external: Option<&mut dyn Storage>,
        player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        if let Some(mut menu) = self.open.take() {
            {
                let (core, logic, mut access) = split!(&mut menu, inventory, external);
                removed(core, logic.as_mut(), &mut access, player, out);
            }
            self.inventory.core.transfer_state(&menu.core);
        } else {
            let (core, logic, mut access) = split!(&mut self.inventory, inventory, None);
            removed(core, logic.as_mut(), &mut access, player, out);
        }
    }

    /// `inventoryMenu.sendAllDataToRemote()` with Paper's off-hand slot after it: window 0,
    /// also while another menu is open.
    pub fn send_inventory_data(&mut self, inventory: &mut PlayerInventory, out: &mut MenuOutput) {
        let (core, logic, access) = split!(&mut self.inventory, inventory, None);
        core.send_all_data(logic.as_ref(), &access, out);
        self.send_off_hand(inventory, out);
    }

    /// Server-side close (`closeContainer`): `container_close` for the open menu, then
    /// [`PlayerMenus::close`]. Nothing happens while only window 0 is open.
    pub fn close_open(
        &mut self,
        inventory: &mut PlayerInventory,
        external: Option<&mut dyn Storage>,
        player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        if let Some(menu) = &self.open {
            out.packets.push(MenuPacket::Close {
                container_id: menu.container_id(),
            });
            self.close(inventory, external, player, out);
        }
    }

    /// Takes the carried stack of the container menu (Paper's quit path drops it before the
    /// save).
    pub fn take_carried(&mut self) -> ItemStack {
        let menu = self.open.as_mut().unwrap_or(&mut self.inventory);
        std::mem::take(&mut menu.core.carried)
    }

    /// Takes the items of window 0's crafting grid (vanilla drops them after the quit save).
    pub fn take_grid(&mut self) -> Vec<ItemStack> {
        inventory_menu::take_grid(&mut self.inventory)
    }

    /// `Inventory.clearOrCountMatchingItems(predicate, maxCount, craftSlots)` (`/clear`):
    /// the 43 inventory slots, then window 0's 2x2 grid, then the container menu's carried
    /// stack; each matching stack loses up to what is left of `max_count` (no limit when
    /// negative), or is only counted with `count_only`. Locked stacks (D19) are neither
    /// counted nor touched. A grid cell emptied this way is set, so window 0 sends its result
    /// at once (to `out`). Returns how many items matched. The caller broadcasts the changes,
    /// then calls [`PlayerMenus::inventory_grid_changed`].
    pub fn clear_or_count(
        &mut self,
        inventory: &mut PlayerInventory,
        predicate: &dyn Fn(&ItemStack) -> bool,
        count_only: bool,
        max_count: i32,
        out: &mut MenuOutput,
    ) -> i32 {
        let mut count = 0;
        for index in 0..crate::inventory::player::CONTAINER_SIZE {
            let ItemSlot::Stack(stack) = inventory.get(index) else {
                continue;
            };
            let mut stack = stack.clone();
            let removed =
                clear_or_count_stack(&mut stack, predicate, max_count - count, count_only);
            if removed > 0 && !count_only {
                inventory.set_stack(index, stack);
            }
            count += removed;
        }
        for cell in 0..inventory_menu::LOCAL_RESULT {
            let ItemSlot::Stack(stack) = &self.inventory.local[cell] else {
                continue;
            };
            let mut stack = stack.clone();
            let removed =
                clear_or_count_stack(&mut stack, predicate, max_count - count, count_only);
            if removed > 0 && !count_only {
                let emptied = stack.is_empty();
                self.inventory.local[cell] = ItemSlot::from_stack(stack);
                if emptied {
                    // `setItem` on the crafting container: `slotsChanged`.
                    self.inventory_grid_changed(inventory, out);
                }
            }
            count += removed;
        }
        let menu = self.open.as_mut().unwrap_or(&mut self.inventory);
        count += clear_or_count_stack(
            &mut menu.core.carried,
            predicate,
            max_count - count,
            count_only,
        );
        count
    }

    /// `inventoryMenu.slotsChanged(...)`: window 0's grid recomputes its result and sends it
    /// (one `container_set_slot` for slot 0, whether or not it changed).
    pub fn inventory_grid_changed(
        &mut self,
        inventory: &mut PlayerInventory,
        out: &mut MenuOutput,
    ) {
        let (core, logic, mut access) = split!(&mut self.inventory, inventory, None);
        logic.grid_changed(core, &mut access, out);
    }

    /// `setRemoteSlot` on window 0 (creative slot changes the client already applied).
    pub fn set_inventory_remote_slot(&mut self, index: usize, stack: &ItemStack) {
        self.inventory.core.set_remote_slot(index, stack);
    }

    /// `setRemoteSlot` on the container menu for an inventory index (the drop key: the client
    /// already removed the item).
    pub fn set_container_remote_inventory_slot(
        &mut self,
        inventory_index: usize,
        stack: &ItemStack,
    ) {
        let menu = self.open.as_mut().unwrap_or(&mut self.inventory);
        if let Some(position) = menu
            .core
            .slots
            .iter()
            .position(|s| s.source == Source::Inventory && s.index == inventory_index)
        {
            menu.core.set_remote_slot(position, stack);
        }
    }
}

/// `ContainerHelper.clearOrCountMatchingItems(stack, ...)`: the stack's count when only
/// counting, else up to `amount` items (all when negative) removed from it.
fn clear_or_count_stack(
    stack: &mut ItemStack,
    predicate: &dyn Fn(&ItemStack) -> bool,
    amount: i32,
    count_only: bool,
) -> i32 {
    let present = stack.count();
    if stack.is_empty() || !predicate(stack) {
        0
    } else if count_only {
        present
    } else {
        // A negative amount sets no limit.
        let limit = if amount < 0 { i32::MAX } else { amount };
        let taken = present.min(limit);
        stack.shrink(taken);
        taken
    }
}

/// `AbstractContainerMenu.removed` with Paper's order (the carried stack is cleared before it
/// is returned), then the type's cleanup.
fn removed(
    core: &mut MenuCore,
    logic: &mut dyn MenuLogic,
    access: &mut Access<'_>,
    player: &PlayerState,
    out: &mut MenuOutput,
) {
    let carried = std::mem::take(&mut core.carried);
    drop_or_place_in_inventory(access.inventory, carried, player, out);
    logic.removed(core, access, player, out);
}

/// `dropOrPlaceInInventory`: back into the inventory (`set_player_inventory` per filled slot,
/// the rest dropped) while the player is present, else dropped.
pub fn drop_or_place_in_inventory(
    inventory: &mut PlayerInventory,
    stack: ItemStack,
    player: &PlayerState,
    out: &mut MenuOutput,
) {
    if stack.is_empty() {
        return;
    }
    let rest = if player.present {
        let mut filled = Vec::new();
        let rest = inventory.place_back(stack, player.creative, &mut filled);
        for index in filled {
            out.packets.push(MenuPacket::SetPlayerInventory {
                slot: i32::try_from(index).unwrap_or(i32::MAX),
                stack: inventory.client_view(index),
            });
        }
        rest
    } else {
        stack
    };
    if !rest.is_empty() {
        out.push_drop(ItemDrop {
            stack: rest,
            thrown_from_hand: false,
            predicted: false,
        });
    }
}

/// Whether two stacks are equal for synchronisation purposes (re-exported for the app).
pub fn same_stack(a: &ItemStack, b: &ItemStack) -> bool {
    stacks_match(a, b)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use plank_items::components::equippable::{EquipmentSlot as Slot, Equippable};
    use plank_items::components::{ComponentType, ComponentValue};
    use plank_items::{ItemId, ItemStack};

    use super::*;

    /// A slot is recorded only when its item or components change.
    #[test]
    fn only_a_changed_equipment_slot_is_recorded() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let item = plank_items::ItemId::from_name("minecraft:iron_helmet").expect("item");
        let helmet = ItemStack::of(item, 1);
        let mut out = MenuOutput::default();
        out.record_equip(Slot::Head, helmet.clone(), helmet.clone());
        out.record_equip(Slot::Head, ItemStack::EMPTY, helmet.clone());
        assert_eq!(
            out.equips,
            [MenuEquip {
                slot: Slot::Head,
                previous: ItemStack::EMPTY,
                new: helmet,
            }]
        );
    }

    /// An equippable without a sound plays nothing (26.4 leaves the field empty).
    #[test]
    fn an_equippable_without_a_sound_is_silent() {
        plank_mojang::testing::install_registries().expect("official server jar");
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let mut stack = ItemStack::of(ItemId::from_name("minecraft:diamond_boots").unwrap(), 1);
            stack.set(
                ComponentType::EQUIPPABLE,
                ComponentValue::Equippable(Arc::new(Equippable {
                    slot: Slot::Feet,
                    equip_sound: None,
                    asset_id: None,
                    camera_overlay: None,
                    allowed_entities: None,
                    dispensable: true,
                    swappable: true,
                    damage_on_hurt: true,
                    equip_on_interact: false,
                    can_be_sheared: false,
                    shearing_sound: None,
                })),
            );
            let mut out = MenuOutput::default();
            on_equip_item(Slot::Feet, &ItemStack::EMPTY, &stack, &mut out);
            assert!(out.sounds.is_empty(), "no sound, nothing played");
        });
    }

    #[test]
    fn matching_items_are_counted_or_removed() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let item = ItemId::from_name("minecraft:stone").unwrap();
        let run = |amount: i32, count_only: bool, matches: bool| {
            let mut stack = ItemStack::of(item, 10);
            let found = clear_or_count_stack(&mut stack, &|_| matches, amount, count_only);
            (found, stack.count())
        };
        assert_eq!(run(3, false, false), (0, 10));
        assert_eq!(run(3, true, true), (10, 10));
        assert_eq!(run(-1, false, true), (10, 0));
        assert_eq!(run(3, false, true), (3, 7));
        assert_eq!(run(30, false, true), (10, 0));
        assert_eq!(run(0, false, true), (0, 10));
        let mut empty = ItemStack::EMPTY;
        let asked = |_: &ItemStack| -> bool { panic!("an empty stack is not tested") };
        assert_eq!(clear_or_count_stack(&mut empty, &asked, -1, true), 0);
    }
}
