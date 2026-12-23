//! Container blocks in the game loop (M7 D22, D23; M9 D15–D17): opening a container's menu
//! when its block is used, lending the container's items to the menu engine, `stillValid`, and
//! the viewers the opener rechecks count.
//!
//! * Using a block is decided and then performed. The use dispatch (`use_item_on`, M7 W4-L)
//!   asks [`Containers::decide`] (`plank_game::container::use_block`) from inside the block
//!   rules, which hold the world; `UseBlock::Pass` means the block is not an M7 container
//!   (D22) and the dispatch goes on, any other answer consumes the click. Once the rules have
//!   returned, [`apply_use`] performs the answer: the locked or spectator message, or the
//!   opening.
//! * [`with_menus`] lends a player's menus, inventory and the open container's storage (the
//!   live block entities' items from the level's block-entity store, both halves of a double
//!   chest, or the player's ender chest) with the menu's `stillValid` (a container's, or a
//!   crafting table's from [`super::recipes`]), then commits the block entities. Every menu
//!   operation that can touch the container's slots goes through it (clicks, closes,
//!   broadcasts).
//! * [`close_previous_menu`] is the first half of opening any menu while another is open: the
//!   previous menu's `removed` with its container's storage lent, then its `stopOpen`.
//! * [`menu_closed`] runs after the client closed its menu: the container's `stopOpen`.
//! * [`tick`] (D7 step 6b, after the menu broadcasts): forgets viewers whose menu was replaced
//!   and closes menus that are no longer valid (`container_close`, then `stopOpen`).
//! * [`player_left`] closes a leaving player's container before the quit save.
//! * [`viewer_snapshot`] lists the players with a container menu open for the opener rechecks
//!   of the block world (D17).
//! * [`slot_state_changed`] toggles a crafter's grid slot (`container_slot_state_changed`).
//!
//! # Crafters (M9 D29)
//!
//! A crafter opens like a dispenser (its lock, its pending loot table, `container.crafter`),
//! with the domain's crafter menu (`plank_game::menu::crafter`) over its nine slots. The menu's
//! data slots show the crafter's disabled slots and trigger ([`CrafterView`]), refreshed from
//! the live block entity before every menu operation, together with the rules of the disabled
//! slots. The result preview (slot 45) is the menu's own slot: the menu computes it from the
//! grid it is lent, and it reaches the client with the menu's content and broadcasts.
//!
//! # Furnaces and brewing stands (M9b D30)
//!
//! Furnaces, smokers, blast furnaces and brewing stands open like the other containers (their
//! lock; no loot table), with the domain's menus over their slots: a furnace's slots are lent
//! kind-aware (`plank_game::block_entity::furnace::FurnaceSlots`), so a click that writes its
//! input applies the slot-0 rule. Their data slots show the block entity's live keys through a
//! shared cell ([`DataView`]) refreshed from the store before every menu operation, so a change
//! a ticker made in tick N reaches the viewer with tick N + 1's menu broadcast, after the
//! menu's slot updates and after the tick's block changes (spikes S2, S4); only changed slots
//! go out after the opening. A furnace menu's result slot awards the furnace's used recipes to
//! the player's recipe book (D26): the view keeps the menu's awards and refreshes their
//! `RecipesUsed` ids with the data slots; the click handler sends the new recipes'
//! `recipe_book_add` right after the click (`recipes::flush_crafted`).
//!
//! # Lecterns (M9b D35)
//!
//! A lectern with a book opens the domain's lectern menu ([`open_lectern`]; the use dispatch
//! records it as its own block menu): no opener count, `container.lectern`, the book as the
//! menu's one display slot and the page as its data slot, refreshed from the live lectern like
//! a furnace's. [`button_click`] runs the menu's buttons (`container_button_click`): a page
//! change or the book taken goes to the lectern (its pulse, comparators and level event go out
//! at once), then the menu broadcasts. The menu stays valid while the lectern holds a book.
//!
//! # Contents live in the domain (D15, D16)
//!
//! A container's items, opener counter and shulker lid live in
//! `plank_game::block_entity::BlockEntityStore` (the rules' `WorldContext`); this module keeps
//! only its viewers ([`Viewing`]: the menu's target and the generations of the live entries it
//! opened). After each menu operation the lent entries are committed, the first half of a
//! double chest first (vanilla's `CompoundContainer` order): a change is written through to
//! the block entity's NBT at once (the chunk becomes unsaved; containers have no update packet)
//! and comparators hear it inside the handler (spike S9). A block entity that was replaced,
//! written raw or unloaded is decoded again with a new generation: the menu stops being valid
//! and is closed at the next tick; until then it keeps showing the detached entry, as vanilla's
//! menu keeps showing the removed block entity (no slot update before the close).
//!
//! # Openers (D17, spikes S9 and S10)
//!
//! Opening counts the player at once (`plank_game::container::openers::start_open`): the open
//! sound goes to every player in range, the opener included, before `open_screen`; the lid
//! `block_event` waits for the block-event phase; the recheck is a scheduled block tick, so it
//! stops with `/tick freeze`. Closing is Paper's delayed close: nothing in the handler, the
//! pending recheck notices it (close sound, `1 0`). Shulker boxes count at once on both sides
//! and play their close sound in the handler. Paper's order (M7 spike S4): `startOpen` of the
//! new container, then the previous menu's `removed` and `stopOpen` (no `container_close`),
//! then `open_screen`, `container_set_content` (state id 1) and the off-hand
//! `container_set_slot` of window 0.

use std::sync::Arc;

use plank_game::block_entity::furnace::{self as furnace_entity, FurnaceSlots};
use plank_game::block_entity::{self, Live, LiveState, StoreWarning, lectern};
use plank_game::blocks::reactor::{Reactor, reactor};
use plank_game::container::block_entity::{
    ContainerContents, DoubleStorage, custom_name, has_loot_table, lock_allows,
};
use plank_game::container::openers;
use plank_game::container::{
    ContainerKind, MenuKind, OpenRequest, Opener, Target, UseBlock, within_still_valid_range,
};
use plank_game::entity::mob::pickup::announce_screen_change;
use plank_game::entity::vehicle::record::{ContainerData, MinecartKind, VehicleData, VehicleKind};
use plank_game::entity::{EntityKind, EntityRef};
use plank_game::hooks::{InventoryOpen, PlayerRef};
use plank_game::interaction::rules::{
    DEFAULT_BLOCK_INTERACTION_RANGE, STANDING_EYE_HEIGHT, distance_to_box_squared,
};
use plank_game::inventory::ender::EnderItems;
use plank_game::inventory::player::ItemDrop;
use plank_game::inventory::player::PlayerInventory;
use plank_game::loot::random::RandomSource;
use plank_game::menu::click::ClickInput;
use plank_game::menu::crafter::{self as crafter_menu, CrafterData};
use plank_game::menu::furnace::{self as furnace_menu, FurnaceAwards};
use plank_game::menu::horse::{SLOT_BODY_ARMOR, SLOT_SADDLE};
use plank_game::menu::lectern::{self as lectern_menu, Button as LecternButton};
use plank_game::menu::{Menu, MenuOutput, PlayerMenus, SharedData, Storage};
use plank_game::redstone::crafter::{self, CrafterLive};
use plank_game::world::game_event::{GameEvent, GameEventContext, SourceFlags};
use plank_game::world::{BlockWorld, ContainerViewer};
use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemSlot, ItemStack};
use plank_ports::{ConnectionId, LevelId};
use plank_protocol::packets::play::block::sound_coord;
use plank_protocol::packets::play::{
    MountScreenOpen, OpenScreen, SetActionBarText, Sound, SoundEventRef, SystemChat,
};
use plank_protocol::types::VarInt;
use plank_types::text::{NamedColor, TextColor};
use plank_types::{BlockPos, GameMode, TextComponent, Vec3};
use rustc_hash::FxHashMap;
use tracing::warn;

use super::ServerState;
use super::block_world::BlockChanges;
use super::inventory::{deliver_now, deliver_to, player_state};
use super::player::Player;

/// The creative mode bonus of `block_interaction_range`.
const CREATIVE_RANGE_BONUS: f64 = 0.5;
/// `SoundSource.BLOCKS`.
const BLOCKS_SOUND_SOURCE: i32 = 4;
/// The sound of a locked container.
const LOCKED_SOUND: &str = "minecraft:block.chest.locked";

/// The container a player has open.
#[derive(Debug, Clone, Copy)]
struct Viewing {
    /// The menu's window id.
    container_id: i32,
    /// What the menu shows.
    target: Target,
    /// The generation of each block's live entry, in [`Target::positions`] order.
    generations: [u64; 2],
    /// Whether opening counted the player (spectators are not counted).
    counted: bool,
    /// The chest minecart or chest boat behind the menu, for its `container_close`.
    chest_vehicle: Option<ChestVehicle>,
}

/// Where the chest vehicle behind a menu was last seen.
#[derive(Debug, Clone, Copy)]
struct ChestVehicle {
    level: LevelId,
    at: Vec3,
}

impl Viewing {
    fn blocks(&self) -> impl Iterator<Item = (BlockPos, u64)> + '_ {
        self.target.positions().zip(self.generations)
    }
}

/// A crafter menu's view of its block entity (M9 D29): what its data slots show.
#[derive(Debug)]
struct CrafterView {
    /// The menu's window id.
    container_id: i32,
    /// The disabled slots and the trigger the menu shows.
    data: Arc<CrafterData>,
}

