//! The live block-entity store (M9 design D15): the decoded state of block entities, kept as
//! long as the level in [`WorldContext::block_entities`](crate::world::WorldContext).
//!
//! # Life cycle
//!
//! An entry is decoded lazily on first access ([`ensure`]) from the block entity's NBT, when
//! the block entity's type is the one the block at its position expects; nothing is decoded at
//! load. A whole chunk's entries are dropped when it unloads ([`BlockEntityStore::unload_chunk`],
//! phase 5b). Each decode gets a new generation: menus remember the generations they opened
//! (D16), so a menu whose block entity was decoded again is no longer valid.
//!
//! # Invalidation contract
//!
//! The raw [`BlockWorld`] mutators `block_entity_mut`, `put_block_entity` and
//! `take_block_entity` drop the live entry at their position
//! ([`BlockEntityStore::invalidate`]) in both implementations, so `set_block`'s block-entity
//! removal and creation, `/setblock` NBT merges and placement components invalidate it. The
//! store writes the NBT itself with the entry taken out of the map ([`write_through`]).
//!
//! An invalidated entry is not lost at once: like vanilla's removed block-entity object, which
//! an open menu keeps showing until `stillValid` closes it, it stays *detached*, reachable by
//! its generation ([`BlockEntityStore::take_detached`]), until the application releases the
//! detached entries after its menu validity pass ([`BlockEntityStore::clear_detached`]).
//! Nothing is written through from a detached entry.
//!
//! # Write-through
//!
//! Every committed change re-encodes the keys the kind owns into the NBT at once ([`commit`]):
//! `Items` for containers (with `items_tag`'s rules, locked slots included), the moving
//! piston's and the crafter's keys through their own encoders. Saves, autosaves, drops, chunk
//! packets and Paper therefore always read current data, and saving needs no flush. Opener
//! counters and shulker lids are transient, as in vanilla.
//!
//! A commit then replays `updateNeighbourForOutputSignal` once per `setChanged` the change
//! counted ([`ContainerContents::changes`]), unless the block is air: comparators hear a menu
//! click inside the click handler (spike S9).
//!
//! Block entities without container slots (campfires, jukeboxes, lecterns) count their
//! `setChanged` calls in the store instead ([`BlockEntityStore::set_changed`]); a commit
//! replays both counts.
//!
//! # Ticking block entities (M9b design D23)
//!
//! The M9b kinds' live structs, codecs and tickers live in their modules: [`furnace`],
//! [`brewing`], [`campfire`], [`hopper`] (D23), [`jukebox`], [`lectern`], [`gateway`] and
//! [`shulker`] (D35); [`crate::world::be_tickers::dispatch`] runs their tickers. The store
//! keeps furnaces, smokers and blast furnaces ([`LiveState::Furnace`]), brewing stands
//! ([`LiveState::Brewing`]), campfires ([`LiveState::Campfire`]), hoppers
//! ([`LiveState::Hopper`]), jukeboxes ([`LiveState::Jukebox`]) and lecterns
//! ([`LiveState::Lectern`]); shelves are plain containers.
//!
//! **The dirty rule.** Vanilla marks a chunk unsaved only through `setChanged`: a furnace's
//! timers or a hopper's cooldown change every tick without it, so a save writes them only
//! when the chunk is saved for another reason (spike S2). A ticker runs inside
//! [`with_live_ticking`]: a tick that counted a `setChanged` commits as above (the chunk
//! becomes unsaved, comparators hear it); a tick that only changed the entry's keys writes
//! them through quietly ([`quiet_write_through`], `BlockWorld::block_entity_quiet_mut`): the
//! NBT is current, the live entry stays and the chunk keeps its saved state. Brewing stands
//! and campfires call `setChanged` on every working tick, so their chunks stay unsaved.
//!
//! **Kind-aware lending.** A furnace's `setItem` applies the slot-0 rule
//! ([`furnace::FurnaceSlots`]): whoever writes its slots borrows them through
//! [`Live::storage`] (menus) or `container::insert` (hoppers, droppers, crafters). Every other
//! container lends its contents as they are.

pub mod beacon;
pub mod beehive;
pub mod brewing;
pub mod brushable;
pub mod campfire;
pub mod conduit;
pub mod creaking_heart;
pub mod furnace;
pub mod gateway;
pub mod hopper;
pub mod jukebox;
pub mod lectern;
pub mod potent_sulfur;
pub mod sculk;
pub mod shulker;
pub mod spawner;
pub mod template;
pub mod trial_spawner;
pub mod vault;

use std::collections::HashMap;

use plank_items::ItemSlot;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, ChunkPos, Identifier};
use plank_world::{Chunk, LocalPos};
use tracing::warn;

