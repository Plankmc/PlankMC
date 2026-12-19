//! Jukeboxes (M9b design D35; package ST, GR §1.12): the live state (the disc and the song's
//! progress), a disc inserted by use, the ticker that ends the song, the disc ejected by use,
//! the comparator output and the signal.
//!
//! * **Insert** (`JukeboxBlock.useItemOn`, `JukeboxPlayable.tryInsertIntoJukebox`): while
//!   `has_record` is false, an item with a `jukebox_playable` component goes in (one item; a
//!   player with infinite materials keeps it). [`set_the_item`] then writes `has_record` true
//!   with flags 2 (the ticker joins the list, D24), starts the song
//!   (`ticks_since_song_started` 0, level event 1010 with the song's registry id) and runs the
//!   song change: six-neighbour updates around the jukebox, then one `setChanged` (the
//!   comparators hear it). Any other item asks for the empty-hand use.
//! * **Ticker** (only while `has_record`): a song that has played its length in ticks
//!   (`ceil(seconds × 20)`) plus 20 stops: level event 1011, then the song change. Otherwise
//!   its counter advances and is written through quietly (vanilla calls no `setChanged`: the
//!   dirty rule of D23). Vanilla's note particles and `jukebox_play` game events every 20
//!   ticks are not sent.
//! * **Eject** (`useWithoutItem` with `has_record`): the disc leaves (`has_record` false with
//!   flags 2; a playing song stops as above), drops at the top centre offset by up to 0.35 on
//!   x and z (level random, 10 ticks of pickup delay), and the song change runs once more.
//! * **Containers** ([`crate::container::insert`]): hoppers, droppers and crafters insert one
//!   playable disc into an empty jukebox ([`can_place_item`]); a hopper below with an empty
//!   slot pulls it back out.
//! * **Removal**: a removed jukebox pops its disc ([`pop_on_removal`]: a playing song stops
//!   first, level event 1011), then its block entity's `setRemoved` sends 1011 again
//!   ([`set_removed`], for every removed jukebox). A chunk that unloads sends nothing.
//! * **Signals**: a signal source of 15 on every side while a song plays (`ownSignal`); the
//!   comparator output is the disc's song's `comparator_output`, playing or not.
//!
//! The live state keeps the disc as an [`ItemSlot`]: a `RecordItem` Plank cannot decode stays
//! as it was saved and counts as no disc.

use std::collections::HashMap;
use std::sync::OnceLock;

use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::{Live, LiveState, commit, ensure, with_live_ticking};
use crate::blocks::families::state::{get_bool, in_tag, with_bool};
use crate::blocks::reactor::{Reactor, reactor};
use crate::blocks::shape_update::ShapeUpdate;
use crate::container::ContainerKind;
use crate::entity::item::DEFAULT_PICKUP_DELAY;
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::loot::random::RandomSource;
use crate::redstone::signal::MAX_SIGNAL;
use crate::world::events::WorldEvent;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, block_id, set_block, updater};

/// The saved disc.
const RECORD_ITEM: &str = "RecordItem";
/// The saved progress of the playing song.
const TICKS_SINCE_SONG_STARTED: &str = "ticks_since_song_started";
/// The saved playlist position (26.4 only).
pub const PLAYLIST_POSITION: &str = "playlist_position";
/// `DATA_PLAYLIST_POS`: the menu data slot of the playlist position.
pub const DATA_PLAYLIST_POS: i32 = 0;

/// Whether the running version is 26.4 (the playlist mode exists only there).
fn is_26_4() -> bool {
    plank_data::game_data::current() == plank_data::GameVersion::V26_4
}

/// The position above `pos`.
fn above_pos(pos: BlockPos) -> BlockPos {
    BlockPos::new(pos.x, pos.y + 1, pos.z)
}

/// `JukeboxBlockEntity.isInPlaylistMode` (26.4 only): the block above is in
/// `#jukebox_containers`, holds a container block entity, and is not a double chest half.
pub fn is_in_playlist_mode(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    if !is_26_4() {
        return false;
    }
    let above = above_pos(pos);
    let above_state = world.state(above);
    if !in_tag(above_state, "minecraft:jukebox_containers") {
        return false;
    }
    let Some(entity) = world.block_entity(above) else {
        return false;
    };
    if !block_entity_is_container(entity.kind) {
        return false;
    }
    if ContainerKind::of_state(above_state).is_some_and(ContainerKind::is_chest) {
        return plank_data::blocks::property_of(above_state, "type") == Some("single");
    }
    true
}

/// Whether a block entity type holds container slots (vanilla's `Container` block entities).
fn block_entity_is_container(kind: u32) -> bool {
    matches!(
        plank_items::registry::entry_of("minecraft:block_entity_type", kind),
        Some(
            "minecraft:chest"
                | "minecraft:trapped_chest"
                | "minecraft:barrel"
                | "minecraft:ender_chest"
                | "minecraft:shulker_box"
                | "minecraft:dispenser"
                | "minecraft:dropper"
                | "minecraft:hopper"
                | "minecraft:furnace"
                | "minecraft:smoker"
                | "minecraft:blast_furnace"
                | "minecraft:brewing_stand"
                | "minecraft:crafter"
        )
    )
}

/// `state` with `playlist_mode` as the block above requires it (26.4 only; unchanged in 26.3).
fn with_updated_playlist_mode(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    if !is_26_4() {
        return state;
    }
    with_bool(state, "playlist_mode", is_in_playlist_mode(world, pos))
}

/// `JukeboxBlock.getStateForPlacement`: the placed state already carries the mode.
pub fn placement_state(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    with_updated_playlist_mode(world, state, pos)
}

/// `JukeboxBlock.updateShape`: the mode follows the block above.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    with_updated_playlist_mode(world.as_dyn(), update.state, update.pos)
}

/// `JukeboxBlock.neighborChanged`: a changed mode is written with flags 2.
pub fn neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let updated = with_updated_playlist_mode(world.as_dyn(), state, pos);
    if updated != state {
        set_block(world, pos, updated, UpdateFlags::CLIENTS, UPDATE_LIMIT);
    }
}
/// Ticks a song keeps "playing" after its length (`SONG_END_PADDING_TICKS`).
pub const SONG_END_PADDING_TICKS: i64 = 20;
/// Level event of a song that starts (data: the song's registry id).
pub const PLAY_EVENT: i32 = 1010;
/// Level event of a song that stops.
pub const STOP_EVENT: i32 = 1011;
/// The registry of songs.
const SONG_REGISTRY: &str = "minecraft:jukebox_song";

/// A `minecraft:jukebox_song` entry (the parts the server reads).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Song {
    /// `length_in_seconds`.
    pub length_in_seconds: f32,
    /// `comparator_output` (0–15).
    pub comparator_output: i32,
}