/// A furnace or brewing stand menu's view of its block entity (M9b D30): what its data slots
/// show.
#[derive(Debug)]
struct DataView {
    /// The menu's window id.
    container_id: i32,
    /// The data slots the menu shows.
    data: Arc<SharedData>,
    /// A furnace menu's result-slot awards (D26): the player's recipe book and the furnace's
    /// `RecipesUsed` ids, refreshed with the data slots.
    awards: Option<FurnaceAwards>,
    /// A jukebox menu's source (26.4): the jukebox below the chest and the generation of
    /// its live entry, whose playlist position the one data slot shows.
    jukebox: Option<(BlockPos, u64)>,
}

/// A saddle or body armour that a mount screen's operation replaced on its mount.
#[derive(Debug)]
struct EquipmentChange {
    mount: i32,
    slot: EquipmentSlot,
    old: ItemStack,
    new: ItemStack,
}

/// The mount screen's two equipment slots: menu slot and equipment slot.
const MOUNT_EQUIPMENT: [(usize, EquipmentSlot); 2] = [
    (SLOT_SADDLE, EquipmentSlot::Saddle),
    (SLOT_BODY_ARMOR, EquipmentSlot::Body),
];

/// The mount whose screen a player has open (M11d HA): the menu's id, the mount and its
/// chest columns.
#[derive(Debug, Clone, Copy)]
struct MountView {
    /// The menu's window id.
    container_id: i32,
    /// The mount's entity id.
    mount: i32,
    /// The chest columns the menu opened with (`getInventoryColumns`).
    columns: usize,
}

/// The containers' viewers between ticks (their state is the domain's, D16).
#[derive(Debug, Default)]
pub(crate) struct Containers {
    viewers: FxHashMap<ConnectionId, Viewing>,
    /// The crafter menus among them.
    crafters: FxHashMap<ConnectionId, CrafterView>,
    /// The furnace, brewing stand and lectern menus among them.
    data_views: FxHashMap<ConnectionId, DataView>,
    /// The mount screens among them.
    mounts: FxHashMap<ConnectionId, MountView>,
    /// What the last menu operation changed of a mount's saddle or body armour, until the
    /// click that made it announces it.
    mount_changes: Vec<EquipmentChange>,
    /// The workstation menus (v1 menus: anvil, enchanting table, ...).
    pub(crate) stations: FxHashMap<ConnectionId, super::workstations::Station>,
    /// The merchant menus among them (M11e ME).
    pub(crate) merchants: super::village::merchant::MerchantSessions,
}