use self::beehive::BeehiveLive;
use self::brewing::BrewingLive;
use self::campfire::CampfireLive;
use self::furnace::{FurnaceLive, FurnaceSlots};
use self::hopper::HopperLive;
use self::jukebox::JukeboxLive;
use self::lectern::LecternLive;
use crate::container::block_entity::{ContainerContents, write_items};
use crate::container::openers::{OpenersCounter, ShulkerLid};
use crate::container::{ChestCombine, ContainerKind, resolve_chest};
use crate::menu::Storage;
use crate::piston::moving::MovingPiston;
use crate::redstone::analog::fill_signal;
use crate::redstone::crafter::CrafterLive;
use crate::world::{BlockWorld, block_id};

/// One live block entity.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    /// Its `minecraft:block_entity_type` registry id.
    pub kind: u32,
    /// Changes whenever the entry is decoded again (menus compare it, D16).
    pub generation: u64,
    /// The decoded state.
    pub state: LiveState,
}

/// The decoded state of a live block entity.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveState {
    /// Chests of every kind, trapped chests, barrels, shulker boxes, dispensers, droppers and
    /// hoppers.
    Container(ContainerLive),
    /// An ender chest's opener counter (its items are the player's).
    EnderChest(OpenersCounter),
    /// A moving piston (package R6).
    MovingPiston(MovingPiston),
    /// A crafter: its nine slots (`Items`) and its own keys (package R8).
    Crafter(ContainerLive, CrafterLive),
    /// A furnace, smoker or blast furnace: its three slots and its timers (M9b D23).
    Furnace(ContainerLive, FurnaceLive),
    /// A brewing stand: its five slots and its counts.
    Brewing(ContainerLive, BrewingLive),
    /// A campfire or soul campfire (its four slots are its own keys).
    Campfire(CampfireLive),
    /// A hopper: its five slots and its transfer cooldown.
    Hopper(ContainerLive, HopperLive),
    /// A jukebox (package ST).
    Jukebox(JukeboxLive),
    /// A lectern (package ST).
    Lectern(LecternLive),
    /// A bell (package BL): its shake and resonance.
    Bell(crate::village::bell::BellResonance),
    /// A beehive or bee nest: its occupants and flower position (M11d BE).
    Beehive(BeehiveLive),
    /// A creaking heart (M11c2 CK).
    CreakingHeart(creaking_heart::CreakingHeartLive),
    /// A sculk sensor, shrieker or catalyst (M11c2 SC).
    Sculk(sculk::SculkLive),
    /// A brushable block (suspicious sand or gravel): its item, hit direction and
    /// brush counters.
    Brushable(brushable::BrushableLive),
}

/// A live entry's slots lent to a writer (D23's kind-aware lending): a furnace applies the
/// slot-0 rule, every other container is its contents.
#[derive(Debug)]
pub enum LiveStorage<'a> {
    /// A container's contents as they are.
    Plain(&'a mut ContainerContents),
    /// A furnace's slots.
    Furnace(FurnaceSlots<'a>),
}

impl Storage for LiveStorage<'_> {
    fn size(&self) -> usize {
        match self {
            Self::Plain(contents) => contents.size(),
            Self::Furnace(slots) => slots.size(),
        }
    }

    fn get(&self, index: usize) -> &ItemSlot {
        match self {
            Self::Plain(contents) => contents.get(index),
            Self::Furnace(slots) => slots.get(index),
        }
    }

    fn set(&mut self, index: usize, slot: ItemSlot) {
        match self {
            Self::Plain(contents) => contents.set(index, slot),
            Self::Furnace(slots) => slots.set(index, slot),
        }
    }

    fn set_in_place(&mut self, index: usize, slot: ItemSlot) {
        match self {
            Self::Plain(contents) => contents.set_in_place(index, slot),
            Self::Furnace(slots) => slots.set_in_place(index, slot),
        }
    }

    fn set_changed(&mut self) {
        match self {
            Self::Plain(contents) => contents.set_changed(),
            Self::Furnace(slots) => slots.set_changed(),
        }
    }

    fn remove_item(&mut self, index: usize, rest: ItemSlot) {
        match self {
            Self::Plain(contents) => contents.remove_item(index, rest),
            Self::Furnace(slots) => slots.remove_item(index, rest),
        }
    }

    fn data_slots(&self) -> Option<Vec<i32>> {
        match self {
            Self::Plain(_) => None,
            Self::Furnace(slots) => slots.data_slots(),
        }
    }
}

/// A container's live state.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerLive {
    /// The slots, with the `setChanged` count since the last commit
    /// ([`ContainerContents::changes`]).
    pub contents: ContainerContents,
    /// Chests, barrels: who has it open.
    pub openers: Option<OpenersCounter>,
    /// Shulker boxes: the lid.
    pub lid: Option<ShulkerLid>,
}

impl Live {
    /// The container slots, for containers, crafters, furnaces, brewing stands and hoppers.
    pub fn contents(&self) -> Option<&ContainerContents> {
        match &self.state {
            LiveState::Container(container)
            | LiveState::Crafter(container, _)
            | LiveState::Furnace(container, _)
            | LiveState::Brewing(container, _)
            | LiveState::Hopper(container, _) => Some(&container.contents),
            _ => None,
        }
    }