impl Song {
    /// `lengthInTicks`: `Mth.ceil(seconds × 20)` in `float`.
    pub fn length_in_ticks(self) -> i64 {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "Mth.ceil's (int) cast of a positive float"
        )]
        let ticks = (self.length_in_seconds * 20.0).ceil() as i32;
        i64::from(ticks)
    }

    /// `hasFinished`: the song has played its length plus [`SONG_END_PADDING_TICKS`].
    pub fn has_finished(self, ticks_elapsed: i64) -> bool {
        ticks_elapsed >= self.length_in_ticks() + SONG_END_PADDING_TICKS
    }
}

/// The song of canonical registry id `id` (the network id, as `jukebox_playable` holds it):
/// the id names the song in the canonical registry, and the running version's data gives its
/// properties.
pub fn song(id: u32) -> Option<Song> {
    let version = plank_data::game_data::current();
    let canonical = plank_data::translation::canonical_version();
    let name = plank_data::registry::synced_registry_for(canonical, SONG_REGISTRY)?.entry(id)?;
    songs(version).get(name).copied().flatten()
}

/// `version`'s songs by name, from its registry data (built once per version).
fn songs(version: plank_data::GameVersion) -> &'static HashMap<String, Option<Song>> {
    static SONGS: [OnceLock<HashMap<String, Option<Song>>>; 2] = [OnceLock::new(), OnceLock::new()];
    let slot = match version {
        plank_data::GameVersion::V26_3 => &SONGS[0],
        plank_data::GameVersion::V26_4 => &SONGS[1],
    };
    slot.get_or_init(|| {
        let names = plank_data::registry::synced_registry_for(version, SONG_REGISTRY)
            .map_or_default(|registry| registry.entries);
        let data = plank_data::registry::registry_data_tables(version)
            .iter()
            .find(|(registry, _)| *registry == SONG_REGISTRY)
            .map_or_default(|(_, data)| *data);
        names
            .iter()
            .zip(data)
            .map(|(name, (_, json))| {
                let parsed = (|| {
                    let value: serde_json::Value = serde_json::from_str(json).ok()?;
                    #[allow(clippy::cast_possible_truncation, reason = "the codec reads a float")]
                    let length_in_seconds = value.get("length_in_seconds")?.as_f64()? as f32;
                    let comparator_output =
                        i32::try_from(value.get("comparator_output")?.as_i64()?).ok()?;
                    Some(Song {
                        length_in_seconds,
                        comparator_output,
                    })
                })();
                ((*name).to_owned(), parsed)
            })
            .collect()
    })
}

/// `JukeboxSong.fromStack`: the song id of `stack`'s `jukebox_playable` component.
pub fn song_of(stack: &ItemStack) -> Option<u32> {
    match stack.get(ComponentType::JUKEBOX_PLAYABLE) {
        Some(ComponentValue::Ref(id)) => Some(*id),
        _ => None,
    }
}

/// `ValueInput.getLong`: any numeric tag's `long` value (floating ones truncated).
fn numeric_long(nbt: &Compound, key: &str) -> Option<i64> {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java's (long) double saturates like Rust's cast"
    )]
    Some(match *nbt.get(key)? {
        Tag::Byte(v) => i64::from(v),
        Tag::Short(v) => i64::from(v),
        Tag::Int(v) => i64::from(v),
        Tag::Long(v) => v,
        Tag::Float(v) => f64::from(v) as i64,
        Tag::Double(v) => v as i64,
        _ => return None,
    })
}

/// A jukebox's own live keys (`RecordItem`, `ticks_since_song_started`) and its song player.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JukeboxLive {
    /// The disc (`RecordItem`; empty without one).
    pub item: ItemSlot,
    /// The playing song's registry id (`JukeboxSongPlayer.song`), `None` when nothing plays.
    pub song: Option<u32>,
    /// Ticks since the playing song started.
    pub ticks_since_song_started: i64,
    /// The playlist position (`playlist_position`, 26.4): the container slot above whose disc
    /// plays or played last; `None` when there is none.
    pub playlist_position: Option<i32>,
}

impl JukeboxLive {
    /// `loadAdditional`: the disc, and a saved progress resumes its song unless it has
    /// finished (`setSongWithoutPlaying`).
    pub fn decode(nbt: &Compound) -> Self {
        let item = nbt
            .compound(RECORD_ITEM)
            .map_or(ItemSlot::Empty, ItemSlot::from_nbt);
        let mut live = Self {
            item,
            song: None,
            ticks_since_song_started: 0,
            playlist_position: if is_26_4() {
                numeric_long(nbt, PLAYLIST_POSITION).and_then(|value| i32::try_from(value).ok())
            } else {
                None
            },
        };
        if let Some(ticks) = numeric_long(nbt, TICKS_SINCE_SONG_STARTED)
            && let Some(id) = live.item.stack().and_then(song_of)
            && song(id).is_some_and(|song| !song.has_finished(ticks))
        {
            live.song = Some(id);
            live.ticks_since_song_started = ticks;
        }
        live
    }

    /// `saveAdditional`: `RecordItem` with a disc, `ticks_since_song_started` while a song
    /// plays; the keys are removed otherwise. A disc that fails to encode keeps its saved form.
    pub fn encode(&self, nbt: &mut Compound) {
        match self.item.to_nbt() {
            Ok(Some(item)) => {
                nbt.insert(RECORD_ITEM, item);
            }
            Ok(None) => {
                nbt.remove(RECORD_ITEM);
            }
            Err(_) => {}
        }
        if self.song.is_some() {
            nbt.insert(TICKS_SINCE_SONG_STARTED, self.ticks_since_song_started);
        } else {
            nbt.remove(TICKS_SINCE_SONG_STARTED);
        }
        match (is_26_4(), self.playlist_position) {
            (true, Some(position)) => {
                nbt.insert(PLAYLIST_POSITION, position);
            }
            _ => {
                nbt.remove(PLAYLIST_POSITION);
            }
        }
    }

    /// The decoded disc, if any.
    pub fn disc(&self) -> Option<&ItemStack> {
        self.item.stack().filter(|stack| !stack.is_empty())
    }

    /// `getComparatorOutput`: the disc's song's comparator output, 0 without one.
    pub fn comparator_output(&self) -> i32 {
        self.disc()
            .and_then(song_of)
            .and_then(song)
            .map_or(0, |song| song.comparator_output)
    }
}