/// A container's storage lent to the menu engine.
enum Lent<'a> {
    One(&'a mut ContainerContents),
    Two(DoubleStorage<'a>),
    Ender(&'a mut EnderItems),
    /// A crafter's grid: setting a disabled slot enables it (`CrafterBlockEntity.setItem`).
    Crafter {
        contents: &'a mut ContainerContents,
        keys: &'a mut CrafterLive,
    },
    /// A furnace's slots: writing the input applies the slot-0 rule (M9b D23).
    Furnace(FurnaceSlots<'a>),
    /// A lectern's book (M9b D35): its menu only shows it (`setItem` does nothing).
    Lectern(&'a mut ItemSlot),
}

impl Storage for Lent<'_> {
    fn size(&self) -> usize {
        match self {
            Self::One(s) | Self::Crafter { contents: s, .. } => s.size(),
            Self::Two(s) => s.size(),
            Self::Ender(s) => s.size(),
            Self::Furnace(s) => s.size(),
            Self::Lectern(_) => 1,
        }
    }

    fn get(&self, index: usize) -> &ItemSlot {
        match self {
            Self::One(s) | Self::Crafter { contents: s, .. } => s.get(index),
            Self::Two(s) => s.get(index),
            Self::Ender(s) => s.get(index),
            Self::Furnace(s) => s.get(index),
            Self::Lectern(book) if index == 0 => book,
            Self::Lectern(_) => &ItemSlot::Empty,
        }
    }

    fn set(&mut self, index: usize, slot: ItemSlot) {
        match self {
            Self::One(s) => s.set(index, slot),
            Self::Two(s) => s.set(index, slot),
            Self::Ender(s) => s.set(index, slot),
            Self::Crafter { contents, keys } => keys.set_item(contents, index, slot),
            Self::Furnace(s) => s.set(index, slot),
            Self::Lectern(_) => {}
        }
    }

    fn set_in_place(&mut self, index: usize, slot: ItemSlot) {
        // A stack grown or shrunk in place: no `setItem` (a crafter's disabled slot is empty,
        // so nothing grows there).
        match self {
            Self::One(s) | Self::Crafter { contents: s, .. } => s.set_in_place(index, slot),
            Self::Two(s) => s.set_in_place(index, slot),
            Self::Ender(s) => s.set_in_place(index, slot),
            Self::Furnace(s) => s.set_in_place(index, slot),
            Self::Lectern(_) => {}
        }
    }

    fn set_changed(&mut self) {
        match self {
            Self::One(s) | Self::Crafter { contents: s, .. } => s.set_changed(),
            Self::Two(s) => s.set_changed(),
            Self::Ender(s) => s.set_changed(),
            Self::Furnace(s) => s.set_changed(),
            Self::Lectern(_) => {}
        }
    }

    fn remove_item(&mut self, index: usize, rest: ItemSlot) {
        // The crafter's `removeItem` is the base container's (no slot state change).
        match self {
            Self::One(s) | Self::Crafter { contents: s, .. } => s.remove_item(index, rest),
            Self::Two(s) => s.remove_item(index, rest),
            Self::Ender(s) => s.remove_item(index, rest),
            Self::Furnace(s) => s.remove_item(index, rest),
            // The lectern's book slot is a display slot: nothing takes from it.
            Self::Lectern(_) => {}
        }
    }

    fn data_slots(&self) -> Option<Vec<i32>> {
        match self {
            Self::Furnace(s) => s.data_slots(),
            _ => None,
        }
    }
}

/// `block_interaction_range` of a player (4.5, 5 in creative mode).
fn interaction_range(player: &Player) -> f64 {
    if player.game_mode() == GameMode::Creative {
        DEFAULT_BLOCK_INTERACTION_RANGE + CREATIVE_RANGE_BONUS
    } else {
        DEFAULT_BLOCK_INTERACTION_RANGE
    }
}

fn eyes(player: &Player) -> Vec3 {
    let feet = player.pos();
    Vec3::new(feet.x, feet.y + STANDING_EYE_HEIGHT, feet.z)
}

pub(super) fn open_container_id(player: &Player) -> Option<i32> {
    player.inventory().menus.open_menu().map(Menu::container_id)
}

/// One block entity lent to a menu: live (committed afterwards) or detached (a block entity
/// invalidated since the menu opened: the menu keeps showing it until it is closed, like
/// vanilla's removed block-entity object; nothing is written from it).
struct Taken {
    pos: BlockPos,
    live: Live,
    detached: bool,
}

/// Takes the entries of `viewing`'s blocks out of the store: the live ones it opened, or
/// their detached form. `None` when one is neither. An ender chest or a container entity
/// lends nothing from the store.
fn take_entries(changes: &mut BlockChanges, viewing: &Viewing) -> Option<Vec<Taken>> {
    if matches!(
        viewing.target,
        Target::EnderChest { .. } | Target::Entity { .. }
    ) {
        return Some(Vec::new());
    }
    let store = &mut changes.context.block_entities;
    let mut taken = Vec::with_capacity(2);
    for (pos, generation) in viewing.blocks() {
        let entry = if store.generation(pos) == Some(generation) {
            store.take(pos).map(|live| Taken {
                pos,
                live,
                detached: false,
            })
        } else {
            store.take_detached(generation).map(|(pos, live)| Taken {
                pos,
                live,
                detached: true,
            })
        };
        let Some(entry) = entry else {
            put_back(changes, taken);
            return None;
        };
        taken.push(entry);
    }
    Some(taken)
}

/// Returns taken entries to the store; the positions of the live ones, in order.
fn put_back(changes: &mut BlockChanges, taken: Vec<Taken>) -> Vec<BlockPos> {
    let store = &mut changes.context.block_entities;
    let mut live = Vec::new();
    for entry in taken {
        if entry.detached {
            store.put_detached(entry.pos, entry.live);
        } else {
            live.push(entry.pos);
            store.put(entry.pos, entry.live);
        }
    }
    live
}

/// The storage the menu of `target` shows, over the taken entries or the ender items.
fn lend<'a>(
    target: Option<&Target>,
    entries: &'a mut [Taken],
    ender: &'a mut EnderItems,
) -> Option<Lent<'a>> {
    match target {
        Some(Target::EnderChest { .. }) => Some(Lent::Ender(ender)),
        // The container entity's storage is lent by `run_lent`, not from the block store.
        Some(Target::Entity { .. }) | None => None,
        Some(Target::Block { .. }) => match entries {
            [one] => {
                let kind = one.live.kind;
                match &mut one.live.state {
                    LiveState::Crafter(container, keys) => Some(Lent::Crafter {
                        contents: &mut container.contents,
                        keys,
                    }),
                    LiveState::Furnace(container, keys) => Some(Lent::Furnace(FurnaceSlots {
                        contents: &mut container.contents,
                        keys,
                        recipe_type: furnace_entity::recipe_type(kind),
                    })),
                    LiveState::Container(container)
                    | LiveState::Brewing(container, _)
                    | LiveState::Hopper(container, _) => Some(Lent::One(&mut container.contents)),
                    LiveState::Lectern(keys) => Some(Lent::Lectern(&mut keys.book)),
                    _ => None,
                }
            }
            [first, second] => Some(Lent::Two(DoubleStorage {
                first: first.live.contents_mut()?,
                second: second.live.contents_mut()?,
            })),
            _ => None,
        },
    }
}

/// Runs `f` with the storage of `viewing` (if any) lent out of the store, then puts the
/// entries back. Returns `f`'s result and the positions of the live entries to commit, first
/// half first.
fn run_lent<R>(
    changes: &mut BlockChanges,
    viewing: Option<Viewing>,
    mount_chest: Option<&mut Vec<ItemSlot>>,
    ender: &mut EnderItems,
    f: impl FnOnce(Option<&mut dyn Storage>, &mut dyn RandomSource) -> R,
) -> (R, Vec<BlockPos>) {
    // A mount's chest: its slots are lent while the menu works on them.
    if let Some(chest) = mount_chest {
        let result = f(Some(chest), &mut changes.context.random);
        return (result, Vec::new());
    }
    // A vehicle's own container: its slots are lent while the menu works on them.
    if let Some(vehicle) = viewing.and_then(|viewing| viewing.target.entity()) {
        let size = vehicle_container_size(changes, vehicle).unwrap_or(27);
        let mut container = take_vehicle_container(changes, vehicle);
        let mut slots = container.as_ref().map_or_else(
            || vec![ItemSlot::Empty; size],
            |container| container.slots(size),
        );
        let result = f(Some(&mut slots), &mut changes.context.random);
        if let Some(container) = container.as_mut() {
            container.set_slots(&slots);
            put_vehicle_container(changes, vehicle, container.clone());
        }
        return (result, Vec::new());
    }
    let mut entries = viewing
        .as_ref()
        .and_then(|viewing| take_entries(changes, viewing))
        .unwrap_or_default();
    let result = {
        let mut lent = viewing
            .as_ref()
            .and_then(|viewing| lend(Some(&viewing.target), &mut entries, ender));
        let external: Option<&mut dyn Storage> = match lent.as_mut() {
            Some(lent) => Some(lent),
            None => None,
        };
        f(external, &mut changes.context.random)
    };
    let positions = put_back(changes, entries);
    (result, positions)
}

/// The number of slots of the vehicle's container (27 for a chest cart or chest boat, 5 for a
/// hopper cart).
fn vehicle_container_size(changes: &BlockChanges, id: i32) -> Option<usize> {
    let entity = changes.context.entities.get(id)?;
    let EntityKind::Vehicle(vehicle) = &entity.kind else {
        return None;
    };
    vehicle.container_size()
}

/// Takes a vehicle's container out of its record (none when it has no container).
fn take_vehicle_container(changes: &mut BlockChanges, id: i32) -> Option<ContainerData> {
    let entity = changes.context.entities.get_mut(id)?;
    let EntityKind::Vehicle(vehicle) = &mut entity.kind else {
        return None;
    };
    match &mut vehicle.data {
        VehicleData::Boat(data) => data.container.take(),
        VehicleData::Minecart(data) => data.container.take(),
    }
}

/// Puts a vehicle's container back into its record (the entity may have left meanwhile).
fn put_vehicle_container(changes: &mut BlockChanges, id: i32, container: ContainerData) {
    let Some(entity) = changes.context.entities.get_mut(id) else {
        return;
    };
    let EntityKind::Vehicle(vehicle) = &mut entity.kind else {
        return;
    };
    match &mut vehicle.data {
        VehicleData::Boat(data) => data.container = Some(container),
        VehicleData::Minecart(data) => data.container = Some(container),
    }
}

/// Puts the mount's saddle and body armour, as they are now, into the open menu of `view`.
/// Returns them; `None` (the menu keeps what it showed) when the mount left the level.
fn show_mount_equipment(
    changes: &BlockChanges,
    menus: &mut PlayerMenus,
    view: MountView,
) -> Option<[ItemStack; 2]> {
    let EntityKind::Mob(mob) = &changes.context.entities.get(view.mount)?.kind else {
        return None;
    };
    let menu = menus.open_menu_mut()?;
    let worn = MOUNT_EQUIPMENT.map(|(_, slot)| mob.mob.equipment.get(slot).clone());
    for ((index, _), stack) in MOUNT_EQUIPMENT.iter().zip(&worn) {
        menu.local[*index] = ItemSlot::from_stack(stack.clone());
    }
    Some(worn)
}

/// Gives the mount the equipment slots of its open menu that the operation changed from
/// `shown` (`createEquipmentSlotContainer`'s `setTheItem`: a stack put on is a guaranteed
/// drop and makes the mob persist). A closed menu changes nothing.
fn put_mount_equipment(
    changes: &mut BlockChanges,
    menus: &PlayerMenus,
    view: MountView,
    shown: [ItemStack; 2],
) -> Vec<EquipmentChange> {
    let mut changed = Vec::new();
    let Some(menu) = menus
        .open_menu()
        .filter(|menu| menu.container_id() == view.container_id)
    else {
        return changed;
    };
    let Some(EntityKind::Mob(mob)) = changes
        .context
        .entities
        .get_mut(view.mount)
        .map(|entity| &mut entity.kind)
    else {
        return changed;
    };
    for ((index, slot), old) in MOUNT_EQUIPMENT.into_iter().zip(shown) {
        let new = menu.local[index].stack().cloned().unwrap_or_default();
        if new == old {
            continue;
        }
        mob.mob.equipment.set(slot, new.clone());
        if !new.is_empty() {
            mob.mob.drop_chances.set(slot, GUARANTEED_DROP_CHANCE);
            mob.mob.persistence_required = true;
        }
        changed.push(EquipmentChange {
            mount: view.mount,
            slot,
            old,
            new,
        });
    }
    changed
}

/// `Mob.setGuaranteedDrop`'s drop chance.
const GUARANTEED_DROP_CHANCE: f32 = 2.0;

/// The chest slots of mount `mount` for a menu of `columns` chest columns.
fn mount_chest(state: &mut ServerState, mount: i32, columns: usize) -> Vec<ItemSlot> {
    mount_chest_in(&mut state.block_changes, mount, columns)
}

/// [`mount_chest`] over the entity store.
fn mount_chest_in(changes: &mut BlockChanges, mount: i32, columns: usize) -> Vec<ItemSlot> {
    let Some(entity) = changes.context.entities.get(mount) else {
        return Vec::new();
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return Vec::new();
    };
    let mut chest = plank_game::entity::mob::kinds::horse::read_chest(mob, columns);
    chest.resize(columns * 3, ItemSlot::Empty);
    chest
}

/// Writes the menu's chest slots back into mount `mount`.
fn put_mount_chest(state: &mut ServerState, mount: i32, columns: usize, chest: &[ItemSlot]) {
    put_mount_chest_in(&mut state.block_changes, mount, columns, chest);
}

/// [`put_mount_chest`] over the entity store.
fn put_mount_chest_in(changes: &mut BlockChanges, mount: i32, columns: usize, chest: &[ItemSlot]) {
    let Some(entity) = changes.context.entities.get_mut(mount) else {
        return;
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    plank_game::entity::mob::kinds::horse::write_chest(mob, columns, chest);
}

/// Commits the live entries at `positions`, in order (write-through, then the comparator
/// updates of every counted `setChanged`).
fn commit(state: &mut ServerState, positions: &[BlockPos]) {
    if positions.is_empty() {
        return;
    }
    let mut world = state.level_blocks();
    for &pos in positions {
        block_entity::commit(&mut world, pos);
    }
}

/// `stillValid` of the player's open menu when it is a container's: every block's live entry
/// is still the one it opened and within `block_interaction_range + 4` of the eyes. A mount
/// screen's menu is valid while its mount is alive, still has the chest columns it was opened
/// with (`hasInventoryChanged`) and is within `entity_interaction_range + 4`.
/// Menus that are neither (window 0, crafting) are valid here.
fn still_valid(state: &ServerState, connection: ConnectionId) -> bool {
    let Some(player) = state.players.get(&connection) else {
        return false;
    };
    if let Some(mount) = state.containers.mounts.get(&connection)
        && open_container_id(player) == Some(mount.container_id)
    {
        let Some(entity) = state.block_changes.context.entities.get(mount.mount) else {
            return false;
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            return false;
        };
        if !entity.base.is_alive()
            || mob.living.health <= 0.0
            || plank_game::entity::mob::kinds::horse::mount_columns(mob) != mount.columns
        {
            return false;
        }
        let range = player
            .living()
            .attributes
            .value(plank_game::attribute::definitions::names::ENTITY_INTERACTION_RANGE)
            + MOUNT_INTERACTION_PADDING;
        let eyes = eyes(player);
        if distance_to_box_squared(&entity.base.bounding_box(), eyes) >= range * range {
            return false;
        }
    }
    let Some(viewing) = state.containers.viewers.get(&connection) else {
        return true;
    };
    if open_container_id(player) != Some(viewing.container_id) {
        return true;
    }
    if let Some(vehicle) = viewing.target.entity() {
        // A vehicle's `Container.stillValid` (`ContainerEntity.isChestVehicleStillValid`):
        // alive and within the entity interaction range plus 4 of the eyes.
        let Some(entity) = state.block_changes.context.entities.get(vehicle) else {
            return false;
        };
        if !entity.base.is_alive() {
            return false;
        }
        let range = player
            .living()
            .attributes
            .value(plank_game::attribute::definitions::names::ENTITY_INTERACTION_RANGE)
            + 4.0;
        let eye = eyes(player);
        return plank_game::interaction::rules::distance_to_box_squared(
            &entity.base.bounding_box(),
            eye,
        ) < range * range;
    }
    let eyes = eyes(player);
    let range = interaction_range(player);
    let store = &state.block_changes.context.block_entities;
    viewing.blocks().all(|(pos, generation)| {
        store.generation(pos) == Some(generation)
            && within_still_valid_range(eyes, pos, range)
            && lectern_has_book(store.get(pos))
    })
}

/// `Player.isWithinEntityInteractionRange(entity, 4.0)`'s padding.
const MOUNT_INTERACTION_PADDING: f64 = 4.0;

/// Runs `f` with the player's menus, inventory, the storage of their open container (if the
/// open menu is one) and that menu's `stillValid` (a container's or a crafting table's), then
/// commits the lent block entities. `None` when the player is gone.
pub(crate) fn with_menus<R>(
    state: &mut ServerState,
    connection: ConnectionId,
    f: impl FnOnce(&mut PlayerMenus, &mut PlayerInventory, Option<&mut dyn Storage>, bool) -> R,
) -> Option<R> {
    with_menus_random(
        state,
        connection,
        |menus, items, external, valid, _random| f(menus, items, external, valid),
    )
}

/// [`with_menus`] with the level random of the running level handed to `f`: a menu click
/// draws a bundle sound's pitch from it where vanilla draws it.
pub(crate) fn with_menus_random<R>(
    state: &mut ServerState,
    connection: ConnectionId,
    f: impl FnOnce(
        &mut PlayerMenus,
        &mut PlayerInventory,
        Option<&mut dyn Storage>,
        bool,
        &mut dyn RandomSource,
    ) -> R,
) -> Option<R> {
    let valid = still_valid(state, connection)
        && super::village::merchant::still_valid(state, connection)
        && super::recipes::crafting_table_still_valid(state, connection)
        && super::workstations::still_valid(state, connection);
    super::workstations::refresh(state, connection);
    let open_id = open_container_id(state.players.get(&connection)?);
    let viewing = state
        .containers
        .viewers
        .get(&connection)
        .copied()
        .filter(|viewing| open_id == Some(viewing.container_id));
    if let Some(viewing) = viewing {
        refresh_crafter(state, connection, &viewing);
        refresh_data(state, connection, &viewing);
    }
    let mount = state
        .containers
        .mounts
        .get(&connection)
        .copied()
        .filter(|mount| open_id == Some(mount.container_id));
    let ServerState {
        players,
        block_changes,
        ..
    } = state;
    let player = players.get_mut(&connection)?;
    let inv = player.inventory_mut();
    // The mount's equipment and chest are its own: the menu reads them for each operation.
    let shown = mount.and_then(|mount| show_mount_equipment(block_changes, &mut inv.menus, mount));
    let mut chest = mount.map_or_else(Vec::new, |mount| {
        mount_chest_in(block_changes, mount.mount, mount.columns)
    });
    let (result, positions) = run_lent(
        block_changes,
        viewing,
        mount.map(|_| chest.as_mut()),
        &mut inv.ender,
        |external, random| f(&mut inv.menus, &mut inv.items, external, valid, random),
    );
    if let Some(mount) = mount {
        put_mount_chest_in(block_changes, mount.mount, mount.columns, &chest);
        if valid && let Some(shown) = shown {
            let changes = put_mount_equipment(block_changes, &inv.menus, mount, shown);
            state.containers.mount_changes.extend(changes);
        }
    }
    commit(state, &positions);
    super::workstations::drain(state, connection);
    // XP (D16): a furnace result taken through the menu pays its RecipesUsed experience.
    if let Some(viewing) = viewing
        && let Some(pos) = viewing.target.positions().next()
        && state
            .containers
            .data_views
            .get(&connection)
            .and_then(|v| v.awards.as_ref())
            .is_some_and(FurnaceAwards::take_payouts)
    {
        state.pay_furnace_experience(connection, pos);
    }
    Some(result)
}

/// The crafter view of `connection` when `viewing` is its open crafter menu.
fn crafter_view<'a>(
    containers: &'a Containers,
    connection: ConnectionId,
    viewing: &Viewing,
) -> Option<&'a CrafterView> {
    containers
        .crafters
        .get(&connection)
        .filter(|view| view.container_id == viewing.container_id)
}