    /// The container slots, mutable, for containers, crafters, furnaces, brewing stands and
    /// hoppers (no write-through: the caller commits). Writers that must obey a kind's
    /// `setItem` rules use [`Live::storage`].
    pub fn contents_mut(&mut self) -> Option<&mut ContainerContents> {
        match &mut self.state {
            LiveState::Container(container)
            | LiveState::Crafter(container, _)
            | LiveState::Furnace(container, _)
            | LiveState::Brewing(container, _)
            | LiveState::Hopper(container, _) => Some(&mut container.contents),
            _ => None,
        }
    }

    /// The container slots lent kind-aware (D23): a furnace's through its slot-0 rule, the
    /// others' as they are. `None` for kinds without container slots. A crafter's grid is
    /// lent by its owner (its disabled slots).
    pub fn storage(&mut self) -> Option<LiveStorage<'_>> {
        let kind = self.kind;
        match &mut self.state {
            LiveState::Furnace(container, keys) => Some(LiveStorage::Furnace(FurnaceSlots {
                contents: &mut container.contents,
                keys,
                recipe_type: furnace::recipe_type(kind),
            })),
            LiveState::Container(container)
            | LiveState::Crafter(container, _)
            | LiveState::Brewing(container, _)
            | LiveState::Hopper(container, _) => Some(LiveStorage::Plain(&mut container.contents)),
            _ => None,
        }
    }

    /// The opener counter of chests, barrels and ender chests.
    pub fn openers(&self) -> Option<&OpenersCounter> {
        match &self.state {
            LiveState::Container(container) => container.openers.as_ref(),
            LiveState::EnderChest(counter) => Some(counter),
            _ => None,
        }
    }

    /// The opener counter, mutable.
    pub fn openers_mut(&mut self) -> Option<&mut OpenersCounter> {
        match &mut self.state {
            LiveState::Container(container) => container.openers.as_mut(),
            LiveState::EnderChest(counter) => Some(counter),
            _ => None,
        }
    }

    /// A shulker box's lid.
    pub fn lid(&self) -> Option<&ShulkerLid> {
        match &self.state {
            LiveState::Container(container) => container.lid.as_ref(),
            _ => None,
        }
    }

    /// A shulker box's lid, mutable.
    pub fn lid_mut(&mut self) -> Option<&mut ShulkerLid> {
        match &mut self.state {
            LiveState::Container(container) => container.lid.as_mut(),
            _ => None,
        }
    }

    /// Clears and returns the `setChanged` count since the last commit.
    fn take_changes(&mut self) -> u32 {
        self.contents_mut()
            .map_or(0, ContainerContents::take_changes)
    }

    /// Writes the keys this kind owns into `nbt`.
    fn encode(&self, nbt: &mut Compound) -> Result<(), String> {
        let omit_empty = layout(self.kind).is_some_and(|layout| layout.omit_empty);
        let items = |nbt: &mut Compound, container: &ContainerLive| {
            write_items(nbt, &container.contents, omit_empty).map_err(|e| e.to_string())
        };
        match &self.state {
            LiveState::Container(container) => items(nbt, container),
            LiveState::Crafter(container, crafter) => {
                items(nbt, container)?;
                crafter.encode(nbt);
                Ok(())
            }
            LiveState::Furnace(container, keys) => {
                items(nbt, container)?;
                keys.encode(nbt);
                Ok(())
            }
            LiveState::Brewing(container, keys) => {
                items(nbt, container)?;
                keys.encode(nbt);
                Ok(())
            }
            LiveState::Hopper(container, keys) => {
                items(nbt, container)?;
                keys.encode(nbt);
                Ok(())
            }
            LiveState::Campfire(campfire) => campfire.encode(nbt).map_err(|e| e.to_string()),
            LiveState::Jukebox(jukebox) => {
                jukebox.encode(nbt);
                Ok(())
            }
            LiveState::Lectern(lectern) => {
                lectern.encode(nbt);
                Ok(())
            }
            LiveState::MovingPiston(piston) => {
                piston.encode(nbt);
                Ok(())
            }
            // The bell owns no saved keys: its shake and resonance are transient.
            LiveState::Bell(_) | LiveState::EnderChest(_) => Ok(()),
            LiveState::Beehive(hive) => {
                hive.encode(nbt);
                Ok(())
            }
            LiveState::CreakingHeart(heart) => {
                heart.encode(nbt);
                Ok(())
            }
            LiveState::Sculk(sculk) => {
                sculk.encode(nbt);
                Ok(())
            }
            LiveState::Brushable(brushable) => {
                brushable.encode(nbt);
                Ok(())
            }
        }
    }
}