/// The live jukebox at `pos`, if it is decoded.
fn live_jukebox(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<&mut JukeboxLive> {
    match world.context().block_entities.get_mut(pos) {
        Some(Live {
            state: LiveState::Jukebox(jukebox),
            ..
        }) => Some(jukebox),
        _ => None,
    }
}

/// `onSongChanged`: six-neighbour updates around the jukebox, then one `setChanged`
/// (committed: written through, the comparators hear it). With `counted` false the
/// `setChanged` is suppressed (Paper's hopper insertion and pull, see
/// [`set_the_item_quietly`]).
fn song_changed(world: &mut dyn BlockWorld, pos: BlockPos, counted: bool) {
    let block = block_id(world.state(pos));
    updater::update_neighbors_at(world, pos, block, None);
    if counted {
        world.context().block_entities.set_changed(pos);
    }
    commit(world, pos);
}

/// Pushes a level event of the jukebox at `pos` for everyone in range.
fn level_event(world: &mut dyn BlockWorld, event: i32, pos: BlockPos, data: i32) {
    world.context().events.push(WorldEvent::LevelEvent {
        event,
        pos,
        data,
        global: false,
        except: None,
    });
}

/// `JukeboxSongPlayer.play`: the song starts from 0 (level event 1010), then the song change.
fn play(world: &mut dyn BlockWorld, pos: BlockPos, id: u32, counted: bool) {
    if let Some(jukebox) = live_jukebox(world, pos) {
        jukebox.song = Some(id);
        jukebox.ticks_since_song_started = 0;
    }
    level_event(world, PLAY_EVENT, pos, i32::try_from(id).unwrap_or(0));
    // `level.gameEvent(GameEvent.JUKEBOX_PLAY, pos, ...)`: the allay's jukebox listener.
    crate::entity::mob::kinds::allay::on_jukebox_play(world, pos, true);
    song_changed(world, pos, counted);
}

/// `JukeboxSongPlayer.stop`: a playing song stops (the stop game event, level event 1011, then
/// the song change). Returns whether one was playing.
fn stop(world: &mut dyn BlockWorld, pos: BlockPos, counted: bool) -> bool {
    let Some(jukebox) = live_jukebox(world, pos).filter(|jukebox| jukebox.song.is_some()) else {
        return false;
    };
    jukebox.song = None;
    jukebox.ticks_since_song_started = 0;
    let state = world.state(pos);
    world.post_game_event(
        GameEvent::JUKEBOX_STOP_PLAY,
        block_center(pos),
        &GameEventContext::of_state(state),
    );
    level_event(world, STOP_EVENT, pos, 0);
    // `level.gameEvent(GameEvent.JUKEBOX_STOP_PLAY, pos, ...)`: the allay's jukebox listener.
    crate::entity::mob::kinds::allay::on_jukebox_play(world, pos, false);
    song_changed(world, pos, counted);
    true
}

/// `notifyItemChangedInJukebox`: `has_record` follows the disc (flags 2) while the block is a
/// jukebox, then `block_change` with the new state.
fn notify_item_changed(world: &mut dyn BlockWorld, pos: BlockPos, inserted: bool) {
    let state = world.state(pos);
    if reactor(state) == Reactor::Jukebox {
        let new_state = with_bool(state, "has_record", inserted);
        set_block(world, pos, new_state, UpdateFlags::CLIENTS, UPDATE_LIMIT);
        world.post_game_event(
            GameEvent::BLOCK_CHANGE,
            block_center(pos),
            &GameEventContext::of_state(new_state),
        );
    }
}

/// `JukeboxBlockEntity.setTheItem` on the jukebox at `pos` (decoded into the store): the disc
/// is `item` (empty to remove it), `has_record` follows, and the disc's song plays, or a
/// playing song stops. Hoppers, droppers and crafters insert and hoppers pull through
/// [`set_the_item_quietly`] ([`crate::container::insert`]). Returns `false` when nothing at
/// `pos` is a live jukebox.
pub fn set_the_item(world: &mut dyn BlockWorld, pos: BlockPos, item: ItemStack) -> bool {
    set_item(world, pos, item, true)
}

/// [`set_the_item`] under Paper's "Optimize Hoppers" suppression: the song change's
/// `setChanged` does not count (the hopper insertion and pull count their own afterwards,
/// [`crate::container::insert`]); the neighbour updates still run.
pub fn set_the_item_quietly(world: &mut dyn BlockWorld, pos: BlockPos, item: ItemStack) -> bool {
    set_item(world, pos, item, false)
}

/// `setTheItem`, its song change's `setChanged` counted or not.
fn set_item(world: &mut dyn BlockWorld, pos: BlockPos, item: ItemStack, counted: bool) -> bool {
    if ensure(world, pos).is_none() {
        return false;
    }
    let inserted = !item.is_empty();
    let id = song_of(&item);
    let Some(jukebox) = live_jukebox(world, pos) else {
        return false;
    };
    jukebox.item = ItemSlot::from_stack(item);
    notify_item_changed(world, pos, inserted);
    match id.filter(|_| inserted) {
        Some(id) => play(world, pos, id, counted),
        None => {
            stop(world, pos, counted);
        }
    }
    true
}

/// `JukeboxBlock.setPlacedBy`: a jukebox placed from an item whose block entity data holds a
/// `RecordItem` (already applied to the block entity) writes `has_record` true with flags 2.
pub fn set_placed_by(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let has_record_item = world
        .block_entity(pos)
        .is_some_and(|entity| entity.nbt.contains_key(RECORD_ITEM));
    if has_record_item && reactor(state) == Reactor::Jukebox {
        set_block(
            world,
            pos,
            with_bool(state, "has_record", true),
            UpdateFlags::CLIENTS,
            UPDATE_LIMIT,
        );
    }
}

/// `canPlaceItem`: a hopper or dropper may insert `stack` when it is playable and the
/// jukebox at `pos` holds no disc.
pub fn can_place_item(world: &mut dyn BlockWorld, pos: BlockPos, stack: &ItemStack) -> bool {
    stack.has(ComponentType::JUKEBOX_PLAYABLE)
        && ensure(world, pos).is_some()
        && live_jukebox(world, pos).is_some_and(|jukebox| jukebox.item.is_empty())
}

/// The ticker of jukeboxes (only while `has_record`; see the module documentation).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let stopped = with_live_ticking(world, pos, |world, live| {
        let LiveState::Jukebox(jukebox) = &mut live.state else {
            return false;
        };
        let Some(id) = jukebox.song else {
            return false;
        };
        if song(id).is_none_or(|song| song.has_finished(jukebox.ticks_since_song_started)) {
            jukebox.song = None;
            jukebox.ticks_since_song_started = 0;
            let state = world.state(pos);
            world.post_game_event(
                GameEvent::JUKEBOX_STOP_PLAY,
                block_center(pos),
                &GameEventContext::of_state(state),
            );
            level_event(world, STOP_EVENT, pos, 0);
            return true;
        }
        // `shouldEmitJukeboxPlayingEvent`: every 20 ticks, before the counter advances.
        if jukebox.ticks_since_song_started % 20 == 0 {
            let state = world.state(pos);
            world.post_game_event(
                GameEvent::JUKEBOX_PLAY,
                block_center(pos),
                &GameEventContext::of_state(state),
            );
        }
        jukebox.ticks_since_song_started += 1;
        false
    });
    // The song change runs with the entry back in the store: the neighbours read it.
    if stopped == Some(true) {
        song_changed(world, pos, true);
    }
}