/// The live crafter keys at `pos` when the entry is the one of `generation` (not one decoded
/// again since the menu opened).
fn live_crafter(state: &ServerState, pos: BlockPos, generation: u64) -> Option<&Live> {
    let store = &state.block_changes.context.block_entities;
    store.get(pos).filter(|live| {
        live.generation == generation && matches!(live.state, LiveState::Crafter(..))
    })
}

/// Before a crafter menu's operation: its data slots and the rules of its disabled slots
/// follow the live block entity. Nothing for another menu.
fn refresh_crafter(state: &mut ServerState, connection: ConnectionId, viewing: &Viewing) {
    let Some(view) = crafter_view(&state.containers, connection, viewing) else {
        return;
    };
    let data = Arc::clone(&view.data);
    let first = viewing.target.positions().next();
    if let Some(live) = first.and_then(|pos| live_crafter(state, pos, viewing.generations[0]))
        && let LiveState::Crafter(_, keys) = &live.state
    {
        data.set(keys);
    }
    if let Some(menu) = state
        .players
        .get_mut(&connection)
        .and_then(|player| player.inventory_mut().menus.open_menu_mut())
        .filter(|menu| menu.container_id() == viewing.container_id)
    {
        crafter_menu::sync_slot_kinds(menu, &data);
    }
}

/// The data slot values of a live furnace or brewing stand (M9b D30), or of a lectern (its
/// page, D35); `None` for the other kinds.
fn live_data(live: &Live) -> Option<[i32; 4]> {
    match &live.state {
        LiveState::Furnace(_, keys) => Some(keys.data_slots()),
        LiveState::Brewing(_, keys) => Some(keys.data_slots()),
        // A lectern's one data slot: its page (M9b D35).
        LiveState::Lectern(keys) => Some([keys.page, 0, 0, 0]),
        _ => None,
    }
}

/// Before a furnace or brewing stand menu's operation (its clicks and its broadcast): its data
/// slots, and a furnace menu's `RecipesUsed` ids for the result slot's awards, follow the live
/// block entity it opened. Nothing for another menu, nor for an entry decoded again since (the
/// menu is closed at the next validity pass).
fn refresh_data(state: &ServerState, connection: ConnectionId, viewing: &Viewing) {
    let Some(view) = state
        .containers
        .data_views
        .get(&connection)
        .filter(|view| view.container_id == viewing.container_id)
    else {
        return;
    };
    // A jukebox menu's data slot reads the jukebox below its chest (26.4), not the chest.
    if let Some((jukebox_pos, generation)) = view.jukebox {
        let store = &state.block_changes.context.block_entities;
        if let Some(LiveState::Jukebox(keys)) = store
            .get(jukebox_pos)
            .filter(|live| live.generation == generation)
            .map(|live| &live.state)
        {
            view.data.set(&[keys.playlist_position.unwrap_or(-1)]);
        }
        return;
    }
    let Some(pos) = viewing.target.positions().next() else {
        return;
    };
    let store = &state.block_changes.context.block_entities;
    let Some(live) = store
        .get(pos)
        .filter(|live| live.generation == viewing.generations[0])
    else {
        return;
    };
    if let Some(values) = live_data(live) {
        view.data.set(&values);
    }
    if let (Some(awards), LiveState::Furnace(_, keys)) = (&view.awards, &live.state) {
        awards.set_used(keys.used_ids());
    }
}

/// `handleContainerSlotStateChanged`: a crafter grid slot toggled by a player who is not a
/// spectator, in the open crafter menu `container_id`: `setSlotState` on the live block entity
/// (an empty slot only; one `setChanged`, committed). The data slot reaches the viewers with
/// the next broadcast. Anything else is ignored.
pub(crate) fn slot_state_changed(
    state: &mut ServerState,
    connection: ConnectionId,
    container_id: i32,
    slot: i32,
    enabled: bool,
) {
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    if player.is_spectator() || open_container_id(player) != Some(container_id) {
        return;
    }
    let Some(viewing) = state.containers.viewers.get(&connection).copied() else {
        return;
    };
    if crafter_view(&state.containers, connection, &viewing).is_none() {
        return;
    }
    let Some(pos) = viewing.target.positions().next() else {
        return;
    };
    if live_crafter(state, pos, viewing.generations[0]).is_none() {
        return;
    }
    let mut world = state.level_blocks();
    block_entity::with_live(&mut world, pos, |_, live| {
        if let LiveState::Crafter(container, keys) = &mut live.state {
            keys.set_slot_state(&mut container.contents, slot, enabled);
        }
    });
}

/// Whether a live entry may stay in a menu as far as lecterns go: a lectern's menu needs a
/// book on it (the book access's `stillValid` and Paper's check); any other entry may.
fn lectern_has_book(live: Option<&Live>) -> bool {
    match live.map(|live| &live.state) {
        Some(LiveState::Lectern(keys)) => keys.has_book(),
        _ => true,
    }
}