/// Something the store could not do quietly; the application logs these
/// ([`BlockEntityStore::take_warnings`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreWarning {
    /// Entries of a container's `Items` could not be decoded: they stay locked in their slots.
    LockedStacks {
        /// The container.
        pos: BlockPos,
        /// How many entries.
        count: usize,
    },
    /// A write-through failed to encode: the NBT keeps its previous value.
    EncodeFailed {
        /// The block entity.
        pos: BlockPos,
        /// What failed.
        error: String,
    },
}

/// The level's live block entities; see the module documentation.
#[derive(Debug, Clone, Default)]
pub struct BlockEntityStore {
    entries: HashMap<ChunkPos, HashMap<LocalPos, Live>>,
    next_generation: u64,
    warnings: Vec<StoreWarning>,
    /// Invalidated entries by generation, with their position, until released.
    detached: HashMap<u64, (BlockPos, Live)>,
    /// `setChanged` calls of block entities without container slots, until committed.
    set_changes: HashMap<BlockPos, u32>,
    /// Block entities removed from a position, counted until the chunk unloads.
    removals: HashMap<BlockPos, u64>,
}

fn local(pos: BlockPos) -> LocalPos {
    LocalPos::from_block(pos.x, pos.y, pos.z)
}

impl BlockEntityStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// The live entry at `pos`, if decoded (no write-through: for lending).
    pub fn get(&self, pos: BlockPos) -> Option<&Live> {
        self.entries.get(&pos.chunk())?.get(&local(pos))
    }

    /// The live entry at `pos`, mutable, if decoded (no write-through: for lending; the
    /// caller [`commit`]s).
    pub fn get_mut(&mut self, pos: BlockPos) -> Option<&mut Live> {
        self.entries.get_mut(&pos.chunk())?.get_mut(&local(pos))
    }

    /// Counts the removal of the block entity at `pos` (`take_block_entity`): whoever
    /// remembered the one there knows it is gone.
    pub fn note_removed(&mut self, pos: BlockPos) {
        *self.removals.entry(pos).or_default() += 1;
    }

    /// How many block entities were removed from `pos` since its chunk loaded.
    pub fn removals(&self, pos: BlockPos) -> u64 {
        self.removals.get(&pos).copied().unwrap_or(0)
    }

    /// The generation of the live entry at `pos`.
    pub fn generation(&self, pos: BlockPos) -> Option<u64> {
        self.get(pos).map(|live| live.generation)
    }

    /// The opener count of the chest, barrel or ender chest at `pos` (0 when it is not live:
    /// counts are transient). The trapped chest's signal reads it.
    pub fn opener_count(&self, pos: BlockPos) -> i32 {
        self.get(pos)
            .and_then(Live::openers)
            .map_or(0, OpenersCounter::count)
    }

    /// The lid of the shulker box at `pos`, when it is live.
    pub fn shulker_lid(&self, pos: BlockPos) -> Option<&ShulkerLid> {
        self.get(pos).and_then(Live::lid)
    }

    /// Takes the live entry at `pos` out of the store (to lend it while the world is used
    /// elsewhere); [`BlockEntityStore::put`] returns it.
    pub fn take(&mut self, pos: BlockPos) -> Option<Live> {
        let chunk = self.entries.get_mut(&pos.chunk())?;
        let live = chunk.remove(&local(pos));
        if chunk.is_empty() {
            self.entries.remove(&pos.chunk());
        }
        live
    }

    /// Puts a live entry (back) at `pos`.
    pub fn put(&mut self, pos: BlockPos, live: Live) {
        self.entries
            .entry(pos.chunk())
            .or_default()
            .insert(local(pos), live);
    }

    /// Drops the live entry at `pos` (the raw block-entity mutators call it); it stays
    /// detached until [`BlockEntityStore::clear_detached`].
    pub fn invalidate(&mut self, pos: BlockPos) {
        self.set_changes.remove(&pos);
        if let Some(live) = self.take(pos) {
            self.detached.insert(live.generation, (pos, live));
        }
    }

    /// Counts a `setChanged` of the block entity at `pos` (live or lent out), for kinds whose
    /// calls are not counted by container slots (campfires, jukeboxes, lecterns); the next
    /// [`commit`] at `pos` replays it with the slots' count.
    pub fn set_changed(&mut self, pos: BlockPos) {
        let count = self.set_changes.entry(pos).or_default();
        *count = count.saturating_add(1);
    }

    /// Clears and returns the `setChanged` count [`BlockEntityStore::set_changed`] kept for
    /// `pos`.
    fn take_set_changes(&mut self, pos: BlockPos) -> u32 {
        self.set_changes.remove(&pos).unwrap_or(0)
    }

    /// Takes the detached entry of `generation` (an invalidated entry an open menu may still
    /// show) with its position; [`BlockEntityStore::put_detached`] returns it.
    pub fn take_detached(&mut self, generation: u64) -> Option<(BlockPos, Live)> {
        self.detached.remove(&generation)
    }

    /// Puts a detached entry back.
    pub fn put_detached(&mut self, pos: BlockPos, live: Live) {
        self.detached.insert(live.generation, (pos, live));
    }

    /// Forgets the detached entries (the application calls it once the menus that showed them
    /// were closed).
    pub fn clear_detached(&mut self) {
        self.detached.clear();
    }

    /// Drops every live entry of `chunk` (it unloads).
    pub fn unload_chunk(&mut self, chunk: ChunkPos) {
        self.entries.remove(&chunk);
        self.set_changes.retain(|pos, _| pos.chunk() != chunk);
        self.removals.retain(|pos, _| pos.chunk() != chunk);
    }

    /// The next generation number.
    pub fn next_generation(&mut self) -> u64 {
        self.next_generation += 1;
        self.next_generation
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.entries.values().map(HashMap::len).sum()
    }

    /// Whether no entry is live.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Takes what the store could not do quietly since the last call.
    pub fn take_warnings(&mut self) -> Vec<StoreWarning> {
        std::mem::take(&mut self.warnings)
    }
}

