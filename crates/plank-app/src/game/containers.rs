//! Container blocks in the game loop (M7 D22, D23): opening a container's menu when its block
//! is used, lending the container's items to the menu engine, counting viewers (lids, sounds,
//! the barrel's `open` state), `stillValid`, and writing changed contents back into the
//! chunk's block entity.
//!
//! * Using a block is decided and then performed. The use dispatch (`use_item_on`, M7 W4-L)
//!   asks [`Containers::decide`] (`plank_game::container::use_block`) from inside the block
//!   rules, which hold the world; `UseBlock::Pass` means the block is not an M7 container
//!   (D22) and the dispatch goes on, any other answer consumes the click. Once the rules have
//!   returned, [`apply_use`] performs the answer: the locked or spectator message, or the
//!   opening.
//! * [`with_menus`] lends a player's menus, inventory and the open container's storage (the
//!   block entity's decoded items, both halves of a double chest, or the player's ender chest)
//!   with the menu's `stillValid` (a container's, or a crafting table's from
//!   [`super::recipes`]), then writes changed contents back. Every menu operation that can
//!   touch the container's slots goes through it (clicks, closes, broadcasts).
//! * [`close_previous_menu`] is the first half of opening any menu while another is open: the
//!   previous menu's `removed` with its container's storage lent.
//! * [`menu_closed`] runs after the client closed its menu: the container's `stopOpen`.
//! * [`tick`] (D7 step 6b, after the menu broadcasts): forgets viewers whose menu was replaced,
//!   closes menus that are no longer valid (`container_close`, then `stopOpen`), runs the
//!   opener rechecks due (every 5 ticks while a container is open, spike S4) and drops the
//!   decoded contents nobody uses any more.
//! * [`player_left`] closes a leaving player's container before the quit save.
//!
//! # Contents and the chunk
//!
//! A container's items are decoded once from the block entity's `Items` when it is opened
//! and kept with the viewer counts in [`Containers`]. A change (`setChanged`) rewrites only
//! the `Items` key of the block entity right after the operation, which marks the chunk
//! unsaved; containers have no update packet, so nothing is sent (vanilla's
//! `blockEntityChanged`). Breaking the block therefore drops exactly what the menu shows. A
//! block entity that disappeared, was replaced or whose `Items` changed behind the menu's back
//! makes the decoded copy stale: the menu stops being valid and is closed at the next tick,
//! and a later open decodes the block entity again.
//!
//! # Paper's order (spike S4)
//!
//! The open sound goes to every player in range, the opener included, before `open_screen`;
//! then `container_set_content` (state id 1) and Paper's off-hand `container_set_slot` of
//! window 0. The lid `block_event` waits for the world broadcast. Opening a menu while
//! another is open sends no `container_close`: like Paper, the new container's `startOpen`
//! (its sound) comes first, then the previous menu's `removed` (its carried stack or crafting
//! grid goes back to the inventory), then `open_screen`. The old container keeps counting the
//! player until its next recheck notices the menu changed (up to 5 ticks later); shulker
//! boxes have no recheck, so theirs closes at once.

use plank_game::container::block_entity::{ContainerContents, DoubleStorage, ITEMS, items_tag};
use plank_game::container::openers::{
    ContainerEffect, OpenersCounter, RECHECK_DELAY, ShulkerLid, counter_effects, shulker_effects,
};
use plank_game::container::{
    ContainerKind, OpenRequest, Opener, Target, UseBlock, with_open, within_still_valid_range,
};
use plank_game::interaction::rules::{DEFAULT_BLOCK_INTERACTION_RANGE, STANDING_EYE_HEIGHT};
use plank_game::inventory::ender::EnderItems;
use plank_game::inventory::player::PlayerInventory;
use plank_game::loot::random::LegacyRandom;
use plank_game::menu::{Menu, MenuOutput, PlayerMenus, Storage};
use plank_game::world::events::WorldEvent;
use plank_game::world::flags::UpdateFlags;
use plank_game::world::{BlockWorld, ContainerViewer};
use plank_items::{ItemSlot, ItemStack};
use plank_nbt::Tag;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::block::sound_coord;
use plank_protocol::packets::play::{
    OpenScreen, SetActionBarText, Sound, SoundEventRef, SystemChat,
};
use plank_protocol::types::VarInt;
use plank_types::text::{NamedColor, TextColor};
use plank_types::{BlockPos, GameMode, TextComponent, Vec3};
use plank_world::LocalPos;
use rustc_hash::FxHashMap;
use tracing::warn;