/// `openMenu` for the lectern at `pos` (M9b D35; see the module documentation): the previous
/// menu closes, then `open_screen` (`container.lectern`) and the full content with the page.
/// Nothing when the lectern's block entity is not there.
pub(crate) fn open_lectern(state: &mut ServerState, connection: ConnectionId, pos: BlockPos) {
    let (generation, page) = {
        let mut world = state.level_blocks();
        let Some(generation) = block_entity::ensure(&mut world, pos) else {
            return;
        };
        let page = match world
            .context_ref()
            .block_entities
            .get(pos)
            .map(|live| &live.state)
        {
            Some(LiveState::Lectern(keys)) => keys.page,
            _ => return,
        };
        (generation, page)
    };
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let container_id = player.inventory_mut().menus.next_container_id();
    let data = SharedData::new(&[page]);
    let menu = lectern_menu::new_menu_with(container_id, Arc::clone(&data));
    let menu_type = menu.logic.menu_type().unwrap_or_default();
    state.containers.data_views.insert(
        connection,
        DataView {
            container_id,
            data,
            awards: None,
            jukebox: None,
        },
    );
    let mut out = MenuOutput::default();
    close_previous_menu(state, connection, &mut out);
    state.containers.viewers.insert(
        connection,
        Viewing {
            container_id,
            target: Target::Block {
                first: pos,
                second: None,
            },
            generations: [generation, 0],
            counted: false,
            chest_vehicle: None,
        },
    );
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let menu_state = player_state(player);
    let inv = player.inventory_mut();
    inv.menus
        .set_open(menu, &mut inv.items, None, &menu_state, &mut out);
    deliver_now(state, connection, out);
    if let Some(player) = state.players.get_mut(&connection) {
        player.send(&OpenScreen {
            container_id: VarInt(container_id),
            menu_type: VarInt(menu_type),
            title: TextComponent::translatable("container.lectern", Vec::new()),
        });
    }
    let mut out = MenuOutput::default();
    with_menus(state, connection, |menus, items, external, _| {
        menus.send_all_data(items, external, &mut out);
    });
    deliver_now(state, connection, out);
    // `LecternBlock.openScreen`: the menu opened, now the statistic (a spectator's menu
    // provider opens it without one).
    if !state
        .players
        .get(&connection)
        .is_some_and(Player::is_spectator)
    {
        state.award_stat(
            connection,
            plank_game::stat::StatKey::custom(plank_game::award::stat::INTERACT_WITH_LECTERN),
            1,
        );
    }
}

/// `handleContainerButtonClick` for the open lectern menu `container_id` (M9b D35): a player
/// who is not a spectator, with the menu still valid (a book on the lectern, in range), clicks
/// a button: a page change goes to the lectern (`setPage`), the take button (players who may
/// build) gives them the book or drops it; the world's side effects go out at once, then the
/// menu broadcasts (`setData`'s and the handler's `broadcastChanges`). Any other menu or button
/// is ignored.
pub(crate) fn button_click(
    state: &mut ServerState,
    connection: ConnectionId,
    container_id: i32,
    button_id: i32,
) {
    // Paper: `if (player.isImmobile()) return;` before `handleContainerButtonClick`'s body.
    if let Some(player) = state.players.get(&connection)
        && crate::game::inventory::player_state(player).immobile
    {
        return;
    }
    if super::workstations::button_click(state, connection, container_id, button_id) {
        return;
    }
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    if player.is_spectator() || open_container_id(player) != Some(container_id) {
        return;
    }
    let may_build = !matches!(
        player.game_mode(),
        GameMode::Adventure | GameMode::Spectator
    );
    let Some(viewing) = state
        .containers
        .viewers
        .get(&connection)
        .copied()
        .filter(|viewing| viewing.container_id == container_id)
    else {
        return;
    };
    let Some(pos) = viewing.target.positions().next() else {
        return;
    };
    let page = match state
        .block_changes
        .context
        .block_entities
        .get(pos)
        .filter(|live| live.generation == viewing.generations[0])
        .map(|live| &live.state)
    {
        Some(LiveState::Lectern(keys)) => keys.page,
        _ => return,
    };
    if !still_valid(state, connection) {
        return;
    }
    let Some(button) = lectern_menu::button(button_id, page) else {
        return;
    };
    let mark = state.outbox_len();
    let mut out = MenuOutput::default();
    match button {
        LecternButton::SetPage(page) => {
            let mut world = state.level_blocks();
            lectern::set_page(&mut world, pos, page);
        }
        LecternButton::TakeBook => {
            if !may_build {
                return;
            }
            let book = {
                let mut world = state.level_blocks();
                lectern::take_book(&mut world, pos)
            };
            if let Some(mut book) = book
                && let Some(player) = state.players.get_mut(&connection)
            {
                let infinite = player.game_mode() == GameMode::Creative;
                if !player.inventory_mut().items.add(&mut book, infinite) && !book.is_empty() {
                    out.push_drop(ItemDrop {
                        stack: book,
                        thrown_from_hand: false,
                        predicted: true,
                    });
                }
            }
        }
    }
    // `levelEvent` and `playSound` send at once.
    state.drain_phase_outbox(mark);
    with_menus(state, connection, |menus, items, external, _| {
        menus.broadcast_changes(items, external, &mut out);
    });
    deliver_now(state, connection, out);
}

/// `useWithoutItem` of a crafter (and a spectator's `getMenuProvider`): opened like a
/// dispenser, with its lock, its pending loot table and `container.crafter`. `Pass` for any
/// other block. The request's kind and menu are placeholders: [`open`] builds the crafter
/// menu for a crafter target.
fn crafter_use(
    world: &dyn BlockWorld,
    pos: BlockPos,
    spectator: bool,
    main_hand: &ItemStack,
) -> UseBlock {
    if reactor(world.state(pos)) != Reactor::Crafter {
        return UseBlock::Pass;
    }
    let crafter_kind = plank_data::registry::static_registry("minecraft:block_entity_type")
        .and_then(|registry| registry.id_of("minecraft:crafter"));
    let Some(nbt) = world
        .block_entity(pos)
        .filter(|entity| Some(entity.kind) == crafter_kind)
        .map(|entity| &entity.nbt)
    else {
        return UseBlock::Consumed;
    };
    let title = custom_name(nbt)
        .unwrap_or_else(|| TextComponent::translatable("container.crafter", Vec::new()));
    let loot = has_loot_table(nbt);
    if loot && spectator {
        return UseBlock::SpectatorCantOpen;
    }
    if !lock_allows(nbt, main_hand, spectator) {
        return UseBlock::Locked {
            title,
            sound_pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
        };
    }
    UseBlock::Open(OpenRequest {
        kind: ContainerKind::Dropper,
        target: Target::Block {
            first: pos,
            second: None,
        },
        menu: MenuKind::Generic3x3,
        title,
    })
}

impl Containers {
    /// What using the container block at `pos` does for a player (spectator or not, holding
    /// `main_hand`) at `game_time` (shulker lids): `plank_game::container::use_block` with the
    /// lids of the level's block-entity store. Pure: [`apply_use`] performs the answer.
    #[allow(
        clippy::unused_self,
        reason = "the use dispatch asks the containers; their state is the world's since M9"
    )]
    pub(crate) fn decide(
        &self,
        world: &dyn BlockWorld,
        pos: BlockPos,
        spectator: bool,
        main_hand: &ItemStack,
        game_time: i64,
    ) -> UseBlock {
        let store = &world.context_ref().block_entities;
        let shulker_closed = |p: BlockPos| {
            store
                .shulker_lid(p)
                .is_none_or(|lid| lid.is_closed(game_time))
        };
        let opener = Opener {
            spectator,
            main_hand,
            shulker_closed: &shulker_closed,
        };
        match plank_game::container::use_block(world, pos, &opener) {
            UseBlock::Pass => crafter_use(world, pos, spectator, main_hand),
            decision => decision,
        }
    }
}

/// Decides and performs using the block at `pos` (the use dispatch runs the two halves on
/// either side of the block rules): `true` when the use was consumed.
#[cfg(test)]
pub(crate) fn use_block(state: &mut ServerState, connection: ConnectionId, pos: BlockPos) -> bool {
    let game_time = state.game_time();
    let Some(player) = state.players.get(&connection) else {
        return false;
    };
    let main_hand = player.main_hand_stack();
    let spectator = player.is_spectator();
    let decision = {
        let world = super::block_world::LevelBlocks::new(
            &mut state.world.chunks,
            &mut state.block_changes,
            game_time,
            Vec::new(),
        );
        state
            .containers
            .decide(&world, pos, spectator, &main_hand, game_time)
    };
    apply_use(state, connection, decision)
}

/// Performs a container's answer to a use (see the module documentation): `true` when the
/// use was consumed (a menu opened, or the container refused: blocked, locked, or a spectator told off),
/// `false` for [`UseBlock::Pass`].
pub(crate) fn apply_use(
    state: &mut ServerState,
    connection: ConnectionId,
    decision: UseBlock,
) -> bool {
    match decision {
        UseBlock::Pass => false,
        UseBlock::Consumed => true,
        UseBlock::Locked { title, sound_pos } => {
            // `openMenu` spends a window id before the menu is refused. Paper's lock check
            // event sends the message as an action bar text (vanilla: a system chat overlay).
            if let Some(player) = state.players.get_mut(&connection) {
                player.inventory_mut().menus.next_container_id();
                player.send(&SetActionBarText {
                    text: TextComponent::translatable("container.isLocked", vec![title]),
                });
            }
            play_sound(state, LOCKED_SOUND, sound_pos, 1.0, 1.0);
            true
        }
        UseBlock::SpectatorCantOpen => {
            if let Some(player) = state.players.get_mut(&connection) {
                player.inventory_mut().menus.next_container_id();
                player.send(&SystemChat {
                    content: TextComponent::translatable("container.spectatorCantOpen", Vec::new())
                        .color(TextColor::Named(NamedColor::Red)),
                    overlay: true,
                });
            }
            true
        }
        UseBlock::Open(request) => {
            open(state, connection, request);
            true
        }
    }
}

/// Opens a container minecart's menu (the entity interact's container answer): the game's
/// [`plank_game::entity::vehicle::minecart_container::interact`] decision with the player's
/// spectator and main-hand facts, then the ordinary container opening. `true` when the use
/// was consumed.
pub(crate) fn open_entity_container(
    state: &mut ServerState,
    connection: ConnectionId,
    id: i32,
) -> bool {
    let Some(player) = state.players.get(&connection) else {
        return false;
    };
    let main_hand = player.main_hand_stack();
    let spectator = player.is_spectator();
    let decision = {
        let world = state.level_blocks();
        let opener = Opener {
            spectator,
            main_hand: &main_hand,
            shulker_closed: &|_| true,
        };
        plank_game::entity::vehicle::minecart_container::interact(&world, id, &opener)
    };
    apply_use(state, connection, decision)
}