/// How a container block entity type is decoded and encoded.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent per-type traits of vanilla's container classes"
)]
struct ContainerLayout {
    size: usize,
    openers: bool,
    lid: bool,
    /// An empty `Items` list is left out (shulker boxes).
    omit_empty: bool,
    /// `setItem` counts as a `setChanged` (all but hoppers).
    set_counts: bool,
}

/// The container layout of block entity type `kind`, `None` for the other types.
fn layout(kind: u32) -> Option<ContainerLayout> {
    let name = plank_items::registry::entry_of("minecraft:block_entity_type", kind)?;
    let plain = |size| ContainerLayout {
        size,
        openers: false,
        lid: false,
        omit_empty: false,
        set_counts: true,
    };
    Some(match name {
        "minecraft:chest" | "minecraft:trapped_chest" | "minecraft:barrel" => ContainerLayout {
            openers: true,
            ..plain(27)
        },
        "minecraft:shulker_box" => ContainerLayout {
            lid: true,
            omit_empty: true,
            ..plain(27)
        },
        "minecraft:dispenser" | "minecraft:dropper" | "minecraft:crafter" => plain(9),
        "minecraft:hopper" => ContainerLayout {
            set_counts: false,
            ..plain(hopper::SLOTS)
        },
        "minecraft:furnace" | "minecraft:smoker" | "minecraft:blast_furnace" => {
            plain(furnace::SLOTS)
        }
        "minecraft:brewing_stand" => plain(brewing::SLOTS),
        _ => return None,
    })
}

/// Decodes a block entity of type `kind` at `pos`: its live state and the number of locked
/// stacks.
fn decode(kind: u32, nbt: &Compound, pos: BlockPos) -> Option<(LiveState, usize)> {
    let name = plank_items::registry::entry_of("minecraft:block_entity_type", kind)?;
    match name {
        "minecraft:ender_chest" => {
            return Some((LiveState::EnderChest(OpenersCounter::default()), 0));
        }
        "minecraft:sculk_sensor"
        | "minecraft:calibrated_sculk_sensor"
        | "minecraft:sculk_shrieker"
        | "minecraft:sculk_catalyst" => {
            return Some((
                LiveState::Sculk(sculk::SculkLive::decode(name, nbt, pos)?),
                0,
            ));
        }
        "minecraft:piston" => {
            return MovingPiston::decode(nbt).map(|piston| (LiveState::MovingPiston(piston), 0));
        }
        "minecraft:campfire" => {
            let (campfire, locked) = CampfireLive::decode_counting(nbt);
            return Some((LiveState::Campfire(campfire), locked));
        }
        "minecraft:jukebox" => return Some((LiveState::Jukebox(JukeboxLive::decode(nbt)), 0)),
        "minecraft:brushable_block" => {
            return Some((
                LiveState::Brushable(brushable::BrushableLive::decode(nbt)),
                0,
            ));
        }
        "minecraft:lectern" => return Some((LiveState::Lectern(LecternLive::decode(nbt)), 0)),
        "minecraft:bell" => {
            return Some((
                LiveState::Bell(crate::village::bell::BellResonance::default()),
                0,
            ));
        }
        "minecraft:beehive" => return Some((LiveState::Beehive(BeehiveLive::decode(nbt)), 0)),
        "minecraft:creaking_heart" => {
            return Some((
                LiveState::CreakingHeart(creaking_heart::CreakingHeartLive::decode(nbt)),
                0,
            ));
        }
        _ => {}
    }
    let layout = layout(kind)?;
    let (mut contents, locked) = ContainerContents::decode(nbt, layout.size);
    if !layout.set_counts {
        contents = contents.without_set_counts();
    }
    let container = ContainerLive {
        contents,
        openers: layout.openers.then(OpenersCounter::default),
        lid: layout.lid.then(ShulkerLid::default),
    };
    let state = match name {
        "minecraft:crafter" => LiveState::Crafter(container, CrafterLive::decode(nbt)),
        "minecraft:furnace" | "minecraft:smoker" | "minecraft:blast_furnace" => {
            LiveState::Furnace(container, FurnaceLive::decode(nbt))
        }
        "minecraft:brewing_stand" => {
            let mut keys = BrewingLive::decode(nbt);
            // `loadAdditional`: a running brew's reagent is the item in slot 3.
            if keys.brew_time > 0 {
                keys.ingredient = container
                    .contents
                    .get(brewing::REAGENT_SLOT)
                    .stack()
                    .map(plank_items::ItemStack::item);
            }
            LiveState::Brewing(container, keys)
        }
        "minecraft:hopper" => LiveState::Hopper(container, HopperLive::decode(nbt)),
        _ => LiveState::Container(container),
    };
    Some((state, locked))
}