/// `JukeboxBlock.useItemOn`: a `jukebox_playable` disc is inserted (see the module
/// documentation); with a disc already in, or another item, the empty-hand use is asked.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = hand;
    if get_bool(state, "has_record") || !stack.has(ComponentType::JUKEBOX_PLAYABLE) {
        return Some(UseOutcome::of(InteractionResult::TryWithEmptyHand));
    }
    // `consumeAndReturn(1, player)`: taken before the block entity is looked up.
    let inserted = stack.copy_with_count(1);
    if !context.placer.infinite_materials() {
        stack.shrink(1);
    }
    set_the_item(world, hit.pos, inserted);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `popOutTheItem`: the disc leaves the jukebox at `pos` and drops above it, then the song
/// change runs again. Nothing without a disc.
fn pop_out_the_item(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(disc) = live_jukebox(world, pos).and_then(|jukebox| jukebox.disc().cloned()) else {
        return;
    };
    set_the_item(world, pos, ItemStack::EMPTY);
    // `atLowerCornerWithOffset(0.5, 1.01, 0.5).offsetRandomXZ(random, 0.7)`.
    let random = &mut world.context().random;
    let dx = f64::from((random.next_float() - 0.5) * 0.7);
    let dz = f64::from((random.next_float() - 0.5) * 0.7);
    world.context().events.push(WorldEvent::SpawnItem {
        pos: [
            f64::from(pos.x) + 0.5 + dx,
            f64::from(pos.y) + 1.01,
            f64::from(pos.z) + 0.5 + dz,
        ],
        stack: disc,
        motion: None,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
        owner: None,
    });
    song_changed(world, pos, true);
}

/// `preRemoveSideEffects` (`popOutTheItem`) of the jukebox block entity `entity` at `pos`,
/// removed while the block there is already the new one: with a disc, the disc leaves (a
/// playing song stops: level event 1011 and the song change; `has_record` is not written,
/// the block being no jukebox any more), drops above the block as an ejected disc does
/// (`random` for the offset), and the song change runs again. The song changes update the
/// neighbours and the comparators around with the removed jukebox's block (the block entity
/// still holds its old state); the entry itself is dropped right after. Reads the live entry
/// when it is decoded, else the NBT.
pub fn pop_on_removal(
    world: &mut dyn BlockWorld,
    random: &mut dyn RandomSource,
    pos: BlockPos,
    old_state: u16,
    nbt: &Compound,
) {
    let live = live_jukebox(world, pos).map_or_else(|| JukeboxLive::decode(nbt), |j| j.clone());
    let Some(disc) = live.disc().cloned() else {
        return;
    };
    if let Some(jukebox) = live_jukebox(world, pos) {
        *jukebox = JukeboxLive::default();
    }
    let block = block_id(old_state);
    let removed_song_changed = |world: &mut dyn BlockWorld| {
        updater::update_neighbors_at(world, pos, block, None);
        crate::redstone::signal::update_neighbour_for_output_signal(world, pos, block);
    };
    if live.song.is_some() {
        world.post_game_event(
            GameEvent::JUKEBOX_STOP_PLAY,
            block_center(pos),
            &GameEventContext::of_state(world.state(pos)),
        );
        level_event(world, STOP_EVENT, pos, 0);
        removed_song_changed(world);
    }
    // `atLowerCornerWithOffset(0.5, 1.01, 0.5).offsetRandomXZ(random, 0.7)`.
    let dx = f64::from((random.next_float() - 0.5) * 0.7);
    let dz = f64::from((random.next_float() - 0.5) * 0.7);
    world.context().events.push(WorldEvent::SpawnItem {
        pos: [
            f64::from(pos.x) + 0.5 + dx,
            f64::from(pos.y) + 1.01,
            f64::from(pos.z) + 0.5 + dz,
        ],
        stack: disc,
        motion: None,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
        owner: None,
    });
    removed_song_changed(world);
}

/// `JukeboxBlockEntity.setRemoved`: a removed jukebox block entity posts `jukebox_stop_play`
/// and sends level event 1011 (stop) whether or not a song played.
pub fn set_removed(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    world.post_game_event(
        GameEvent::JUKEBOX_STOP_PLAY,
        block_center(pos),
        &GameEventContext::of_state(state),
    );
    level_event(world, STOP_EVENT, pos, 0);
}

/// `JukeboxBlock.useWithoutItem`: with `has_record` and its block entity, the disc is ejected
/// (`SUCCESS`, also when the jukebox turns out to be empty); otherwise `PASS`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = context;
    let pos = hit.pos;
    if !get_bool(state, "has_record") || ensure(world, pos).is_none() {
        return Some(UseOutcome::of(InteractionResult::Pass));
    }
    pop_out_the_item(world, pos);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `JukeboxBlock.isSignalSource`: always.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// Whether the jukebox at `pos` plays a song: its live entry, else its saved progress.
pub fn is_playing(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    match world.context_ref().block_entities.get(pos) {
        Some(Live {
            state: LiveState::Jukebox(jukebox),
            ..
        }) => jukebox.song.is_some(),
        _ => world
            .block_entity(pos)
            .filter(|entity| plank_world::is_valid_for(entity.kind, world.state(pos)))
            .is_some_and(|entity| JukeboxLive::decode(&entity.nbt).song.is_some()),
    }
}

/// `getSignal` (`ownSignal`): 15 on every side while a song plays.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (state, direction);
    if is_playing(world, pos) {
        MAX_SIGNAL
    } else {
        0
    }
}

/// `getAnalogOutputSignal`: the disc's song's comparator output (0 without its block entity).
pub fn analog_output(world: &mut dyn BlockWorld, pos: BlockPos) -> i32 {
    if ensure(world, pos).is_none() {
        return 0;
    }
    live_jukebox(world, pos).map_or(0, |jukebox| jukebox.comparator_output())
}

#[cfg(test)]
mod tests {
    use plank_items::ItemId;
    use plank_types::{GameMode, Vec3};

    use super::*;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::Placer;
    use crate::interaction::use_on::ContainerUse;
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;