/// The first half of `openMenu` while another menu is open (Paper closes it through its
/// close handler, without `container_close`, M7 spike S4): the previous menu's `removed` runs
/// with its container's storage lent, its packets and drops go to `out`, then its container's
/// `stopOpen` (a shulker box closes at once; the others notice at their pending recheck).
/// Nothing happens while only window 0 is open.
pub(crate) fn close_previous_menu(
    state: &mut ServerState,
    connection: ConnectionId,
    out: &mut MenuOutput,
) {
    state.containers.mounts.remove(&connection);
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    if player.inventory().menus.open_menu().is_none() {
        return;
    }
    let menu_state = player_state(player);
    with_menus(state, connection, |menus, items, external, _| {
        menus.close(items, external, &menu_state, out);
    });
    super::village::merchant::menu_removed(state, connection);
    state.containers.stations.remove(&connection);
    if let Some(previous) = state.containers.viewers.remove(&connection) {
        let closer = state.players.get(&connection).map(closer_of);
        stop_open(state, closer.as_ref(), &previous);
    }
}

/// `openMenu` for a container, in Paper's order: the container counts the player (its sound
/// at once, the lid event at the block-event phase), the previous menu closes without
/// `container_close` (M7 spike S4), then `open_screen` and the full content.
#[allow(
    clippy::too_many_lines,
    reason = "openMenu's order, the block and the entity paths together"
)]
/// The statistic opening a container of `kind` awards (`ChestBlock.getOpenChestStat` and the
/// other blocks' `awardStat` in their use), if any.
fn container_open_stat(kind: ContainerKind) -> &'static str {
    use plank_game::award::stat;
    match kind {
        ContainerKind::Chest | ContainerKind::CopperChest(_) => stat::OPEN_CHEST,
        ContainerKind::TrappedChest => stat::TRIGGER_TRAPPED_CHEST,
        ContainerKind::Barrel => stat::OPEN_BARREL,
        ContainerKind::EnderChest => stat::OPEN_ENDERCHEST,
        ContainerKind::ShulkerBox => stat::OPEN_SHULKER_BOX,
        ContainerKind::Dispenser => stat::INSPECT_DISPENSER,
        ContainerKind::Dropper => stat::INSPECT_DROPPER,
        ContainerKind::Hopper => stat::INSPECT_HOPPER,
        ContainerKind::Furnace => stat::INTERACT_WITH_FURNACE,
        ContainerKind::Smoker => stat::INTERACT_WITH_SMOKER,
        ContainerKind::BlastFurnace => stat::INTERACT_WITH_BLAST_FURNACE,
        ContainerKind::BrewingStand => stat::INTERACT_WITH_BREWINGSTAND,
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "one block per menu kind and target, in vanilla's open order"
)]
fn open(state: &mut ServerState, connection: ConnectionId, request: OpenRequest) {
    // The statistic of a container block's use (an entity's menu, a chest boat or a
    // minecart, awards none; a spectator opens menus without statistics, `useWithoutItem`
    // never running for them).
    let spectator = state
        .players
        .get(&connection)
        .is_some_and(Player::is_spectator);
    let open_stat = (!spectator && request.target.entity().is_none())
        .then(|| container_open_stat(request.kind));
    // M11c1 (design 3.9): opening a block of `#guarded_by_piglins` (a chest, a barrel, a
    // shulker box) angers the piglins that see the player.
    if let Some(player) = state.players.get(&connection).map(Player::entity_id) {
        let mut world = state.level_blocks();
        let guarded = request
            .target
            .positions()
            .into_iter()
            .any(|pos| plank_game::entity::mob::kinds::piglin::is_guarded(world.state(pos)));
        if guarded {
            plank_game::entity::mob::kinds::piglin::anger_nearby_piglins(&mut world, player, true);
        }
    }
    // `createMenu` unpacks a pending loot table with the player (their luck, the
    // `player_generates_container_loot` trigger) before the menu is built.
    let opener = state.players.get(&connection).map(|player| {
        // `Player.getLuck`: the luck attribute is a double, cast to a float as vanilla does.
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let luck = player.living().attributes.value("minecraft:luck") as f32;
        (player.entity_id(), luck)
    });
    if let Some((entity, luck)) = opener {
        let looter = plank_game::loot::container::Looter { entity, luck };
        let mut world = state.level_blocks();
        if let Some(id) = request.target.entity() {
            plank_game::loot::container::unpack_vehicle(&mut world, id, Some(looter));
        } else {
            for pos in request.target.positions() {
                plank_game::loot::container::unpack_block_entity(&mut world, pos, Some(looter));
            }
        }
    }
    let mut generations = [0; 2];
    // A crafter's keys (its menu's data slots) and grid (its menu's preview).
    let mut crafter_keys = None;
    // A furnace's or brewing stand's data slots (M9b D30).
    let mut data_values = None;
    // A jukebox menu's source below its chest (26.4): position and live generation.
    let mut jukebox_source = None;
    let entity = request.target.entity();
    if let Some(id) = entity
        && state.block_changes.context.entities.get(id).is_none()
    {
        return;
    }
    if entity.is_none() {
        let mut world = state.level_blocks();
        for (slot, pos) in generations.iter_mut().zip(request.target.positions()) {
            let Some(generation) = block_entity::ensure(&mut world, pos) else {
                return;
            };
            *slot = generation;
            data_values = world
                .context_ref()
                .block_entities
                .get(pos)
                .and_then(live_data);
            if reactor(world.state(pos)) == Reactor::Crafter {
                let keys = crafter::keys(&mut world, pos);
                let grid = world
                    .context_ref()
                    .block_entities
                    .get(pos)
                    .and_then(Live::contents)
                    .map_or_else(Vec::new, |contents| contents.slots().to_vec());
                crafter_keys = keys.map(|keys| (keys, grid));
            }
        }
        // A jukebox menu (26.4): the playlist position of the jukebox below the chest.
        if request.menu == MenuKind::Jukebox
            && let Some(chest_pos) = request.target.positions().next()
        {
            let below = BlockPos::new(chest_pos.x, chest_pos.y - 1, chest_pos.z);
            if let Some(generation) = block_entity::ensure(&mut world, below) {
                let position = match world
                    .context_ref()
                    .block_entities
                    .get(below)
                    .map(|live| &live.state)
                {
                    Some(LiveState::Jukebox(keys)) => keys.playlist_position.unwrap_or(-1),
                    _ => -1,
                };
                data_values = Some([position, 0, 0, 0]);
                jukebox_source = Some((below, generation));
            }
        }
    }
    let (container_id, who, range, counted) = {
        let Some(player) = state.players.get_mut(&connection) else {
            return;
        };
        (
            player.inventory_mut().menus.next_container_id(),
            PlayerRef {
                entity_id: player.entity_id(),
                uuid: player.uuid().as_u128(),
            },
            interaction_range(player),
            entity.is_none() && !player.is_spectator(),
        )
    };
    // Paper's `openMenu`: the window id is spent first, then `InventoryOpenEvent` for an
    // entity's container (a chest boat, a chest or hopper minecart); a cancel opens nothing
    // and runs the container's `stopOpen` (a chest vehicle's `container_close`).
    if let Some(id) = entity {
        let scope = state.hook_scope();
        let cancelled = state
            .block_changes
            .context
            .hooks
            .ask(|hooks| {
                hooks.inventory_open(
                    scope,
                    &InventoryOpen {
                        player: who,
                        entity: id,
                    },
                )
            })
            .is_cancelled();
        if cancelled {
            if let Some(at) = chest_vehicle_position(state, id)
                && let Some(closer) = state.players.get(&connection).map(closer_of)
            {
                state
                    .level_blocks()
                    .post_game_event(GameEvent::CONTAINER_CLOSE, at, &closer);
            }
            return;
        }
    }
    let menu = match crafter_keys {
        Some((keys, grid)) => {
            let data = CrafterData::of(&keys);
            state.containers.crafters.insert(
                connection,
                CrafterView {
                    container_id,
                    data: Arc::clone(&data),
                },
            );
            crafter_menu::new_menu(container_id, data, &grid)
        }
        None => data_menu(
            state,
            connection,
            container_id,
            request.menu,
            data_values,
            jukebox_source,
        ),
    };
    let menu_type = menu.logic.menu_type().unwrap_or_default();
    if counted {
        let mark = state.outbox_len();
        let opener = state
            .players
            .get(&connection)
            .map(|player| plank_game::entity::EntityRef::Player(player.entity_id()));
        {
            let mut world = state.level_blocks();
            for pos in request.target.positions() {
                openers::start_open(&mut world, pos, range, opener);
            }
        }
        // `playSound` sends at once: the open sound reaches the opener before `open_screen`.
        state.drain_phase_outbox(mark);
    }
    let mut out = MenuOutput::default();
    close_previous_menu(state, connection, &mut out);
    let level = state.world.level;
    let chest_vehicle = entity
        .and_then(|id| chest_vehicle_position(state, id))
        .map(|at| ChestVehicle { level, at });
    state.containers.viewers.insert(
        connection,
        Viewing {
            container_id,
            target: request.target,
            generations,
            counted,
            chest_vehicle,
        },
    );
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let menu_state = player_state(player);
    let inv = player.inventory_mut();
    inv.menus
        .set_open(menu, &mut inv.items, None, &menu_state, &mut out);
    deliver_now(state, connection, out);
    if let Some(player) = state.players.get_mut(&connection) {
        player.send(&OpenScreen {
            container_id: VarInt(container_id),
            menu_type: VarInt(menu_type),
            title: request.title,
        });
    }
    if let Some(stat) = open_stat {
        state.award_stat(connection, plank_game::stat::StatKey::custom(stat), 1);
    }
    let mut out = MenuOutput::default();
    with_menus(state, connection, |menus, items, external, _| {
        menus.send_all_data(items, external, &mut out);
    });
    deliver_now(state, connection, out);
}