/// Creates the block entities a loaded chunk holds packed (`LevelChunk
/// .promotePendingBlockEntity`): a `DUMMY` one fresh from its block, any other from its stored
/// compound. One whose block has no block entity of its type is dropped with a warning; one
/// of an unknown type stays as stored. The chunk is not marked unsaved, as in vanilla.
pub fn promote_pending(chunk: &mut Chunk) {
    if chunk.block_entities().pending().is_empty() {
        return;
    }
    let chunk_pos = chunk.pos();
    for nbt in chunk.block_entities_quiet_mut().take_pending() {
        let local = LocalPos::from_block(
            nbt.int("x").unwrap_or(0),
            nbt.int("y").unwrap_or(0),
            nbt.int("z").unwrap_or(0),
        );
        let pos = BlockPos::new(
            chunk_pos.min_block_x() + i32::from(local.x),
            local.y,
            chunk_pos.min_block_z() + i32::from(local.z),
        );
        let state = chunk.block(usize::from(local.x), local.y, usize::from(local.z));
        let expected = plank_world::expected_block_entity(state);
        let id = nbt.string("id").unwrap_or("").to_owned();
        let entity = if id == "DUMMY" {
            expected.and_then(|kind| {
                crate::blocks::families::block_entity::new_for_block(kind, state, pos)
            })
        } else {
            let kind = Identifier::parse(&id).ok().and_then(|id| {
                plank_data::registry::id_in_version("minecraft:block_entity_type", &id.to_string())
            });
            let Some(kind) = kind else {
                chunk.block_entities_quiet_mut().push_pending(nbt);
                continue;
            };
            (expected == Some(kind)).then_some(plank_world::BlockEntity { kind, nbt })
        };
        match entity {
            // A block entity already there wins.
            Some(entity) if chunk.block_entities().get(local).is_none() => {
                chunk.block_entities_quiet_mut().insert(local, entity);
            }
            Some(_) => {}
            None => warn!(
                "Dropping the packed block entity '{id}' at {pos:?}: the block there has no \
                 block entity of that type"
            ),
        }
    }
}