    const POS: BlockPos = BlockPos::new(2, -60, 2);
    /// A comparator reading the jukebox (facing north: its input is `POS`).
    const COMPARATOR: BlockPos = BlockPos::new(2, -60, 3);

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).expect(name), count)
    }

    fn placer(mode: GameMode) -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode,
            yaw: 0.0,
            pitch: 60.0,
            eyes: Vec3::new(2.5, -58.38, -0.5),
            feet: Vec3::new(2.5, -60.0, -0.5),
            secondary_use: false,
            op_level: 0,
        }
    }

    fn hit() -> Hit {
        Hit {
            pos: POS,
            face: Direction::Up,
            location: Vec3::new(2.5, -59.0, 2.5),
            inside: false,
        }
    }

    /// Runs `f` with a use context of a player in `mode`.
    fn with_context<R>(mode: GameMode, f: impl FnOnce(&mut UseContext<'_, '_>) -> R) -> R {
        let who = placer(mode);
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
        let containers: &mut ContainerUse<'_> = &mut no_containers;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &who,
            signs: &mut signs,
            random: &mut random,
            containers,
            sequences: None,
            hotbar: None,
        };
        f(&mut context)
    }

    fn insert(world: &mut MemoryWorld, mode: GameMode, disc: &mut ItemStack) -> InteractionResult {
        let state = world.state(POS);
        with_context(mode, |context| {
            use_item_on(world, context, Hand::Main, disc, state, hit())
                .unwrap()
                .result
        })
    }

    fn eject(world: &mut MemoryWorld) -> InteractionResult {
        let state = world.state(POS);
        with_context(GameMode::Survival, |context| {
            use_without_item(world, context, state, hit())
                .unwrap()
                .result
        })
    }

    fn live(world: &MemoryWorld) -> JukeboxLive {
        match world
            .context_ref()
            .block_entities
            .get(POS)
            .map(|live| &live.state)
        {
            Some(LiveState::Jukebox(jukebox)) => jukebox.clone(),
            other => panic!("not a jukebox: {other:?}"),
        }
    }

    /// A spawned item: where, and the stack.
    type Spawned = ([f64; 3], ItemStack);

    /// The level events `(event, data)` and spawned stacks pushed since the last call.
    fn take_events(world: &mut MemoryWorld) -> (Vec<(i32, i32)>, Vec<Spawned>) {
        let mut levels = Vec::new();
        let mut spawns = Vec::new();
        for event in world.context().events.drain() {
            match event {
                WorldEvent::LevelEvent { event, data, .. } => levels.push((event, data)),
                WorldEvent::SpawnItem { pos, stack, .. } => spawns.push((pos, stack)),
                _ => {}
            }
        }
        (levels, spawns)
    }

    fn unsaved(world: &MemoryWorld) -> bool {
        world.chunk(POS.chunk()).unwrap().is_unsaved()
    }

    fn comparator_output(world: &MemoryWorld) -> Option<i32> {
        world.block_entity(COMPARATOR)?.nbt.int("OutputSignal")
    }

    fn has_record(world: &MemoryWorld) -> bool {
        get_bool(world.state(POS), "has_record")
    }

    fn ticking(world: &MemoryWorld) -> bool {
        world
            .context_ref()
            .tickers
            .tickers()
            .iter()
            .any(|ticker| ticker.pos == POS)
    }

    /// GX: inserting a disc posts `block_change`; while it plays `jukebox_play` every 20
    /// ticks; ejecting posts `block_change` then `jukebox_stop_play`.
    #[test]
    fn jukebox_posts_play_and_stop() {
        let mut world = MemoryWorld::new();
        let jukebox = plank_data::blocks::default_state("minecraft:jukebox").unwrap();
        world.set_block_default(POS, jukebox, UpdateFlags::ALL);
        world.listen(POS, 16);
        let events = |world: &mut MemoryWorld| -> Vec<GameEvent> {
            world
                .take_game_events()
                .iter()
                .map(|post| post.event)
                .collect()
        };
        let mut disc = stack("minecraft:music_disc_11", 1);
        assert_eq!(
            insert(&mut world, GameMode::Survival, &mut disc),
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(events(&mut world), [GameEvent::BLOCK_CHANGE]);
        world.step(1);
        assert_eq!(events(&mut world), [GameEvent::JUKEBOX_PLAY]);
        world.step(20);
        assert_eq!(events(&mut world), [GameEvent::JUKEBOX_PLAY]);
        eject(&mut world);
        assert_eq!(
            events(&mut world),
            [GameEvent::BLOCK_CHANGE, GameEvent::JUKEBOX_STOP_PLAY]
        );
        // With no listener the posts do nothing.
        let mut world = MemoryWorld::new();
        world.set_block_default(POS, jukebox, UpdateFlags::ALL);
        let mut disc = stack("minecraft:music_disc_11", 1);
        insert(&mut world, GameMode::Survival, &mut disc);
        world.step(1);
        assert!(world.game_events().is_empty());
    }

    /// D35, GR §1.12: a disc goes in by use (`has_record` with flags 2, the ticker, level event
    /// 1010 with the song id, the song change: comparators read the disc's song); the song ends
    /// after its length in ticks plus 20 (level event 1011, the counter written through
    /// quietly until then); use ejects it (the item above the jukebox, `has_record` false, the
    /// comparator back to 0); ejecting a playing disc stops its song first. The jukebox is a
    /// signal source of 15 while a song plays.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one jukebox through its life")]
    fn jukebox_insert_eject_end_comparator() {
        let mut world = MemoryWorld::new();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        world.put(BlockPos::new(2, -61, 3), stone);
        let jukebox = plank_data::blocks::default_state("minecraft:jukebox").unwrap();
        world.set_block_default(POS, jukebox, UpdateFlags::ALL);
        let comparator = plank_data::blocks::block("minecraft:comparator")
            .unwrap()
            .state_with(&[("facing", "north")])
            .unwrap();
        world.set_block_default(COMPARATOR, comparator, UpdateFlags::ALL);
        world.step(3);
        assert!(!ticking(&world), "no ticker without a record");
        assert_eq!(analog_output(&mut world, POS), 0);
        take_events(&mut world);
        world.mark_saved(POS.chunk());

        // Not a disc: the empty-hand use is asked.
        let mut stone_item = stack("minecraft:stone", 1);
        assert_eq!(
            insert(&mut world, GameMode::Survival, &mut stone_item),
            InteractionResult::TryWithEmptyHand
        );
        // Disc 11 (song 0: 71 s, comparator 11) in survival: used up.
        let mut disc = stack("minecraft:music_disc_11", 1);
        assert_eq!(
            insert(&mut world, GameMode::Survival, &mut disc),
            InteractionResult::Success(SwingSource::Client)
        );
        assert!(disc.is_empty());
        assert!(has_record(&world));
        assert!(ticking(&world));
        let keys = live(&world);
        assert_eq!(keys.disc(), Some(&stack("minecraft:music_disc_11", 1)));
        assert_eq!((keys.song, keys.ticks_since_song_started), (Some(0), 0));
        assert_eq!(take_events(&mut world).0, [(PLAY_EVENT, 0)]);
        assert!(unsaved(&world));
        let nbt = world.block_entity(POS).unwrap().nbt.clone();
        assert!(nbt.compound(RECORD_ITEM).is_some());
        assert_eq!(nbt.long(TICKS_SINCE_SONG_STARTED), Some(0));
        assert_eq!(analog_output(&mut world, POS), 11);
        assert_eq!(
            signal(&world, world.state(POS), POS, Direction::North),
            MAX_SIGNAL
        );
        world.step(3);
        assert_eq!(comparator_output(&world), Some(11));
        // With a disc in, another disc asks for the empty-hand use.
        let mut other = stack("minecraft:music_disc_13", 1);
        assert_eq!(
            insert(&mut world, GameMode::Survival, &mut other),
            InteractionResult::TryWithEmptyHand
        );
        assert_eq!(other.count(), 1);

        // The counter ticks quietly: the chunk stays saved, the NBT follows.
        world.mark_saved(POS.chunk());
        world.step(7);
        assert_eq!(live(&world).ticks_since_song_started, 10);
        assert!(!unsaved(&world));
        assert_eq!(
            world
                .block_entity(POS)
                .unwrap()
                .nbt
                .long(TICKS_SINCE_SONG_STARTED),
            Some(10)
        );
        // 71 s = 1420 ticks, plus 20: still playing at 1440, stopped in the next tick.
        let song_11 = Song {
            length_in_seconds: 71.0,
            comparator_output: 11,
        };
        assert_eq!(song(0), Some(song_11));
        assert_eq!(song_11.length_in_ticks(), 1420);
        world.step(1430);
        assert_eq!(live(&world).song, Some(0));
        assert!(take_events(&mut world).0.is_empty());
        world.step(1);
        assert_eq!(live(&world).song, None);
        assert_eq!(take_events(&mut world).0, [(STOP_EVENT, 0)]);
        assert!(unsaved(&world));
        assert!(
            !world
                .block_entity(POS)
                .unwrap()
                .nbt
                .contains_key(TICKS_SINCE_SONG_STARTED)
        );
        assert_eq!(signal(&world, world.state(POS), POS, Direction::North), 0);
        // The disc is still in: `has_record`, the comparator still reads it.
        assert!(has_record(&world));
        assert_eq!(analog_output(&mut world, POS), 11);

        // Eject: the disc above the jukebox, no 1011 (nothing plays), the comparator to 0.
        assert_eq!(
            eject(&mut world),
            InteractionResult::Success(SwingSource::Client)
        );
        let (levels, spawns) = take_events(&mut world);
        assert!(levels.is_empty());
        assert_eq!(spawns.len(), 1);
        let (at, item) = &spawns[0];
        assert_eq!(item, &stack("minecraft:music_disc_11", 1));
        assert!((at[1] - (-58.99)).abs() < 1e-9);
        assert!((at[0] - 2.5).abs() <= 0.35 && (at[2] - 2.5).abs() <= 0.35);
        assert!(!has_record(&world));
        assert!(live(&world).item.is_empty());
        assert!(
            !world
                .block_entity(POS)
                .unwrap()
                .nbt
                .contains_key(RECORD_ITEM)
        );
        assert_eq!(analog_output(&mut world, POS), 0);
        world.step(3);
        assert!(!ticking(&world));
        assert_eq!(comparator_output(&world), Some(0));
        // Ejecting an empty jukebox passes.
        assert_eq!(eject(&mut world), InteractionResult::Pass);

        // A creative player keeps the disc; ejecting while it plays stops the song first.
        let mut disc = stack("minecraft:music_disc_13", 1);
        insert(&mut world, GameMode::Creative, &mut disc);
        assert_eq!(disc.count(), 1);
        assert_eq!(take_events(&mut world).0, [(PLAY_EVENT, 1)]);
        assert_eq!(analog_output(&mut world, POS), 1);
        world.step(5);
        eject(&mut world);
        let (levels, spawns) = take_events(&mut world);
        assert_eq!(levels, [(STOP_EVENT, 0)]);
        assert_eq!(spawns.len(), 1);
    }

    /// D25's should (`ContainerSingleItem`): the insertion hoppers, droppers and crafters
    /// share puts one playable disc into an empty jukebox (the rest handed back; the song
    /// starts, `has_record`), refuses anything else and a second disc; a hopper below pulls
    /// the disc out only while it has an empty slot (`canTakeItem`), which stops the song.
    #[test]
    fn jukebox_hopper_insert() {
        use crate::container::insert::{self, Receiver, ReceiverKind};

        let mut world = MemoryWorld::new();
        let jukebox = plank_data::blocks::default_state("minecraft:jukebox").unwrap();
        world.set_block_default(POS, jukebox, UpdateFlags::ALL);
        take_events(&mut world);
        world.mark_saved(POS.chunk());

        let stone = stack("minecraft:stone", 3);
        assert_eq!(
            insert::insert(&mut world, POS, Direction::Up, stone.clone()),
            stone
        );
        assert!(!has_record(&world));
        let left = insert::insert(
            &mut world,
            POS,
            Direction::Up,
            stack("minecraft:music_disc_11", 2),
        );
        assert_eq!(left, stack("minecraft:music_disc_11", 1));
        assert!(has_record(&world));
        let keys = live(&world);
        assert_eq!(keys.disc(), Some(&stack("minecraft:music_disc_11", 1)));
        assert_eq!(keys.song, Some(0));
        assert_eq!(take_events(&mut world).0, [(PLAY_EVENT, 0)]);
        assert!(unsaved(&world));
        assert!(
            world
                .block_entity(POS)
                .unwrap()
                .nbt
                .compound(RECORD_ITEM)
                .is_some()
        );
        let jukebox = insert::receiver_at(&mut world, POS).unwrap();
        assert!(insert::is_full(&world, jukebox, Direction::Up));
        let other = stack("minecraft:music_disc_13", 1);
        assert_eq!(
            insert::insert(&mut world, POS, Direction::Up, other.clone()),
            other
        );

        // A hopper below with every slot taken cannot pull; with one free it can.
        let below = BlockPos::new(2, -61, 2);
        let hopper_state = plank_data::blocks::default_state("minecraft:hopper").unwrap();
        world.set_block_default(below, hopper_state, UpdateFlags::ALL);
        let hopper = Receiver::Single {
            pos: below,
            kind: ReceiverKind::Plain,
        };
        assert!(crate::block_entity::ensure(&mut world, below).is_some());
        for _ in 0..5 {
            let rest = insert::insert_into(
                &mut world,
                hopper,
                Direction::Up,
                stack("minecraft:stone", 64),
            );
            assert!(rest.is_empty());
        }
        let disc = stack("minecraft:music_disc_11", 1);
        assert_eq!(insert::exposed_slots(&world, jukebox, Direction::Down), [0]);
        assert_eq!(
            insert::slot(&world, jukebox, 0),
            ItemSlot::Stack(disc.clone())
        );
        assert!(!insert::can_take(
            &world,
            jukebox,
            hopper,
            0,
            &disc,
            Direction::Down
        ));
        insert::take(&mut world, hopper, 4, 64);
        assert!(insert::can_take(
            &world,
            jukebox,
            hopper,
            0,
            &disc,
            Direction::Down
        ));
        take_events(&mut world);
        insert::take(&mut world, jukebox, 0, 1);
        assert!(!has_record(&world));
        assert!(live(&world).item.is_empty());
        assert_eq!(live(&world).song, None);
        assert_eq!(take_events(&mut world).0, [(STOP_EVENT, 0)]);
        assert!(
            !world
                .block_entity(POS)
                .unwrap()
                .nbt
                .contains_key(RECORD_ITEM)
        );
    }

    /// Removal (`preRemoveSideEffects`, then `setRemoved`): a playing jukebox stops its song
    /// (1011) and pops its disc above, then the removed block entity sends 1011 again; a
    /// jukebox with a finished song only drops its disc before that 1011, and an empty one
    /// sends the one 1011.
    #[test]
    fn removal_stops_the_song_and_drops_the_disc() {
        let air = plank_data::blocks::default_state("minecraft:air").unwrap();
        let jukebox = plank_data::blocks::default_state("minecraft:jukebox").unwrap();
        let mut world = MemoryWorld::new();
        world.set_block_default(POS, jukebox, UpdateFlags::ALL);
        let mut disc = stack("minecraft:music_disc_11", 1);
        insert(&mut world, GameMode::Survival, &mut disc);
        world.step(2);
        take_events(&mut world);
        world.set_block_default(POS, air, UpdateFlags::ALL);
        let (levels, spawns) = take_events(&mut world);
        assert_eq!(levels, [(STOP_EVENT, 0), (STOP_EVENT, 0)]);
        assert_eq!(spawns.len(), 1);
        let (at, item) = &spawns[0];
        assert_eq!(item, &stack("minecraft:music_disc_11", 1));
        assert!((at[1] - (-58.99)).abs() < 1e-9);
        assert!(world.block_entity(POS).is_none());

        // A disc whose song ended: no stop of the song, the disc, then `setRemoved`.
        world.set_block_default(POS, jukebox, UpdateFlags::ALL);
        let mut disc = stack("minecraft:music_disc_11", 1);
        insert(&mut world, GameMode::Survival, &mut disc);
        world.step(1445);
        assert_eq!(live(&world).song, None);
        take_events(&mut world);
        world.set_block_default(POS, air, UpdateFlags::ALL);
        let (levels, spawns) = take_events(&mut world);
        assert_eq!(levels, [(STOP_EVENT, 0)]);
        assert_eq!(spawns.len(), 1);

        // An empty jukebox.
        world.set_block_default(POS, jukebox, UpdateFlags::ALL);
        take_events(&mut world);
        world.set_block_default(POS, air, UpdateFlags::ALL);
        let (levels, spawns) = take_events(&mut world);
        assert_eq!(levels, [(STOP_EVENT, 0)]);
        assert!(spawns.is_empty());
    }

    /// `setPlacedBy`: a placed jukebox whose block entity data brought a `RecordItem` gets
    /// `has_record` (flags 2) and its ticker; the disc does not play.
    #[test]
    fn placed_with_a_record_item() {
        let mut world = MemoryWorld::new();
        let jukebox = plank_data::blocks::default_state("minecraft:jukebox").unwrap();
        world.set_block_default(POS, jukebox, UpdateFlags::ALL);
        set_placed_by(&mut world, jukebox, POS);
        assert!(!has_record(&world));
        let disc = stack("minecraft:music_disc_11", 1).to_nbt().unwrap();
        world
            .block_entity_mut(POS)
            .unwrap()
            .nbt
            .insert(RECORD_ITEM, disc);
        set_placed_by(&mut world, jukebox, POS);
        assert!(has_record(&world));
        assert!(ticking(&world));
        assert_eq!(analog_output(&mut world, POS), 11);
        assert_eq!(live(&world).song, None);
    }

    /// `loadAdditional`: a saved progress resumes the disc's song unless it has finished; the
    /// codec writes the progress only while a song plays.
    #[test]
    fn saved_progress_resumes_unless_finished() {
        let disc = stack("minecraft:music_disc_11", 1).to_nbt().unwrap();
        let mut nbt = Compound::new();
        nbt.insert(RECORD_ITEM, disc);
        nbt.insert(TICKS_SINCE_SONG_STARTED, 100_i64);
        let live = JukeboxLive::decode(&nbt);
        assert_eq!((live.song, live.ticks_since_song_started), (Some(0), 100));
        let mut written = Compound::new();
        live.encode(&mut written);
        assert_eq!(written, nbt);
        nbt.insert(TICKS_SINCE_SONG_STARTED, 1440_i64);
        let finished = JukeboxLive::decode(&nbt);
        assert_eq!(finished.song, None);
        assert!(finished.disc().is_some());
        let mut written = nbt.clone();
        finished.encode(&mut written);
        assert!(!written.contains_key(TICKS_SINCE_SONG_STARTED));
        assert!(written.contains_key(RECORD_ITEM));
        JukeboxLive::default().encode(&mut written);
        assert!(!written.contains_key(RECORD_ITEM));
    }

    /// Every song reads its own version's length and comparator output, in one process: the
    /// cache is per version, and the canonical id resolves by name.
    #[test]
    fn every_song_reads_its_own_version() {
        use plank_data::GameVersion;

        let canonical = plank_data::translation::canonical_version();
        let canonical_registry =
            plank_data::registry::synced_registry_for(canonical, SONG_REGISTRY).unwrap();
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            let names = plank_data::registry::synced_registry_for(version, SONG_REGISTRY)
                .unwrap()
                .entries;
            let data = plank_data::registry::registry_data_tables(version)
                .iter()
                .find(|(registry, _)| *registry == SONG_REGISTRY)
                .map(|(_, data)| *data)
                .unwrap();
            assert_eq!(names.len(), data.len());
            for (name, (_, json)) in names.iter().zip(data) {
                let value: serde_json::Value = serde_json::from_str(json).unwrap();
                #[allow(clippy::cast_possible_truncation, reason = "the codec reads a float")]
                let length_in_seconds = value["length_in_seconds"].as_f64().unwrap() as f32;
                let comparator_output =
                    i32::try_from(value["comparator_output"].as_i64().unwrap()).unwrap();
                let id = canonical_registry.id_of(name).unwrap();
                let got = plank_data::game_data::with_version(version, || song(id))
                    .unwrap_or_else(|| panic!("{version} has no song {name}"));
                assert_eq!(got.length_in_seconds, length_in_seconds, "{version} {name}");
                assert_eq!(got.comparator_output, comparator_output, "{version} {name}");
            }
        }
    }

    fn block_with(name: &str, properties: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block(name)
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    /// 26.4: `playlist_mode` is set at placement and follows the block above (a single chest
    /// in `#jukebox_containers` with a container block entity: not a double chest half, not a
    /// barrel, not a chest block without its block entity).
    #[test]
    fn playlist_mode_follows_a_single_chest_above_in_26_4() {
        use crate::blocks::shape_update::ShapeUpdate;
        use crate::interaction::place_context::PlaceContext;

        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let air = plank_data::blocks::default_state("minecraft:air").unwrap();
            let jukebox = plank_data::blocks::default_state("minecraft:jukebox").unwrap();
            let above = BlockPos::new(POS.x, POS.y + 1, POS.z);
            let mut world = MemoryWorld::new();
            let chest = plank_data::blocks::default_state("minecraft:chest").unwrap();
            world.set_block_default(above, chest, UpdateFlags::ALL);
            // Placement under the chest: playlist mode on.
            let who = placer(GameMode::Survival);
            let item = ItemStack::EMPTY;
            let below = BlockPos::new(POS.x, POS.y - 1, POS.z);
            world.put(
                below,
                plank_data::blocks::default_state("minecraft:stone").unwrap(),
            );
            let hit = Hit {
                pos: below,
                face: Direction::Up,
                location: Vec3::new(2.5, -60.0, 2.5),
                inside: false,
            };
            let context = PlaceContext::new(&world, &who, Hand::Main, &item, hit);
            let placed =
                crate::blocks::families::state_for_placement(&world, jukebox, &context).unwrap();
            assert!(get_bool(placed, "playlist_mode"), "placed under a chest");
            world.set_block_default(POS, placed, UpdateFlags::ALL);
            assert!(get_bool(world.state(POS), "playlist_mode"));
            // The chest goes: mode off (shape update and neighbour change).
            world.set_block_default(above, air, UpdateFlags::ALL);
            assert!(
                !get_bool(world.state(POS), "playlist_mode"),
                "chest removed"
            );
            // A double chest half above is not playlist mode.
            world.set_block_default(
                above,
                block_with("minecraft:chest", &[("type", "left")]),
                UpdateFlags::ALL,
            );
            assert!(
                !get_bool(world.state(POS), "playlist_mode"),
                "a left half above"
            );
            // A single chest again: on. A barrel above: off (not in the tag).
            world.set_block_default(above, chest, UpdateFlags::ALL);
            assert!(
                get_bool(world.state(POS), "playlist_mode"),
                "single chest back"
            );
            world.set_block_default(
                above,
                plank_data::blocks::default_state("minecraft:barrel").unwrap(),
                UpdateFlags::ALL,
            );
            assert!(!get_bool(world.state(POS), "playlist_mode"), "barrel above");
            // A chest block without its block entity is no container: a shape update from
            // it turns the mode off.
            world.put(above, chest);
            world.take_block_entity(above);
            let on = with_bool(world.state(POS), "playlist_mode", true);
            let updated = crate::blocks::families::update_shape(
                &mut world,
                &ShapeUpdate {
                    pos: POS,
                    state: on,
                    direction: Direction::Down,
                    neighbor_pos: above,
                    neighbor_state: chest,
                },
            );
            assert!(
                !get_bool(updated, "playlist_mode"),
                "chest without an entity"
            );
        });
    }

    /// 26.3: a chest above a jukebox changes nothing, at placement or later.
    #[test]
    fn playlist_mode_stays_off_in_26_3() {
        use crate::interaction::place_context::PlaceContext;

        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let jukebox = plank_data::blocks::default_state("minecraft:jukebox").unwrap();
            let above = BlockPos::new(POS.x, POS.y + 1, POS.z);
            let mut world = MemoryWorld::new();
            let chest = plank_data::blocks::default_state("minecraft:chest").unwrap();
            world.set_block_default(above, chest, UpdateFlags::ALL);
            let who = placer(GameMode::Survival);
            let item = ItemStack::EMPTY;
            let below = BlockPos::new(POS.x, POS.y - 1, POS.z);
            world.put(
                below,
                plank_data::blocks::default_state("minecraft:stone").unwrap(),
            );
            let hit = Hit {
                pos: below,
                face: Direction::Up,
                location: Vec3::new(2.5, -60.0, 2.5),
                inside: false,
            };
            let context = PlaceContext::new(&world, &who, Hand::Main, &item, hit);
            let placed =
                crate::blocks::families::state_for_placement(&world, jukebox, &context).unwrap();
            assert!(!get_bool(placed, "playlist_mode"), "26.3 placement");
            world.set_block_default(POS, placed, UpdateFlags::ALL);
            assert!(
                !get_bool(world.state(POS), "playlist_mode"),
                "26.3 neighbour"
            );
        });
    }

    /// The saved playlist position round-trips in 26.4 and is dropped in 26.3.
    #[test]
    fn playlist_position_saves_only_in_26_4() {
        let disc = stack("minecraft:music_disc_11", 1).to_nbt().unwrap();
        let mut nbt = Compound::new();
        nbt.insert(RECORD_ITEM, disc);
        nbt.insert("playlist_position", 5_i32);
        let in_26_4 = plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let live = JukeboxLive::decode(&nbt);
            let mut out = Compound::new();
            live.encode(&mut out);
            out
        });
        assert_eq!(in_26_4.int("playlist_position"), Some(5));
        assert!(in_26_4.compound(RECORD_ITEM).is_some());
        let in_26_3 = plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let live = JukeboxLive::decode(&nbt);
            let mut out = Compound::new();
            live.encode(&mut out);
            out
        });
        assert!(!in_26_3.contains_key("playlist_position"));
        assert!(in_26_3.compound(RECORD_ITEM).is_some());
    }
}