/// Opens a chest boat's menu (M11d BT), like a container block: the boat's own 27 slots are
/// lent to a three-row chest menu, the previous menu closes, then `open_screen`
/// (`container.chest`, or the boat's custom name) and the full content. Nothing when the
/// record has no container; a pending loot table is rolled by the opening, a spectator is
/// told it cannot open one.
pub(crate) fn open_chest_boat(state: &mut ServerState, connection: ConnectionId, id: i32) {
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    let spectator = player.is_spectator();
    let (custom_name, loot) = {
        let Some(entity) = state.block_changes.context.entities.get(id) else {
            return;
        };
        let EntityKind::Vehicle(vehicle) = &entity.kind else {
            return;
        };
        let VehicleData::Boat(data) = &vehicle.data else {
            return;
        };
        let Some(container) = &data.container else {
            return;
        };
        (
            entity.base.custom_name.clone(),
            container.loot_table.is_some(),
        )
    };
    if loot && spectator {
        if let Some(player) = state.players.get_mut(&connection) {
            player.inventory_mut().menus.next_container_id();
            player.send(&SystemChat {
                content: TextComponent::translatable("container.spectatorCantOpen", Vec::new())
                    .color(TextColor::Named(NamedColor::Red)),
                overlay: true,
            });
        }
        return;
    }
    let title = custom_name
        .and_then(|tag| {
            plank_items::components::text::decode_component(&plank_items::ops::NbtOps, &tag, 0).ok()
        })
        .unwrap_or_else(|| TextComponent::translatable("container.chest", Vec::new()));
    open(
        state,
        connection,
        OpenRequest {
            kind: ContainerKind::Chest,
            target: Target::Entity { id },
            menu: MenuKind::Generic9x3,
            title,
        },
    );
}

/// Opens a mount's inventory screen (`ServerPlayer.openHorseInventory`): the previous menu
/// closes, the mount's menu (saddle, body armour, no chest for a plain horse or camel) opens
/// over the player's inventory, then the mount screen packet and the full content.
pub(crate) fn open_mount_screen(state: &mut ServerState, connection: ConnectionId, mount: i32) {
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let container_id = player.inventory_mut().menus.next_container_id();
    let (menu, columns) = {
        let Some(entity) = state.block_changes.context.entities.get(mount) else {
            return;
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            return;
        };
        let columns = plank_game::entity::mob::kinds::horse::mount_columns(mob);
        (
            plank_game::entity::mob::kinds::horse::mount_menu(
                mob,
                entity.base.type_id,
                container_id,
                columns,
            ),
            columns,
        )
    };
    let mut out = MenuOutput::default();
    close_previous_menu(state, connection, &mut out);
    state.containers.mounts.insert(
        connection,
        MountView {
            container_id,
            mount,
            columns,
        },
    );
    if !state.players.contains_key(&connection) {
        return;
    }
    // The mount's chest is the menu's external storage while it opens and works.
    let mut chest = mount_chest(state, mount, columns);
    let Some(player) = state.players.get_mut(&connection) else {
        put_mount_chest(state, mount, columns, &chest);
        return;
    };
    let menu_state = player_state(player);
    let inv = player.inventory_mut();
    inv.menus.set_open(
        menu,
        &mut inv.items,
        Some(&mut chest),
        &menu_state,
        &mut out,
    );
    put_mount_chest(state, mount, columns, &chest);
    deliver_now(state, connection, out);
    if let Some(player) = state.players.get_mut(&connection) {
        player.send(&MountScreenOpen {
            container_id: VarInt(container_id),
            inventory_columns: VarInt(i32::try_from(columns).unwrap_or(0)),
            entity_id: mount,
        });
    }
    let mut out = MenuOutput::default();
    with_menus(state, connection, |menus, items, external, _| {
        menus.send_all_data(items, external, &mut out);
    });
    deliver_now(state, connection, out);
}

/// Announces the equipment the click `input` changed through a mount screen.
pub(crate) fn announce_mount_equipment(state: &mut ServerState, input: ClickInput) {
    for change in std::mem::take(&mut state.containers.mount_changes) {
        let EquipmentChange {
            mount,
            slot,
            old,
            new,
        } = change;
        if !old.is_same_item_same_components(&new) {
            let mut world = state.level_blocks();
            announce_screen_change(&mut world, mount, slot, &old, &new, removal_posts(input));
        }
    }
}

/// How often a saddle or armour taken out of a mount screen by `input` is announced. A shift
/// click empties the worn stack in place, so nothing sees a change; a number key replaces the
/// slot with the stack still worn, so both the slot and the mount see it.
const fn removal_posts(input: ClickInput) -> u8 {
    match input {
        ClickInput::QuickMove => 0,
        ClickInput::Swap => 2,
        _ => 1,
    }
}

/// The furnace menu type of `kind`; `None` for the other menus.
const fn furnace_menu_type(kind: MenuKind) -> Option<&'static str> {
    match kind {
        MenuKind::Furnace => Some("minecraft:furnace"),
        MenuKind::Smoker => Some("minecraft:smoker"),
        MenuKind::BlastFurnace => Some("minecraft:blast_furnace"),
        _ => None,
    }
}

/// The menu of `kind` with window id `container_id`: a furnace's or brewing stand's shows
/// `values` (its live keys) through a [`DataView`] registered for `connection`; a furnace's
/// result slot awards the furnace's used recipes to the player's recipe book (D26).
fn data_menu(
    state: &mut ServerState,
    connection: ConnectionId,
    container_id: i32,
    kind: MenuKind,
    values: Option<[i32; 4]>,
    jukebox: Option<(BlockPos, u64)>,
) -> Menu {
    match values.filter(|_| kind.has_data()) {
        Some(values) => {
            // A jukebox menu has one data slot; the furnaces' four values stay whole.
            let data = if kind == MenuKind::Jukebox {
                SharedData::new(&values[..1])
            } else {
                SharedData::new(&values)
            };
            let furnace = furnace_menu_type(kind).zip(
                state
                    .players
                    .get(&connection)
                    .map(|player| FurnaceAwards::new(player.recipes().ctx.clone())),
            );
            let menu = match &furnace {
                Some((menu_type, awards)) => furnace_menu::new_menu_with_awards(
                    container_id,
                    menu_type,
                    Arc::clone(&data),
                    awards.clone(),
                ),
                None => kind.new_menu_with(container_id, Arc::clone(&data)),
            };
            state.containers.data_views.insert(
                connection,
                DataView {
                    container_id,
                    data,
                    awards: furnace.map(|(_, awards)| awards),
                    jukebox,
                },
            );
            menu
        }
        None => kind.new_menu(container_id),
    }
}

/// `player` as the source of what closing its menu tells the game.
fn closer_of(player: &Player) -> GameEventContext {
    GameEventContext::of(EntityRef::Player(player.entity_id())).with_flags(SourceFlags {
        spectator: player.is_spectator(),
        stepping_carefully: player.shift_key_down(),
        dampens_vibrations: false,
    })
}

/// Where the chest minecart or chest boat `id` is; `None` for any other entity (a hopper
/// minecart's menu tells the game nothing).
fn chest_vehicle_position(state: &ServerState, id: i32) -> Option<Vec3> {
    let entity = state.block_changes.context.entities.get(id)?;
    let EntityKind::Vehicle(vehicle) = &entity.kind else {
        return None;
    };
    matches!(
        vehicle.kind,
        VehicleKind::Boat { chest: true, .. } | VehicleKind::Minecart(MinecartKind::Chest)
    )
    .then_some(entity.base.pos)
}

/// Remembers where the chest vehicle behind `connection`'s menu is: its `container_close` is
/// posted there even once the vehicle is gone.
fn follow_chest_vehicle(state: &mut ServerState, connection: ConnectionId) {
    let Some(at) = state
        .containers
        .viewers
        .get(&connection)
        .and_then(|viewing| viewing.target.entity())
        .and_then(|id| chest_vehicle_position(state, id))
    else {
        return;
    };
    let level = state.world.level;
    if let Some(vehicle) = state
        .containers
        .viewers
        .get_mut(&connection)
        .and_then(|viewing| viewing.chest_vehicle.as_mut())
        && vehicle.level == level
    {
        vehicle.at = at;
    }
}

/// `interact` and `openCustomInventoryScreen` of a chest vehicle: runs `open` and, when that
/// gave the player the menu of the chest vehicle `id`, posts `container_open` at it and angers
/// the piglins that see the player.
pub(crate) fn open_and_announce(
    state: &mut ServerState,
    connection: ConnectionId,
    id: i32,
    open: impl FnOnce(&mut ServerState),
) {
    let before = state.players.get(&connection).and_then(open_container_id);
    open(state);
    let opened = state
        .containers
        .viewers
        .get(&connection)
        .is_some_and(|viewing| {
            viewing.target.entity() == Some(id) && Some(viewing.container_id) != before
        });
    if opened && let Some(at) = chest_vehicle_position(state, id) {
        state.post_player_game_event(connection, GameEvent::CONTAINER_OPEN, at, None);
        if let Some(player) = state.players.get(&connection).map(Player::entity_id) {
            let mut world = state.level_blocks();
            plank_game::entity::mob::kinds::piglin::anger_nearby_piglins(&mut world, player, true);
        }
    }
}