/// Decodes the block entity at `pos` into the store unless it is live already, when its type
/// is the one the block expects. Returns the entry's generation; `None` when nothing at `pos`
/// has a live form (no block entity, a mismatched one, or a type the store does not keep).
///
/// A sculk block entity's game event listener is registered in the level's registry here
/// (M11c2 SC), so a chunk's listeners are registered the first time their ticker runs.
pub fn ensure(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<u64> {
    let expected = plank_world::expected_block_entity(world.state(pos));
    let live_facts = world.context_ref().block_entities.get(pos).map(|live| {
        let listener = match &live.state {
            LiveState::Sculk(sculk) => Some((sculk.listener_range(), sculk.delivery_mode())),
            _ => None,
        };
        (live.kind, live.generation, listener)
    });
    if let Some((kind, generation, listener)) = live_facts {
        if Some(kind) == expected {
            if let Some((range, mode)) = listener {
                register_listener(world, pos, range, mode);
            }
            return Some(generation);
        }
        // The block no longer expects this block entity (a raw state write): stale.
        world.context().block_entities.invalidate(pos);
    }
    let expected = expected?;
    // `RandomizableContainer`: reading a container's contents rolls its pending loot table
    // first (every access but a player's opening, which unpacks with the player).
    if world.block_entity(pos).is_some_and(|e| {
        e.kind == expected && e.nbt.contains_key(crate::loot::container::LOOT_TABLE)
    }) {
        crate::loot::container::unpack_block_entity(world, pos, None);
    }
    let entity = world.block_entity(pos).filter(|e| e.kind == expected)?;
    let (state, locked) = decode(expected, &entity.nbt, pos)?;
    let listener = match &state {
        LiveState::Sculk(sculk) => Some((sculk.listener_range(), sculk.delivery_mode())),
        _ => None,
    };
    let store = &mut world.context().block_entities;
    if locked > 0 {
        store
            .warnings
            .push(StoreWarning::LockedStacks { pos, count: locked });
    }
    let generation = store.next_generation();
    store.put(
        pos,
        Live {
            kind: expected,
            generation,
            state,
        },
    );
    if let Some((range, mode)) = listener {
        register_listener(world, pos, range, mode);
    }
    Some(generation)
}

/// Registers a block entity's listener once (the registry replaces by key).
fn register_listener(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    range: i32,
    mode: crate::world::game_event::DeliveryMode,
) {
    let dimension = world.context_ref().environment.dimension;
    let key = crate::world::game_event::ListenerKey::block_entity(dimension, pos);
    if world.context_ref().game_events.contains(key) {
        return;
    }
    world
        .context()
        .game_events
        .register(crate::world::game_event::ListenerEntry::new(
            key,
            crate::world::game_event::block_center(pos),
            range,
            mode,
        ));
}

/// `BlockEntity.setRemoved` of `entity`, just taken from `pos` by a block change
/// (`LevelChunk.removeBlockEntity`): jukeboxes send their stop event
/// ([`jukebox::set_removed`]) and beacons sound their deactivation
/// ([`beacon::set_removed`]); every other kind does nothing the clients see.
pub fn set_removed(world: &mut dyn BlockWorld, pos: BlockPos, entity: &plank_world::BlockEntity) {
    match plank_items::registry::entry_of("minecraft:block_entity_type", entity.kind) {
        Some("minecraft:jukebox") => jukebox::set_removed(world, pos),
        Some("minecraft:beacon") => beacon::set_removed(world, pos, entity),
        _ => {}
    }
}

/// [`ensure`], then `f` on the entry taken out of the store, then the entry put back and
/// [`commit`]ted. `None` when nothing is live at `pos`. While `f` runs the entry is out of the
/// store: `f` must not reach it through the world.
pub fn with_live<R>(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    f: impl FnOnce(&mut dyn BlockWorld, &mut Live) -> R,
) -> Option<R> {
    ensure(world, pos)?;
    let mut live = world.context().block_entities.take(pos)?;
    let result = f(world, &mut live);
    world.context().block_entities.put(pos, live);
    commit(world, pos);
    Some(result)
}

/// Commits the entry at `pos`: when its contents counted `setChanged` calls, writes it through
/// to the block entity's NBT, then replays one `updateNeighbourForOutputSignal` per call
/// (unless the block is air) and resets the count.
pub fn commit(world: &mut dyn BlockWorld, pos: BlockPos) {
    let store = &mut world.context().block_entities;
    let Some(live) = store.get_mut(pos) else {
        return;
    };
    let changes = live.take_changes();
    let changes = changes.saturating_add(store.take_set_changes(pos));
    if changes == 0 {
        return;
    }
    write_through(world, pos);
    let state = world.state(pos);
    if plank_data::blocks::is_air(state) {
        return;
    }
    let block = block_id(state);
    for _ in 0..changes {
        crate::redstone::signal::update_neighbour_for_output_signal(world, pos, block);
    }
}

/// Re-encodes the keys the live entry at `pos` owns into its block entity's NBT (the chunk
/// becomes unsaved), whatever its change count. Moving pistons call it after their ticker.
pub fn write_through(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(live) = world.context().block_entities.take(pos) else {
        return;
    };
    // The entry is out of the store: the raw mutator's invalidation finds nothing to drop.
    let result = world
        .block_entity_mut(pos)
        .map_or(Ok(()), |entity| live.encode(&mut entity.nbt));
    let store = &mut world.context().block_entities;
    if let Err(error) = result {
        store
            .warnings
            .push(StoreWarning::EncodeFailed { pos, error });
    }
    store.put(pos, live);
}

/// Re-encodes the keys the live entry at `pos` owns into its block entity's NBT through the
/// quiet mutator (`BlockWorld::block_entity_quiet_mut`): the live entry stays and the chunk
/// keeps its saved state (the dirty rule, see the module documentation).
pub fn quiet_write_through(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(live) = world.context().block_entities.take(pos) else {
        return;
    };
    let result = world
        .block_entity_quiet_mut(pos)
        .map_or(Ok(()), |entity| live.encode(&mut entity.nbt));
    let store = &mut world.context().block_entities;
    if let Err(error) = result {
        store
            .warnings
            .push(StoreWarning::EncodeFailed { pos, error });
    }
    store.put(pos, live);
}

/// A ticker's [`with_live`] (the dirty rule, see the module documentation): [`ensure`], then
/// `f` on the entry taken out of the store, then the entry put back; a tick that counted a
/// `setChanged` (in the slots or [`BlockEntityStore::set_changed`]) is [`commit`]ted, a tick
/// that only changed the entry is written through quietly ([`quiet_write_through`]). `None`
/// when nothing is live at `pos`.
pub fn with_live_ticking<R>(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    f: impl FnOnce(&mut dyn BlockWorld, &mut Live) -> R,
) -> Option<R> {
    ensure(world, pos)?;
    let mut live = world.context().block_entities.take(pos)?;
    let before = live.state.clone();
    let result = f(world, &mut live);
    let changed = live.state != before;
    let counted = live.contents().is_some_and(ContainerContents::is_changed)
        || world
            .context_ref()
            .block_entities
            .set_changes
            .contains_key(&pos);
    world.context().block_entities.put(pos, live);
    if counted {
        commit(world, pos);
    } else if changed {
        quiet_write_through(world, pos);
    }
    Some(result)
}

/// The comparator value of the container at `pos` (`getAnalogOutputSignal`): a chest is
/// combined with its other half the way a menu would open it (`ChestBlock.getContainer` with
/// the blocked test: a blocked chest reads 0) and reads the first half's slots, then the
/// second's; a crafter counts its filled or disabled slots; every other container (furnaces,
/// brewing stands and hoppers included) reads its fill ([`fill_signal`]); 0 for anything
/// else.
///
/// A container whose `LootTable` is still pending is unpacked first, as vanilla's comparator
/// read does ([`ensure`] rolls it).
pub fn container_fill(world: &mut dyn BlockWorld, pos: BlockPos) -> i32 {
    let state = world.state(pos);
    if ContainerKind::of_state(state).is_some_and(ContainerKind::is_chest) {
        return match resolve_chest(world.as_dyn(), pos, state, false) {
            ChestCombine::None => 0,
            ChestCombine::Single(single) => fill_of(world, &[single]),
            ChestCombine::Double { first, second } => fill_of(world, &[first, second]),
        };
    }
    if ensure(world, pos).is_none() {
        return 0;
    }
    match world
        .context_ref()
        .block_entities
        .get(pos)
        .map(|l| &l.state)
    {
        Some(
            LiveState::Container(container)
            | LiveState::Furnace(container, _)
            | LiveState::Brewing(container, _)
            | LiveState::Hopper(container, _),
        ) => fill_signal(container.contents.slots()),
        Some(LiveState::Crafter(container, crafter)) => {
            let slots = container.contents.slots();
            let filled = (0..slots.len())
                .filter(|&i| {
                    !slots[i].is_empty()
                        || i32::try_from(i).is_ok_and(|i| crafter.disabled_slots.contains(&i))
                })
                .count();
            i32::try_from(filled).unwrap_or(i32::MAX)
        }
        _ => 0,
    }
}

/// The fill of the containers at `positions` taken as one (`CompoundContainer`).
fn fill_of(world: &mut dyn BlockWorld, positions: &[BlockPos]) -> i32 {
    for &pos in positions {
        if ensure(world, pos).is_none() {
            return 0;
        }
    }
    let store = &world.context_ref().block_entities;
    let halves: Vec<&ContainerContents> = positions
        .iter()
        .filter_map(|&pos| store.get(pos)?.contents())
        .collect();
    fill_signal(halves.iter().flat_map(|contents| contents.slots()))
}

/// A numeric tag's `int` value (`NumericTag.intValue`, as vanilla's `getIntOr` reads any
/// numeric type): integral tags convert, floating ones floor (saturating); `None` when the
/// key is missing or not numeric.
pub(crate) fn numeric_int(nbt: &Compound, key: &str) -> Option<i32> {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java's (int) long and saturating Mth.floor"
    )]
    Some(match *nbt.get(key)? {
        Tag::Byte(v) => i32::from(v),
        Tag::Short(v) => i32::from(v),
        Tag::Int(v) => v,
        Tag::Long(v) => v as i32,
        Tag::Float(v) => f64::from(v).floor() as i32,
        Tag::Double(v) => v.floor() as i32,
        _ => return None,
    })
}

/// A numeric tag's `float` value (`NumericTag.floatValue`).
pub(crate) fn numeric_float(nbt: &Compound, key: &str) -> Option<f32> {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "Java's (float) widening and narrowing"
    )]
    Some(match *nbt.get(key)? {
        Tag::Byte(v) => f32::from(v),
        Tag::Short(v) => f32::from(v),
        Tag::Int(v) => v as f32,
        Tag::Long(v) => v as f32,
        Tag::Float(v) => v,
        Tag::Double(v) => v as f32,
        _ => return None,
    })
}

/// A numeric tag's `double` value (`NumericTag.doubleValue`).
pub(crate) fn numeric_double(nbt: &Compound, key: &str) -> Option<f64> {
    #[allow(clippy::cast_precision_loss, reason = "Java's (double) long")]
    Some(match *nbt.get(key)? {
        Tag::Byte(v) => f64::from(v),
        Tag::Short(v) => f64::from(v),
        Tag::Int(v) => f64::from(v),
        Tag::Long(v) => v as f64,
        Tag::Float(v) => f64::from(v),
        Tag::Double(v) => v,
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