use super::ServerState;
use super::chunks::ChunkManager;
use super::inventory::{deliver_now, deliver_to, player_state};
use super::player::Player;

/// The creative mode bonus of `block_interaction_range`.
const CREATIVE_RANGE_BONUS: f64 = 0.5;
/// `SoundSource.BLOCKS`.
const BLOCKS_SOUND_SOURCE: i32 = 4;
/// Half the width of a standing player's box.
const PLAYER_HALF_WIDTH: f64 = 0.3;
/// Height of a standing player's box.
const PLAYER_HEIGHT: f64 = 1.8;
/// The sound of a locked container.
const LOCKED_SOUND: &str = "minecraft:block.chest.locked";

/// A container block entity that is open or was recently: its decoded items and viewers.
#[derive(Debug)]
struct BlockContainer {
    kind: ContainerKind,
    /// Distinguishes this decoded copy from a later one at the same position.
    generation: u64,
    contents: ContainerContents,
    /// The block entity's `Items` as last read or written here.
    items: Option<Tag>,
    openers: OpenersCounter,
    lid: ShulkerLid,
    /// Tick of the next opener recheck.
    next_recheck: Option<u64>,
}

/// The container a player has open.
#[derive(Debug, Clone, Copy)]
struct Viewing {
    /// The menu's window id.
    container_id: i32,
    target: Target,
    kind: ContainerKind,
    /// The generation of each block of the target, in [`Target::positions`] order.
    generations: [u64; 2],
    /// Whether opening counted the player (spectators are not counted).
    counted: bool,
}

impl Viewing {
    fn blocks(&self) -> impl Iterator<Item = (BlockPos, u64)> + '_ {
        self.target.positions().zip(self.generations)
    }
}

/// The containers' state between ticks.
#[derive(Debug)]
pub(crate) struct Containers {
    blocks: FxHashMap<BlockPos, BlockContainer>,
    viewers: FxHashMap<ConnectionId, Viewing>,
    next_generation: u64,
    /// The level random's stand-in for sound pitches.
    random: LegacyRandom,
}

impl Default for Containers {
    fn default() -> Self {
        Self {
            blocks: FxHashMap::default(),
            viewers: FxHashMap::default(),
            next_generation: 1,
            random: LegacyRandom::new(0x2F6B_C0DE),
        }
    }
}