/// `stopOpen` of what `viewing` showed: a chest vehicle's `container_close`, or every block
/// (nothing for a block entity that is gone, was replaced or decoded again, like vanilla's
/// `remove` check, nor for a player who was not counted). What it plays (a shulker box's
/// close sound) is sent at once.
fn stop_open(state: &mut ServerState, closer: Option<&GameEventContext>, viewing: &Viewing) {
    if let Some(vehicle) = viewing.chest_vehicle
        && let Some(closer) = closer
        && vehicle.level == state.world.level
    {
        let at = viewing
            .target
            .entity()
            .and_then(|id| chest_vehicle_position(state, id))
            .unwrap_or(vehicle.at);
        state
            .level_blocks()
            .post_game_event(GameEvent::CONTAINER_CLOSE, at, closer);
    }
    if !viewing.counted {
        return;
    }
    let mark = state.outbox_len();
    {
        let mut world = state.level_blocks();
        for (pos, generation) in viewing.blocks() {
            if world.context_ref().block_entities.generation(pos) == Some(generation) {
                openers::stop_open(&mut world, pos, closer.and_then(|context| context.source));
            }
        }
    }
    state.drain_phase_outbox(mark);
}

/// `level.playSound(null, ...)` with a `BLOCKS` sound: sent at once to every player within
/// `16 × max(volume, 1)` blocks, in connection order.
fn play_sound(state: &mut ServerState, name: &str, pos: [f64; 3], volume: f32, pitch: f32) {
    let Some(id) = plank_data::registry::static_registry("minecraft:sound_event")
        .and_then(|registry| registry.id_of(name))
        .and_then(|id| i32::try_from(id).ok())
    else {
        return;
    };
    let packet = Sound {
        sound: SoundEventRef::Registry(id),
        source: VarInt(BLOCKS_SOUND_SOURCE),
        x: sound_coord(pos[0]),
        y: sound_coord(pos[1]),
        z: sound_coord(pos[2]),
        volume,
        pitch,
        seed: state.block_changes.next_seed(),
    };
    let range = 16.0 * f64::from(volume.max(1.0));
    let mut ids: Vec<ConnectionId> = state
        .players
        .iter()
        .filter(|(_, player)| {
            let feet = player.pos();
            let (dx, dy, dz) = (feet.x - pos[0], feet.y - pos[1], feet.z - pos[2]);
            dx * dx + dy * dy + dz * dz < range * range
        })
        .map(|(id, _)| *id)
        .collect();
    ids.sort_unstable();
    for id in ids {
        if let Some(player) = state.players.get_mut(&id) {
            player.send(&packet);
        }
    }
}

/// Forgets the container `connection` viewed if their open menu is no longer its menu, and
/// stops it (`removed` → `stopOpen`).
fn reconcile(state: &mut ServerState, connection: ConnectionId) {
    let Some(viewing) = state.containers.viewers.get(&connection).copied() else {
        return;
    };
    let open = state.players.get(&connection).and_then(open_container_id);
    if open == Some(viewing.container_id) {
        return;
    }
    state.containers.viewers.remove(&connection);
    forget_crafter(state, connection, &viewing);
    let closer = state.players.get(&connection).map(closer_of);
    stop_open(state, closer.as_ref(), &viewing);
}

/// Forgets the crafter and data views of `viewing` (a menu that closed).
fn forget_crafter(state: &mut ServerState, connection: ConnectionId, viewing: &Viewing) {
    if crafter_view(&state.containers, connection, viewing).is_some() {
        state.containers.crafters.remove(&connection);
    }
    if state
        .containers
        .data_views
        .get(&connection)
        .is_some_and(|view| view.container_id == viewing.container_id)
    {
        state.containers.data_views.remove(&connection);
    }
}

/// After the client closed its menu (`handleContainerClose`, once the menu is closed): the
/// container's `stopOpen` (Paper's delayed close; a shulker box's lid and close sound) and the
/// mount view of a closed mount screen.
pub(crate) fn menu_closed(state: &mut ServerState, connection: ConnectionId) {
    reconcile(state, connection);
    super::village::merchant::menu_closed(state, connection);
    super::workstations::forget(state, connection);
    let open = state.players.get(&connection).and_then(open_container_id);
    if state
        .containers
        .mounts
        .get(&connection)
        .is_some_and(|view| open != Some(view.container_id))
    {
        state.containers.mounts.remove(&connection);
    }
}

/// Before the quit save: a leaving player's open container menu closes (the carried stack is
/// dropped: the player is gone) and the container stops counting them. `player` was already
/// taken out of the player map.
pub(crate) fn player_left(state: &mut ServerState, connection: ConnectionId, player: &mut Player) {
    state.containers.crafters.remove(&connection);
    state.containers.data_views.remove(&connection);
    state.containers.stations.remove(&connection);
    super::village::merchant::player_left(state, connection, player);
    state.containers.mounts.remove(&connection);
    let Some(viewing) = state.containers.viewers.remove(&connection) else {
        return;
    };
    if open_container_id(player) == Some(viewing.container_id) {
        let mut menu_state = player_state(player);
        menu_state.present = false;
        let mut out = MenuOutput::default();
        let positions = {
            let inv = player.inventory_mut();
            let ((), positions) = run_lent(
                &mut state.block_changes,
                Some(viewing),
                None,
                &mut inv.ender,
                |external, _random| {
                    inv.menus
                        .close(&mut inv.items, external, &menu_state, &mut out);
                },
            );
            positions
        };
        // The connection is gone: only the drops matter.
        out.packets.clear();
        deliver_to(player, &mut state.block_changes.context.events, out);
        commit(state, &positions);
    }
    stop_open(state, Some(&closer_of(player)), &viewing);
}

/// The players with a container menu open, as the opener rechecks of the block world see them
/// (M9 design D17): built each time the server creates a `LevelBlocks`, in connection order.
/// Spectators are left out (`hasContainerOpen`).
pub(crate) fn viewer_snapshot(
    containers: &Containers,
    players: &FxHashMap<ConnectionId, Player>,
    level: plank_ports::LevelId,
) -> Vec<ContainerViewer> {
    let mut viewers: Vec<(ConnectionId, ContainerViewer)> = containers
        .viewers
        .iter()
        .filter_map(|(&connection, viewing)| {
            let player = players.get(&connection)?;
            if player.level() != level
                || player.is_spectator()
                || open_container_id(player) != Some(viewing.container_id)
            {
                return None;
            }
            let (target, other_half) = match viewing.target {
                Target::Block { first, second } => (first, second),
                Target::EnderChest { pos } => (pos, None),
                // A container entity is not a block opener recheck.
                Target::Entity { .. } => return None,
            };
            Some((
                connection,
                ContainerViewer {
                    entity_id: player.entity_id(),
                    target,
                    other_half,
                    eyes: eyes(player),
                    interaction_range: interaction_range(player),
                },
            ))
        })
        .collect();
    viewers.sort_unstable_by_key(|(connection, _)| *connection);
    viewers.into_iter().map(|(_, viewer)| viewer).collect()
}

/// Closes the mount screens whose `stillValid` no longer holds, after the menu broadcasts.
fn close_invalid_mount_menus(state: &mut ServerState) {
    let mut connections: Vec<ConnectionId> = state
        .containers
        .mounts
        .keys()
        .copied()
        .filter(|connection| !state.is_parked(*connection))
        .collect();
    connections.sort_unstable();
    for connection in connections {
        if still_valid(state, connection) {
            continue;
        }
        let Some(player) = state.players.get(&connection) else {
            continue;
        };
        let menu_state = player_state(player);
        let mut out = MenuOutput::default();
        with_menus(state, connection, |menus, items, external, _| {
            menus.close_open(items, external, &menu_state, &mut out);
        });
        deliver_now(state, connection, out);
        state.containers.mounts.remove(&connection);
    }
}

/// D7 step 6b, after the menu broadcasts; see the module documentation. Then releases the
/// store's detached entries and logs what the store could not do quietly.
pub(crate) fn tick(state: &mut ServerState) {
    // M12: the viewers in the level being ticked (a parked player's menu waits for its own
    // level's tick).
    let mut viewers: Vec<ConnectionId> = state
        .containers
        .viewers
        .keys()
        .copied()
        .filter(|connection| !state.is_parked(*connection))
        .collect();
    viewers.sort_unstable();
    for &connection in &viewers {
        follow_chest_vehicle(state, connection);
        reconcile(state, connection);
    }
    // `if (!containerMenu.stillValid(player)) closeContainer()`.
    for connection in viewers {
        if !state.containers.viewers.contains_key(&connection) || still_valid(state, connection) {
            continue;
        }
        let Some(player) = state.players.get(&connection) else {
            continue;
        };
        let menu_state = player_state(player);
        let mut out = MenuOutput::default();
        with_menus(state, connection, |menus, items, external, _| {
            menus.close_open(items, external, &menu_state, &mut out);
        });
        deliver_now(state, connection, out);
        reconcile(state, connection);
    }
    close_invalid_mount_menus(state);
    // The merchant menus: replaced sessions are forgotten, invalid ones closed (M11e ME).
    super::village::merchant::tick(state);
    super::workstations::tick(state);
    // The menus that showed invalidated block entities are closed now.
    let store = &mut state.block_changes.context.block_entities;
    store.clear_detached();
    for warning in store.take_warnings() {
        match warning {
            StoreWarning::LockedStacks { pos, count } => warn!(
                "{count} item stack(s) in the container at {pos} could not be decoded; they are \
                 kept as stored and cannot be moved"
            ),
            StoreWarning::EncodeFailed { pos, error } => {
                warn!("Failed to encode the block entity at {pos}: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests;