/// A container's storage lent to the menu engine.
enum Lent<'a> {
    One(&'a mut ContainerContents),
    Two(DoubleStorage<'a>),
    Ender(&'a mut EnderItems),
}

impl Storage for Lent<'_> {
    fn size(&self) -> usize {
        match self {
            Self::One(s) => s.size(),
            Self::Two(s) => s.size(),
            Self::Ender(s) => s.size(),
        }
    }

    fn get(&self, index: usize) -> &ItemSlot {
        match self {
            Self::One(s) => s.get(index),
            Self::Two(s) => s.get(index),
            Self::Ender(s) => s.get(index),
        }
    }

    fn set(&mut self, index: usize, slot: ItemSlot) {
        match self {
            Self::One(s) => s.set(index, slot),
            Self::Two(s) => s.set(index, slot),
            Self::Ender(s) => s.set(index, slot),
        }
    }

    fn set_changed(&mut self) {
        match self {
            Self::One(s) => s.set_changed(),
            Self::Two(s) => s.set_changed(),
            Self::Ender(s) => s.set_changed(),
        }
    }
}

/// The local coordinates of `pos` in its chunk.
fn local(pos: BlockPos) -> (usize, usize) {
    // `& 15` keeps 0..=15.
    #[allow(clippy::cast_sign_loss)]
    let xz = ((pos.x & 15) as usize, (pos.z & 15) as usize);
    xz
}

/// The block state at `pos`, air when unloaded.
fn state_at(chunks: &ChunkManager, pos: BlockPos) -> u16 {
    let (x, z) = local(pos);
    chunks
        .get(pos.chunk())
        .map_or(0, |chunk| chunk.block(x, pos.y, z))
}

/// Whether the decoded copy still matches the chunk: the block is still this container, its
/// block entity is there and its `Items` are what was last read or written.
fn fresh(entry: &BlockContainer, chunks: &ChunkManager, pos: BlockPos) -> bool {
    let Some(chunk) = chunks.get(pos.chunk()) else {
        return false;
    };
    let (x, z) = local(pos);
    if ContainerKind::of_state(chunk.block(x, pos.y, z)) != Some(entry.kind) {
        return false;
    }
    chunk
        .block_entities()
        .get(LocalPos::from_block(pos.x, pos.y, pos.z))
        .is_some_and(|entity| {
            entry.kind.owns(entity) && entity.nbt.get(ITEMS) == entry.items.as_ref()
        })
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

fn open_container_id(player: &Player) -> Option<i32> {
    player.inventory().menus.open_menu().map(Menu::container_id)
}

impl Containers {
    /// The decoded container at `pos`, decoded from the chunk if there is none or it is
    /// stale; returns its generation, `None` when the block is not a container with its block
    /// entity.
    fn ensure(&mut self, chunks: &ChunkManager, pos: BlockPos) -> Option<u64> {
        if let Some(entry) = self.blocks.get(&pos)
            && fresh(entry, chunks, pos)
        {
            return Some(entry.generation);
        }
        let chunk = chunks.get(pos.chunk())?;
        let (x, z) = local(pos);
        let kind = ContainerKind::of_state(chunk.block(x, pos.y, z))?;
        let entity = chunk
            .block_entities()
            .get(LocalPos::from_block(pos.x, pos.y, pos.z))
            .filter(|entity| kind.owns(entity))?;
        let (contents, locked) = if kind.has_items() {
            ContainerContents::decode(&entity.nbt, kind.size())
        } else {
            (ContainerContents::empty(0), 0)
        };
        if locked > 0 {
            warn!(
                "{locked} item stack(s) in the container at {pos} could not be decoded; they are \
                 kept as stored and cannot be moved"
            );
        }
        let generation = self.next_generation;
        self.next_generation += 1;
        self.blocks.insert(
            pos,
            BlockContainer {
                kind,
                generation,
                contents,
                items: entity.nbt.get(ITEMS).cloned(),
                openers: OpenersCounter::default(),
                lid: ShulkerLid::default(),
                next_recheck: None,
            },
        );
        Some(generation)
    }

    /// The storage of `viewing`, when its decoded copies are still the ones it opened.
    fn lend_for<'a>(
        &'a mut self,
        viewing: &Viewing,
        ender: &'a mut EnderItems,
    ) -> Option<Lent<'a>> {
        let current = |blocks: &FxHashMap<BlockPos, BlockContainer>| {
            viewing.blocks().all(|(pos, generation)| {
                blocks.get(&pos).is_some_and(|e| e.generation == generation)
            })
        };
        match viewing.target {
            Target::EnderChest { .. } => Some(Lent::Ender(ender)),
            Target::Block { first, second } => {
                if !current(&self.blocks) {
                    return None;
                }
                match second {
                    None => Some(Lent::One(&mut self.blocks.get_mut(&first)?.contents)),
                    Some(second) => {
                        let [a, b] = self.blocks.get_disjoint_mut([&first, &second]);
                        Some(Lent::Two(DoubleStorage {
                            first: &mut a?.contents,
                            second: &mut b?.contents,
                        }))
                    }
                }
            }
        }
    }

    /// The storage of the container `connection` views, when `open_id` is its menu.
    fn lend<'a>(
        &'a mut self,
        connection: ConnectionId,
        open_id: Option<i32>,
        ender: &'a mut EnderItems,
    ) -> Option<Lent<'a>> {
        let viewing = *self.viewers.get(&connection)?;
        if open_id != Some(viewing.container_id) {
            return None;
        }
        self.lend_for(&viewing, ender)
    }

    /// Writes changed contents into their block entities (`setChanged`: the chunk becomes
    /// unsaved; no packet).
    fn flush(&mut self, chunks: &mut ChunkManager) {
        for (pos, entry) in &mut self.blocks {
            if !entry.contents.take_changed() {
                continue;
            }
            let tag = match items_tag(entry.contents.slots(), entry.kind.omits_empty_items()) {
                Ok(tag) => tag,
                Err(e) => {
                    warn!("Failed to encode the items of the container at {pos}: {e}");
                    continue;
                }
            };
            let Some(chunk) = chunks.get_mut(pos.chunk()) else {
                continue;
            };
            let local = LocalPos::from_block(pos.x, pos.y, pos.z);
            if chunk.block_entities().get(local).is_none() {
                continue;
            }
            let Some(entity) = chunk.block_entities_mut().get_mut(local) else {
                continue;
            };
            match &tag {
                Some(tag) => {
                    entity.nbt.insert(ITEMS, tag.clone());
                }
                None => {
                    entity.nbt.remove(ITEMS);
                }
            }
            entry.items = tag;
        }
    }
}

/// `stillValid` of the player's open menu when it is a container's: every block is still the
/// decoded container it opened and within `block_interaction_range + 4` of the eyes. Menus
/// that are not containers' (window 0, crafting) are valid here.
fn still_valid(state: &ServerState, connection: ConnectionId) -> bool {
    let Some(player) = state.players.get(&connection) else {
        return false;
    };
    let Some(viewing) = state.containers.viewers.get(&connection) else {
        return true;
    };
    if open_container_id(player) != Some(viewing.container_id) {
        return true;
    }
    let eyes = eyes(player);
    let range = interaction_range(player);
    viewing.blocks().all(|(pos, generation)| {
        state.containers.blocks.get(&pos).is_some_and(|entry| {
            entry.generation == generation && fresh(entry, &state.world.chunks, pos)
        }) && within_still_valid_range(eyes, pos, range)
    })
}

/// Runs `f` with the player's menus, inventory, the storage of their open container (if the
/// open menu is one) and that menu's `stillValid` (a container's or a crafting table's), then
/// writes changed contents back into the chunk. `None` when the player is gone.
pub(crate) fn with_menus<R>(
    state: &mut ServerState,
    connection: ConnectionId,
    f: impl FnOnce(&mut PlayerMenus, &mut PlayerInventory, Option<&mut dyn Storage>, bool) -> R,
) -> Option<R> {
    let valid = still_valid(state, connection)
        && super::recipes::crafting_table_still_valid(state, connection);
    let ServerState {
        players,
        containers,
        world,
        ..
    } = state;
    let player = players.get_mut(&connection)?;
    let inv = player.inventory_mut();
    let open_id = inv.menus.open_menu().map(Menu::container_id);
    let result = {
        let mut lent = containers.lend(connection, open_id, &mut inv.ender);
        let external: Option<&mut dyn Storage> = match lent.as_mut() {
            Some(lent) => Some(lent),
            None => None,
        };
        f(&mut inv.menus, &mut inv.items, external, valid)
    };
    containers.flush(&mut world.chunks);
    Some(result)
}

impl Containers {
    /// What using the container block at `pos` does for a player (spectator or not, holding
    /// `main_hand`) at `game_time` (shulker lids): `plank_game::container::use_block` with the
    /// lids this state tracks. Pure: [`apply_use`] performs the answer.
    pub(crate) fn decide(
        &self,
        world: &dyn BlockWorld,
        pos: BlockPos,
        spectator: bool,
        main_hand: &ItemStack,
        game_time: i64,
    ) -> UseBlock {
        let blocks = &self.blocks;
        let shulker_closed = |p: BlockPos| {
            blocks
                .get(&p)
                .is_none_or(|entry| entry.lid.is_closed(game_time))
        };
        let opener = Opener {
            spectator,
            main_hand,
            shulker_closed: &shulker_closed,
        };
        plank_game::container::use_block(world, pos, &opener)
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
/// use was consumed (a menu opened, or the container refused: blocked, locked, pending loot),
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

/// The first half of `openMenu` while another menu is open (Paper closes it through its
/// close handler, without `container_close`, spike S4): the previous menu's `removed` runs
/// with its container's storage lent, its packets and drops go to `out`, and its container
/// forgets the viewer (a shulker box stops at once; other containers notice at their next
/// recheck). Nothing happens while only window 0 is open.
pub(crate) fn close_previous_menu(
    state: &mut ServerState,
    connection: ConnectionId,
    out: &mut MenuOutput,
) {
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
    if let Some(previous) = state.containers.viewers.remove(&connection)
        && previous.kind == ContainerKind::ShulkerBox
    {
        stop_open(state, &previous);
    }
}

/// `openMenu` for a container, in Paper's order: the container counts the player (sound now,
/// lid event at the broadcast), the previous menu closes without `container_close` (spike
/// S4), then `open_screen` and the full content.
fn open(state: &mut ServerState, connection: ConnectionId, request: OpenRequest) {
    let mut generations = [0; 2];
    for (slot, pos) in generations.iter_mut().zip(request.target.positions()) {
        let Some(generation) = state.containers.ensure(&state.world.chunks, pos) else {
            return;
        };
        *slot = generation;
    }
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let range = interaction_range(player);
    let counted = !player.is_spectator();
    let container_id = player.inventory_mut().menus.next_container_id();
    let menu = request.menu.new_menu(container_id);
    let menu_type = menu.logic.menu_type().unwrap_or_default();
    if counted {
        for pos in request.target.positions() {
            start_open(state, pos, range);
        }
    }
    let mut out = MenuOutput::default();
    close_previous_menu(state, connection, &mut out);
    state.containers.viewers.insert(
        connection,
        Viewing {
            container_id,
            target: request.target,
            kind: request.kind,
            generations,
            counted,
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
    let mut out = MenuOutput::default();
    with_menus(state, connection, |menus, items, external, _| {
        menus.send_all_data(items, external, &mut out);
    });
    deliver_now(state, connection, out);
}

/// `startOpen` of the container at `pos` for a player with interaction range `range`.
fn start_open(state: &mut ServerState, pos: BlockPos, range: f64) {
    let block_state = state_at(&state.world.chunks, pos);
    let tick = state.tick_count;
    let Containers { blocks, random, .. } = &mut state.containers;
    let Some(entry) = blocks.get_mut(&pos) else {
        return;
    };
    let effects = if entry.kind == ContainerKind::ShulkerBox {
        shulker_effects(pos, block_state, entry.lid.start_open(), random)
    } else if entry.kind.counts_openers() {
        let change = entry.openers.increment(range);
        if change.opened {
            entry.next_recheck = Some(tick + RECHECK_DELAY);
        }
        counter_effects(entry.kind, pos, block_state, change, random)
    } else {
        Vec::new()
    };
    apply_effects(state, effects);
}

/// `stopOpen` of every block of `viewing` (nothing for a block entity that is gone or was
/// replaced, like vanilla's `remove` check, nor for a player who was not counted).
fn stop_open(state: &mut ServerState, viewing: &Viewing) {
    if !viewing.counted {
        return;
    }
    let game_time = state.game_time();
    for (pos, generation) in viewing.blocks() {
        let block_state = state_at(&state.world.chunks, pos);
        let chunks = &state.world.chunks;
        let Containers { blocks, random, .. } = &mut state.containers;
        let Some(entry) = blocks
            .get_mut(&pos)
            .filter(|entry| entry.generation == generation)
        else {
            continue;
        };
        if !fresh(entry, chunks, pos) {
            continue;
        }
        let effects = if entry.kind == ContainerKind::ShulkerBox {
            shulker_effects(pos, block_state, entry.lid.stop_open(game_time), random)
        } else if entry.kind.counts_openers() {
            let change = entry.openers.decrement();
            counter_effects(entry.kind, pos, block_state, change, random)
        } else {
            Vec::new()
        };
        apply_effects(state, effects);
    }
}

/// Plays sounds at once, queues lid events for the broadcast and writes the barrel state.
fn apply_effects(state: &mut ServerState, effects: Vec<ContainerEffect>) {
    for effect in effects {
        match effect {
            ContainerEffect::Sound {
                sound,
                pos,
                volume,
                pitch,
            } => play_sound(state, sound, pos, volume, pitch),
            ContainerEffect::BlockEvent { pos, block, b0, b1 } => {
                state
                    .block_changes
                    .context
                    .events
                    .push(WorldEvent::BlockEvent { pos, block, b0, b1 });
            }
            ContainerEffect::SetOpen { pos, open } => {
                let current = state_at(&state.world.chunks, pos);
                if let Some(new) = with_open(current, open).filter(|&new| new != current) {
                    state
                        .level_blocks()
                        .set_block_default(pos, new, UpdateFlags::ALL);
                }
            }
            // The trapped chest's redstone signal comes with redstone (M9).
            ContainerEffect::NeighbourUpdates { .. } => {}
        }
    }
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

/// Forgets the container `connection` viewed if their open menu is no longer its menu: a
/// closed menu stops the container now (`removed` → `stopOpen`); a menu replaced by another
/// leaves the count to the next recheck (spike S4), except for shulker boxes, which have none.
fn reconcile(state: &mut ServerState, connection: ConnectionId) {
    let Some(viewing) = state.containers.viewers.get(&connection).copied() else {
        return;
    };
    let open = state.players.get(&connection).and_then(open_container_id);
    if open == Some(viewing.container_id) {
        return;
    }
    state.containers.viewers.remove(&connection);
    if open.is_none() || viewing.kind == ContainerKind::ShulkerBox {
        stop_open(state, &viewing);
    }
}

/// After the client closed its menu (`handleContainerClose`, once the menu is closed): the
/// container's `stopOpen` (close sound, lid event, barrel state).
pub(crate) fn menu_closed(state: &mut ServerState, connection: ConnectionId) {
    reconcile(state, connection);
}

/// Before the quit save: a leaving player's open container menu closes (the carried stack is
/// dropped: the player is gone) and the container stops counting them. `player` was already
/// taken out of the player map.
pub(crate) fn player_left(state: &mut ServerState, connection: ConnectionId, player: &mut Player) {
    let Some(viewing) = state.containers.viewers.remove(&connection) else {
        return;
    };
    if open_container_id(player) == Some(viewing.container_id) {
        let mut menu_state = player_state(player);
        menu_state.present = false;
        let mut out = MenuOutput::default();
        {
            let inv = player.inventory_mut();
            let mut lent = state.containers.lend_for(&viewing, &mut inv.ender);
            let external: Option<&mut dyn Storage> = match lent.as_mut() {
                Some(lent) => Some(lent),
                None => None,
            };
            inv.menus
                .close(&mut inv.items, external, &menu_state, &mut out);
        }
        // The connection is gone: only the drops matter.
        out.packets.clear();
        deliver_to(player, &mut state.block_changes.context.events, out);
        state.containers.flush(&mut state.world.chunks);
    }
    stop_open(state, &viewing);
}

/// The players with a container menu open, as the opener rechecks of the block world see them
/// (M9 design D17): built each time the server creates a `LevelBlocks`. W0 stub (package C):
/// nobody.
pub(crate) fn viewer_snapshot(
    containers: &Containers,
    players: &FxHashMap<ConnectionId, Player>,
) -> Vec<ContainerViewer> {
    let _ = (containers, players);
    Vec::new()
}

/// D7 step 6b, after the menu broadcasts; see the module documentation.
pub(crate) fn tick(state: &mut ServerState) {
    let mut viewers: Vec<ConnectionId> = state.containers.viewers.keys().copied().collect();
    viewers.sort_unstable();
    for &connection in &viewers {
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
    run_rechecks(state);
    let game_time = state.game_time();
    let Containers {
        blocks, viewers, ..
    } = &mut state.containers;
    let chunks = &state.world.chunks;
    blocks.retain(|&pos, entry| {
        fresh(entry, chunks, pos)
            && (entry.next_recheck.is_some()
                || entry.openers.count() > 0
                || !entry.lid.is_closed(game_time)
                || viewers.values().any(|v| v.target.contains(pos)))
    });
}

/// `recheckOpeners` of the containers whose recheck is due: the players (not spectators) whose
/// open menu shows the container and whose box touches the block grown by the largest opener
/// range + 4 are the new count; the lid event is sent again even when it did not change.
fn run_rechecks(state: &mut ServerState) {
    let tick = state.tick_count;
    let mut due: Vec<BlockPos> = state
        .containers
        .blocks
        .iter()
        .filter(|(_, entry)| entry.next_recheck.is_some_and(|at| at <= tick))
        .map(|(pos, _)| *pos)
        .collect();
    due.sort_unstable_by_key(|pos| (pos.x, pos.y, pos.z));
    let mut connections: Vec<ConnectionId> = state.players.keys().copied().collect();
    connections.sort_unstable();
    for pos in due {
        let Some(entry) = state.containers.blocks.get(&pos) else {
            continue;
        };
        if !fresh(entry, &state.world.chunks, pos) {
            state.containers.blocks.remove(&pos);
            continue;
        }
        let reach = entry.openers.search_range();
        let area = [
            f64::from(pos.x) - reach,
            f64::from(pos.y) - reach,
            f64::from(pos.z) - reach,
            f64::from(pos.x) + 1.0 + reach,
            f64::from(pos.y) + 1.0 + reach,
            f64::from(pos.z) + 1.0 + reach,
        ];
        let ranges: Vec<f64> = connections
            .iter()
            .filter_map(|id| {
                let player = state.players.get(id)?;
                let viewing = state.containers.viewers.get(id)?;
                let own = viewing.target.contains(pos)
                    && open_container_id(player) == Some(viewing.container_id);
                (own && !player.is_spectator() && touches(player, &area))
                    .then(|| interaction_range(player))
            })
            .collect();
        let block_state = state_at(&state.world.chunks, pos);
        let Containers { blocks, random, .. } = &mut state.containers;
        let Some(entry) = blocks.get_mut(&pos) else {
            continue;
        };
        let change = entry.openers.recheck(&ranges);
        entry.next_recheck = (change.current > 0).then_some(tick + RECHECK_DELAY);
        let effects = counter_effects(entry.kind, pos, block_state, change, random);
        apply_effects(state, effects);
    }
}

/// Whether a standing player's box intersects `area`.
fn touches(player: &Player, area: &[f64; 6]) -> bool {
    let feet = player.pos();
    let player_box = [
        feet.x - PLAYER_HALF_WIDTH,
        feet.y,
        feet.z - PLAYER_HALF_WIDTH,
        feet.x + PLAYER_HALF_WIDTH,
        feet.y + PLAYER_HEIGHT,
        feet.z + PLAYER_HALF_WIDTH,
    ];
    (0..3).all(|axis| player_box[axis] < area[axis + 3] && area[axis] < player_box[axis + 3])
}

#[cfg(test)]
mod tests;
