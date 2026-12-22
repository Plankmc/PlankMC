//! Maps in the game loop: the server-wide map saved data, the colour scan over loaded chunks,
//! the update packets, creating a map from an empty map, and the cartography table's clone,
//! lock and scale operations.
//!
//! The saved data lives in one server-wide store ([`ServerState::maps`], like vanilla's
//! server-wide `SavedDataStorage` behind `getMapData`/`setMapData`), so a map made in one
//! level is found in every other; the id counter is server-wide too
//! ([`ServerState::map_index`], the `maps/last_id` document).
//!
//! Locking, cloning and scaling are `MapItemSavedData.locked` / `scaled` and the
//! `map_post_processing` component's `LOCK` / `SCALE`: [`ServerState::clone_map_result`],
//! [`ServerState::lock_map`], [`ServerState::scale_map`] and
//! [`ServerState::post_process_map`] are the functions the cartography table menu calls.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use plank_data::dimension::DimensionType;
use plank_game::exploration::{ExplorationMapRequest, ExplorationMaps};
use plank_game::map::{
    Banner, DecorationType, FrameFacts, HolderFacts, MapData, MapId, MapIndex, MapRuntime,
    MapUpdate, MapWorld,
};
use plank_game::world::events::SoundSource;
use plank_items::codec::Codec;
use plank_items::components::text::Text;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_protocol::packets::play;
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, ChunkPos, Identifier};

use super::ServerState;
use super::player::Player;

/// The map item of a filled map.
const FILLED_MAP: &str = "minecraft:filled_map";
/// The item of an empty map (`Items.MAP`).
const EMPTY_MAP: &str = "minecraft:map";

/// One map and its live state.
pub(crate) struct MapEntry {
    /// The saved data.
    pub data: MapData,
    /// The decorations and per-viewer patches.
    pub runtime: MapRuntime,
}

/// The maps of one level, by id.
#[derive(Default)]
pub(crate) struct Maps {
    maps: BTreeMap<MapId, MapEntry>,
}

impl Maps {
    /// No maps.
    pub fn new() -> Self {
        Self::default()
    }

    /// The map with `id`.
    pub fn get(&self, id: MapId) -> Option<&MapEntry> {
        self.maps.get(&id)
    }

    /// The map with `id`, to change.
    pub fn get_mut(&mut self, id: MapId) -> Option<&mut MapEntry> {
        self.maps.get_mut(&id)
    }

    /// Adds a loaded map (a map loaded from disk replaces nothing: ids are unique). Its
    /// saved banner and frame markers become decorations right away, like vanilla's
    /// saved-data constructor.
    pub fn insert(&mut self, id: MapId, data: MapData) {
        let mut runtime = MapRuntime::new();
        data.seed_runtime(&mut runtime);
        self.maps.insert(id, MapEntry { data, runtime });
    }

    /// Creates a map of `dimension` centred on (`origin_x`, `origin_z`) with a fresh id from
    /// `index` (`MapItem.create`/`createNewSavedData`).
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &mut self,
        index: &mut MapIndex,
        origin_x: f64,
        origin_z: f64,
        scale: i8,
        tracking_position: bool,
        unlimited_tracking: bool,
        dimension: Identifier,
    ) -> MapId {
        let id = index.next_id();
        let data = MapData::fresh(
            origin_x,
            origin_z,
            scale,
            tracking_position,
            unlimited_tracking,
            dimension,
        );
        self.insert(id, data);
        id
    }

    /// Every map whose data changed since it was saved, marked saved.
    pub fn take_dirty(&mut self) -> Vec<(MapId, MapData)> {
        let mut out = Vec::new();
        for (id, entry) in &mut self.maps {
            if entry.data.is_dirty() {
                entry.data.mark_saved();
                out.push((*id, entry.data.clone()));
            }
        }
        out
    }

    /// The ids of the stored maps.
    pub fn ids(&self) -> impl Iterator<Item = MapId> + '_ {
        self.maps.keys().copied()
    }

    /// How many maps the level has.
    #[allow(dead_code, reason = "read by tests and diagnostics")]
    pub fn len(&self) -> usize {
        self.maps.len()
    }

    /// `ItemFrame.remove`'s `removedFromFrame` for a frame that leaves the level: every map
    /// holding a marker of frame entity `entity_id` loses its decoration and saved marker.
    /// Paper does this for every removal reason, a chunk unload included.
    pub fn forget_frame_markers(&mut self, entity_id: i32) {
        for entry in self.maps.values_mut() {
            let frames: Vec<BlockPos> = entry
                .data
                .frames
                .values()
                .filter(|frame| frame.entity_id == entity_id)
                .map(|frame| frame.pos)
                .collect();
            for pos in frames {
                entry
                    .data
                    .removed_from_frame(&mut entry.runtime, pos, entity_id);
            }
        }
    }
}

/// The map's view of a level: its loaded chunks, dimension type and game time.
pub(crate) struct LevelMapWorld<'a> {
    /// The level's chunks.
    pub chunks: &'a super::chunks::ChunkManager,
    /// The level's dimension type.
    pub dimension: &'static DimensionType,
    /// The game time (the nether's marker rotation).
    pub game_time: i64,
}

impl MapWorld for LevelMapWorld<'_> {
    fn has_ceiling(&self) -> bool {
        self.dimension.has_ceiling
    }

    fn min_y(&self) -> i32 {
        self.dimension.min_y
    }

    fn game_time(&self) -> i64 {
        self.game_time
    }

    fn chunk(&self, chunk_x: i32, chunk_z: i32) -> Option<bool> {
        self.chunks
            .get(ChunkPos::new(chunk_x, chunk_z))
            .map(|chunk| chunk.sections().iter().all(|section| section.is_empty()))
    }

    fn world_surface(&self, x: i32, z: i32) -> i32 {
        let Some(chunk) = self.chunks.get(ChunkPos::new(x >> 4, z >> 4)) else {
            return self.dimension.min_y - 1;
        };
        let local_x = local(x);
        let local_z = local(z);
        if let Some(storage) = chunk
            .heightmaps()
            .get(plank_world::HeightmapKind::WorldSurface)
        {
            let raw = storage.get(local_x + local_z * 16);
            #[allow(clippy::cast_possible_wrap)]
            let raw = raw as i32;
            return raw + self.dimension.min_y - 1;
        }
        // No stored heightmap (vanilla primes it by scanning): scan the column.
        let top = self.dimension.min_y + self.dimension.height;
        for y in (self.dimension.min_y..top).rev() {
            if chunk.block(local_x, y, local_z) != 0 {
                return y;
            }
        }
        self.dimension.min_y - 1
    }

    fn block_state(&self, x: i32, y: i32, z: i32) -> u16 {
        self.chunks
            .get(ChunkPos::new(x >> 4, z >> 4))
            .map_or(0, |chunk| chunk.block(local(x), y, local(z)))
    }

    fn banner(&self, pos: BlockPos) -> Option<Banner> {
        let chunk = self.chunks.get(ChunkPos::new(pos.x >> 4, pos.z >> 4))?;
        let entity = chunk
            .block_entities()
            .get(plank_world::LocalPos::from_block(pos.x, pos.y, pos.z))?;
        let kind = plank_data::registry::static_registry("minecraft:block_entity_type")?
            .entry(entity.kind)?;
        if kind != "minecraft:banner" {
            return None;
        }
        let state = chunk.block(local(pos.x), pos.y, local(pos.z));
        let color = banner_color(plank_data::blocks::block_of_state(state)?.name)?;
        let name = entity
            .nbt
            .get("CustomName")
            .and_then(|tag| Text::decode(&plank_items::ops::NbtOps, tag).ok());
        Some(Banner { pos, color, name })
    }
}

/// The rotation a frame's map marker uses (`Direction.get2DDataValue() * 90`), from the 3D
/// direction value stored on the frame.
pub(crate) fn frame_marker_rotation(facing: i32) -> i32 {
    let two_d = match facing {
        2 => 2,  // north
        3 => 0,  // south
        4 => 1,  // west
        5 => 3,  // east
        _ => -1, // vertical: no 2D data value
    };
    two_d * 90
}

/// The in-chunk coordinate of a block coordinate (0..=15).
fn local(value: i32) -> usize {
    usize::try_from(value & 15).unwrap_or(0)
}

/// The dye colour of a banner block (`minecraft:red_banner` -> red).
fn banner_color(block: &str) -> Option<plank_items::components::scalar::DyeColor> {
    let name = block.strip_prefix("minecraft:")?;
    let color = name
        .strip_suffix("_wall_banner")
        .or_else(|| name.strip_suffix("_banner"))?;
    plank_items::components::scalar::DyeColor::ALL
        .iter()
        .copied()
        .find(|c| c.name() == color)
}

/// The map ids of a stack's inventory, with whether it is in a hand.
fn map_stacks(
    player: &Player,
) -> Vec<(
    usize,
    MapId,
    bool,
    Option<std::sync::Arc<plank_items::components::nbt::MapDecorations>>,
)> {
    use plank_game::inventory::player::{CONTAINER_SIZE, SLOT_OFFHAND};

    let items = &player.inventory().items;
    let selected = usize::from(items.selected());
    let mut out = Vec::new();
    for index in 0..CONTAINER_SIZE {
        let Some(stack) = items.stack(index) else {
            continue;
        };
        if let Some(ComponentValue::Int(id)) = stack.get(ComponentType::MAP_ID) {
            let in_hand = index == selected || index == SLOT_OFFHAND;
            // The item's static decorations (an explorer map's target), which the inventory
            // tick processes exactly like the frame tick does (`MapItem.inventoryTick`
            // passes the stack to `tickCarriedBy`).
            let decorations = match stack.get(ComponentType::MAP_DECORATIONS) {
                Some(ComponentValue::MapDecorations(decorations)) => Some(decorations.clone()),
                _ => None,
            };
            out.push((index, *id, in_hand, decorations));
        }
    }
    out
}

/// The player facts map tracking reads, for every online player — the ones of the level
/// being worked on and the parked ones of the other levels alike (absence from this lookup
/// means the player is gone, never merely parked aside).
fn holder_facts(
    players: &rustc_hash::FxHashMap<plank_ports::ConnectionId, Player>,
    away: &rustc_hash::FxHashMap<plank_ports::ConnectionId, Player>,
) -> HashMap<u64, HolderFacts> {
    use plank_game::inventory::player::{CONTAINER_SIZE, SLOT_OFFHAND};

    let invisible_tag =
        plank_data::tags::registry_tag("minecraft:item", "minecraft:map_invisibility_equipment");
    let mut out = HashMap::new();
    for player in players.values().chain(away.values()) {
        let items = &player.inventory().items;
        let mut carried_maps = Vec::new();
        for index in 0..CONTAINER_SIZE {
            if let Some(stack) = items.stack(index)
                && let Some(ComponentValue::Int(id)) = stack.get(ComponentType::MAP_ID)
            {
                carried_maps.push(*id);
            }
        }
        let selected = usize::from(items.selected());
        let invisible_equipment = invisible_tag.is_some_and(|tag| {
            (36..CONTAINER_SIZE).any(|index| {
                index != selected
                    && index != SLOT_OFFHAND
                    && items
                        .stack(index)
                        .is_some_and(|s| !s.is_empty() && tag.contains(u32::from(s.item().raw())))
            })
        });
        let dimension = dimension_name(player.level());
        let pos = player.pos();
        out.insert(
            u64::from(player.entity_id().cast_unsigned()),
            HolderFacts {
                name: player.name().to_owned(),
                dimension,
                x: pos.x,
                y: pos.y,
                z: pos.z,
                yaw: player.yaw(),
                removed: false,
                carried_maps,
                invisible_equipment,
            },
        );
    }
    out
}

/// The protocol packet of a map update.
pub(crate) fn update_packet(update: MapUpdate) -> play::MapItemData {
    play::MapItemData {
        map_id: update.id,
        scale: update.scale,
        locked: update.locked,
        decorations: update.decorations.map(|decorations| {
            decorations
                .into_iter()
                .map(|decoration| play::MapDecoration {
                    kind: i32::try_from(decoration.kind.id()).unwrap_or(i32::MAX),
                    x: decoration.x,
                    y: decoration.y,
                    rot: decoration.rot,
                    name: decoration
                        .name
                        .and_then(|name| name.encode(&plank_items::ops::NbtOps).ok()),
                })
                .collect()
        }),
        patch: update.patch.map(|patch| play::MapPatch {
            start_x: patch.start_x,
            start_y: patch.start_y,
            width: patch.width,
            height: patch.height,
            colors: patch.colors,
        }),
    }
}

impl ServerState {
    /// Applies the `map_post_processing` component of crafted map results (vanilla's
    /// `Item.onCraftedBy`): a locked or scaled map gets a new id. The component is transient,
    /// so this only sees stacks that a craft just produced.
    fn apply_map_post_processing(&mut self) {
        let mut connections: Vec<plank_ports::ConnectionId> =
            self.players.keys().copied().collect();
        connections.sort_unstable();
        for connection in connections {
            let Some(player) = self.players.get(&connection) else {
                continue;
            };
            let pending: Vec<(usize, ItemStack)> = (0
                ..plank_game::inventory::player::CONTAINER_SIZE)
                .filter_map(|index| {
                    let stack = player.inventory().items.stack(index)?;
                    stack
                        .has(ComponentType::MAP_POST_PROCESSING)
                        .then_some((index, stack))
                })
                .collect();
            for (index, mut stack) in pending {
                self.post_process_map(&mut stack);
                if let Some(player) = self.players.get_mut(&connection) {
                    player.inventory_mut().items.set_stack(index, stack);
                }
            }
        }
    }

    /// `MapItem.useOn` on a banner: toggles the banner's marker on the map of `stack`.
    /// `None` when the stack is not a map or the block is not a banner; `Some(toggled)`
    /// otherwise.
    pub(crate) fn toggle_map_banner(&mut self, stack: &ItemStack, pos: BlockPos) -> Option<bool> {
        let Some(ComponentValue::Int(id)) = stack.get(ComponentType::MAP_ID) else {
            return None;
        };
        let state = {
            use plank_game::world::BlockWorld;
            self.level_blocks().state(pos)
        };
        let block = plank_data::blocks::block_of_state(state)?;
        if !block.name.ends_with("_banner") {
            return None;
        }
        let game_time = self.game_time();
        let world = LevelMapWorld {
            chunks: &self.world.chunks,
            dimension: self.world.dimension(),
            game_time,
        };
        // No saved data for the id: vanilla still reports success.
        Some(
            self.maps
                .get_mut(*id)
                .is_none_or(|entry| entry.data.toggle_banner(&mut entry.runtime, &world, pos)),
        )
    }

    /// Ticks every map carried by the players of the level being ticked
    /// (`MapItem.inventoryTick` and `ServerPlayer.synchronizeSpecialItemUpdates`):
    /// the tracked decorations, the colour scan of maps in a hand, and the update packets.
    pub(crate) fn tick_maps(&mut self) {
        self.apply_map_post_processing();
        let game_time = self.game_time();
        let level_dimension = dimension_name(self.world.level);
        let holders = holder_facts(&self.players, &self.levels.away);
        let mut connections: Vec<plank_ports::ConnectionId> = self
            .players
            .iter()
            .filter(|(_, p)| p.level() == self.world.level)
            .map(|(id, _)| *id)
            .collect();
        connections.sort_unstable();
        let mut updates: Vec<(plank_ports::ConnectionId, play::MapItemData)> = Vec::new();
        for connection in connections {
            let Some(player) = self.players.get(&connection) else {
                continue;
            };
            let viewer = u64::from(player.entity_id().cast_unsigned());
            let pos = player.pos();
            let stacks = map_stacks(player);
            if stacks.is_empty() {
                continue;
            }
            let world = LevelMapWorld {
                chunks: &self.world.chunks,
                dimension: self.world.dimension(),
                game_time,
            };
            for (_, id, in_hand, decorations) in stacks {
                let Some(entry) = self.maps.get_mut(id) else {
                    continue;
                };
                entry.data.tick_carried_by(
                    &mut entry.runtime,
                    id,
                    viewer,
                    decorations.as_deref(),
                    None,
                    &holders,
                    &world,
                );
                // `MapItem.update` only paints a map of the level it is in.
                if in_hand && !entry.data.locked && entry.data.dimension == level_dimension {
                    entry
                        .data
                        .update_colors(&mut entry.runtime, viewer, pos.x, pos.z, &world);
                }
                if let Some(update) = entry.runtime.next_update(&entry.data, id, viewer) {
                    updates.push((connection, update_packet(update)));
                }
            }
        }
        for (connection, packet) in updates {
            if let Some(player) = self.players.get_mut(&connection) {
                player.send(&packet);
            }
        }
    }

    /// `EmptyMapItem.use`: replaces an empty map with a filled map of this level at the
    /// player's position (scale 0, tracking on, not unlimited). Returns whether it was used.
    pub(crate) fn use_empty_map(
        &mut self,
        connection: plank_ports::ConnectionId,
        hand: plank_game::interaction::place_context::Hand,
    ) -> bool {
        use plank_game::interaction::place_context::Hand;
        use plank_game::inventory::player::SLOT_OFFHAND;

        let Some(player) = self.players.get(&connection) else {
            return false;
        };
        let held = match hand {
            Hand::Main => player.inventory().items.main_hand_stack(),
            Hand::Off => player.inventory().items.off_hand_stack(),
        };
        if held.is_empty() || held.item().name() != EMPTY_MAP {
            return false;
        }
        let pos = player.pos();
        let dimension = Identifier::parse(self.world.name())
            .unwrap_or_else(|_| unreachable!("a valid dimension name"));
        #[allow(clippy::cast_possible_truncation)]
        let (block_x, block_z) = (pos.x.floor() as i32, pos.z.floor() as i32);
        let id = self.maps.create(
            &mut self.map_index,
            f64::from(block_x),
            f64::from(block_z),
            0,
            true,
            false,
            dimension,
        );
        let mut map = ItemStack::of(ItemId::from_name(FILLED_MAP).unwrap_or(ItemId::AIR), 1);
        map.set(ComponentType::MAP_ID, ComponentValue::Int(id));
        let Some(player) = self.players.get_mut(&connection) else {
            return false;
        };
        let creative = player.game_mode() == plank_types::GameMode::Creative;
        let mut leftover = None;
        {
            let items = &mut player.inventory_mut().items;
            let mut remaining = held;
            // `ItemStack.consume`: a creative player keeps the empty map.
            if !creative {
                remaining.shrink(1);
            }
            if remaining.is_empty() {
                match hand {
                    Hand::Main => {
                        items.set_main_hand(map);
                    }
                    Hand::Off => items.set_stack(SLOT_OFFHAND, map),
                }
            } else {
                match hand {
                    Hand::Main => {
                        items.set_main_hand(remaining);
                    }
                    Hand::Off => items.set_stack(SLOT_OFFHAND, remaining),
                }
                let mut map = map;
                if !items.add(&mut map, creative) {
                    leftover = Some(map);
                }
            }
        }
        if let Some(map) = leftover {
            self.drop_from_player(connection, map, false);
        }
        self.play_empty_map_sound(connection);
        true
    }

    /// `EmptyMapItem.use`'s sound (`playSound(null, player, ...)`): an entity sound from the
    /// player sound source to every player of the holder's level within its range (16 blocks
    /// at volume 1), the holder included — vanilla broadcasts it, it is not holder-only.
    fn play_empty_map_sound(&mut self, connection: plank_ports::ConnectionId) {
        let name = "minecraft:ui.cartography_table.take_result";
        let Some(sound) = plank_data::registry::static_registry("minecraft:sound_event")
            .and_then(|registry| registry.id_of(name))
            .and_then(play::SoundEventRef::registry)
        else {
            return;
        };
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let pos = player.pos();
        let level = player.level();
        let packet = play::entity::SoundEntity {
            sound,
            source: VarInt(SoundSource::Players as i32),
            entity_id: VarInt(player.entity_id()),
            volume: 1.0,
            pitch: 1.0,
            seed: self.block_changes.next_seed(),
        };
        let range = 16.0;
        let mut ids: Vec<plank_ports::ConnectionId> = self
            .players
            .iter()
            .filter(|(_, p)| p.level() == level && p.pos().distance_squared(pos) < range * range)
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        for id in ids {
            if let Some(player) = self.players.get_mut(&id) {
                player.send(&packet);
            }
        }
    }

    /// Cartography table "clone" (map + map): two stacks of the *same* map (the id is shared,
    /// like vanilla's `mapStack.copyWithCount(2)`), or the stack unchanged when it has no map
    /// id.
    #[allow(dead_code, reason = "the cartography table menu (v1/menus) calls it")]
    pub(crate) fn clone_map_result(stack: &ItemStack) -> ItemStack {
        if stack.has(ComponentType::MAP_ID) {
            stack.copy_with_count(2)
        } else {
            stack.clone()
        }
    }

    /// Cartography table "lock" (glass pane): gives `stack` a locked copy of its map under a
    /// new id. A map that is already locked is left alone (the menu does not offer it).
    #[allow(dead_code, reason = "the cartography table menu (v1/menus) calls it")]
    pub(crate) fn lock_map(&mut self, stack: &mut ItemStack) -> bool {
        lock_stack(&mut self.maps, &mut self.map_index, stack)
    }

    /// Cartography table "scale up" (paper): gives `stack` a map one scale larger under a new
    /// id. The menu refuses locked and maximum-scale maps before offering a result; the
    /// crafted-map post-processing this shares scales any map it is given (see
    /// [`scale_stack`]).
    #[allow(dead_code, reason = "the cartography table menu (v1/menus) calls it")]
    pub(crate) fn scale_map(&mut self, stack: &mut ItemStack) -> bool {
        scale_stack(&mut self.maps, &mut self.map_index, stack)
    }

    /// `MapItem.onCraftedPostProcess`: applies and clears the `map_post_processing`
    /// component of a crafted stack (`LOCK` or `SCALE`).
    pub(crate) fn post_process_map(&mut self, stack: &mut ItemStack) {
        apply_map_post_processing(&mut self.maps, &mut self.map_index, stack);
    }

    /// The hook for the item frame code (`ServerEntity.sendChanges`, every 10 ticks): tracks
    /// the frame's map for `connection` and sends that player its update. `rotation` is the
    /// frame's rotation in degrees and `entity_id` its entity id.
    #[allow(dead_code, reason = "the item frame code (v1/statics) calls it")]
    pub(crate) fn map_ticked_in_frame(
        &mut self,
        connection: plank_ports::ConnectionId,
        stack: &ItemStack,
        pos: BlockPos,
        rotation: i32,
        entity_id: i32,
    ) {
        let Some(ComponentValue::Int(id)) = stack.get(ComponentType::MAP_ID) else {
            return;
        };
        let id = *id;
        let static_decorations = match stack.get(ComponentType::MAP_DECORATIONS) {
            Some(ComponentValue::MapDecorations(decorations)) => Some(&**decorations),
            _ => None,
        };
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let viewer = u64::from(player.entity_id().cast_unsigned());
        let game_time = self.game_time();
        let holders = holder_facts(&self.players, &self.levels.away);
        let world = LevelMapWorld {
            chunks: &self.world.chunks,
            dimension: self.world.dimension(),
            game_time,
        };
        let update = if let Some(entry) = self.maps.get_mut(id) {
            entry.data.tick_carried_by(
                &mut entry.runtime,
                id,
                viewer,
                static_decorations,
                Some(FrameFacts {
                    pos,
                    rotation,
                    entity_id,
                }),
                &holders,
                &world,
            );
            entry.runtime.next_update(&entry.data, id, viewer)
        } else {
            None
        };
        if let Some(update) = update
            && let Some(player) = self.players.get_mut(&connection)
        {
            player.send(&update_packet(update));
        }
    }

    /// The map id and block of the map an item frame holds, if any.
    pub(crate) fn frame_map_id(&self, entity_id: i32) -> Option<(MapId, BlockPos)> {
        let entity = self.block_changes.context.entities.get(entity_id)?;
        let plank_game::entity::EntityKind::Static(stored) = &entity.kind else {
            return None;
        };
        if !stored
            .kind()
            .is_some_and(plank_game::entity::static_entity::StaticKind::is_item_frame)
        {
            return None;
        }
        match stored.frame_item().get(ComponentType::MAP_ID) {
            Some(ComponentValue::Int(id)) => Some((*id, stored.block_pos()?)),
            _ => None,
        }
    }

    /// The hook for the item frame code: a map removed from a frame stops tracking it.
    pub(crate) fn map_removed_from_frame(&mut self, id: MapId, pos: BlockPos, entity_id: i32) {
        if let Some(entry) = self.maps.get_mut(id) {
            entry
                .data
                .removed_from_frame(&mut entry.runtime, pos, entity_id);
        }
    }

    /// The hook for a frame that leaves the level (`ItemFrame.remove`'s `removedFromFrame`
    /// on every removal, a chunk unload included): every map holding a marker of frame entity
    /// `entity_id` loses its decoration and saved marker.
    pub(crate) fn forget_frame_markers(&mut self, entity_id: i32) {
        self.maps.forget_frame_markers(entity_id);
    }
}

/// The map id of `stack`, if it is a filled map.
fn stack_map_id(stack: &ItemStack) -> Option<MapId> {
    match stack.get(ComponentType::MAP_ID) {
        Some(ComponentValue::Int(id)) => Some(*id),
        _ => None,
    }
}

/// `MapItemSavedData.locked` under a fresh id on `stack` (the cartography lock and the
/// crafted-map `LOCK` post-processing share this): a map that is already locked is left
/// alone. The live decorations copy over, like vanilla's.
fn lock_stack(maps: &mut Maps, index: &mut MapIndex, stack: &mut ItemStack) -> bool {
    let Some(id) = stack_map_id(stack) else {
        return false;
    };
    let Some(entry) = maps.get(id) else {
        return false;
    };
    if entry.data.locked {
        return false;
    }
    let data = entry.data.locked();
    let runtime = entry.runtime.copied_decorations();
    let new_id = index.next_id();
    maps.insert(new_id, data);
    if let Some(entry) = maps.get_mut(new_id) {
        entry.runtime = runtime;
    }
    stack.set(ComponentType::MAP_ID, ComponentValue::Int(new_id));
    true
}

/// `MapItem.scaleMap` under a fresh id on `stack` (the cartography scale-up and the
/// crafted-map `SCALE` post-processing share this): like vanilla's, it refuses nothing —
/// a locked map scales into a fresh unlocked one (the crafting-table recipe accepts locked
/// maps), and the scale clamps at the largest. The gates live where vanilla puts them:
/// the cartography menu refuses locked and maximum-scale maps, and the extending recipe
/// refuses the largest scale, before either creates a result.
fn scale_stack(maps: &mut Maps, index: &mut MapIndex, stack: &mut ItemStack) -> bool {
    let Some(id) = stack_map_id(stack) else {
        return false;
    };
    let Some(entry) = maps.get(id) else {
        return false;
    };
    let data = entry.data.scaled();
    let new_id = index.next_id();
    maps.insert(new_id, data);
    stack.set(ComponentType::MAP_ID, ComponentValue::Int(new_id));
    true
}

/// `MapItem.onCraftedPostProcess` over a map store: applies and clears the
/// `map_post_processing` component of a crafted stack (`LOCK` or `SCALE`).
fn apply_map_post_processing(maps: &mut Maps, index: &mut MapIndex, stack: &mut ItemStack) {
    let Some(ComponentValue::Enum(kind)) = stack.get(ComponentType::MAP_POST_PROCESSING).cloned()
    else {
        return;
    };
    stack.remove(ComponentType::MAP_POST_PROCESSING);
    match plank_items::components::scalar::MapPostProcessing::from_index(usize::from(kind)) {
        Some(plank_items::components::scalar::MapPostProcessing::Lock) => {
            lock_stack(maps, index, stack);
        }
        Some(plank_items::components::scalar::MapPostProcessing::Scale) => {
            scale_stack(maps, index, stack);
        }
        None => {}
    }
}

/// The dimension name of `level`.
pub(crate) fn dimension_name(level: plank_ports::LevelId) -> Identifier {
    level
        .name()
        .and_then(|name| Identifier::parse(name).ok())
        .unwrap_or_else(|| unreachable!("a valid id"))
}

// =============================================================================================
// The exploration-map seam
// =============================================================================================

/// The `exploration_map` seam over one level: the structure search (the world generator) and
/// the level's map store. The loot engine holds its world shared while it applies functions,
/// so the store and the id counter sit behind `RefCell`s; the game thread is single-threaded.
pub(crate) struct MapSeam<'a> {
    generator: Arc<dyn plank_ports::ChunkGenerator>,
    maps: RefCell<&'a mut Maps>,
    index: RefCell<&'a mut MapIndex>,
    dimension: Identifier,
    sea_level: i32,
}

impl std::fmt::Debug for MapSeam<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MapSeam")
            .field("dimension", &self.dimension)
            .finish_non_exhaustive()
    }
}

impl<'a> MapSeam<'a> {
    /// The seam of `maps` and the id `index` in `dimension`, searching with `generator`.
    pub(crate) fn new(
        generator: Arc<dyn plank_ports::ChunkGenerator>,
        maps: &'a mut Maps,
        index: &'a mut MapIndex,
        dimension: Identifier,
    ) -> Self {
        let sea_level = generator.sea_level();
        Self {
            generator,
            maps: RefCell::new(maps),
            index: RefCell::new(index),
            dimension,
            sea_level,
        }
    }
}

impl ExplorationMaps for MapSeam<'_> {
    /// Vanilla's `ExplorationMapFunction.run`: the nearest structure of the destination, a
    /// map centred on it (`MapItem.applyNewSavedData`: zoomed, tracking position, unlimited
    /// tracking), its biome preview painted and the map item's `+` target decoration.
    fn make_map(&self, stack: &mut ItemStack, request: &ExplorationMapRequest<'_>) -> bool {
        if stack.is_empty() {
            return false;
        }
        let targets: Vec<Identifier> = request
            .structures
            .iter()
            .filter_map(|name| Identifier::parse(name).ok())
            .collect();
        let Some(pos) = self.generator.locate_map_structure(
            &targets,
            request.origin,
            request.search_radius,
            request.skip_existing_chunks,
        ) else {
            return false;
        };
        let mut maps = self.maps.borrow_mut();
        let id = maps.create(
            &mut self.index.borrow_mut(),
            f64::from(pos.x),
            f64::from(pos.z),
            request.zoom,
            true,
            true,
            self.dimension.clone(),
        );
        let Some(entry) = maps.get_mut(id) else {
            return false;
        };
        // `MapItem.applyNewSavedData` sets the id on the stack.
        stack.set(ComponentType::MAP_ID, ComponentValue::Int(id));
        paint_biome_preview(
            &mut entry.data,
            &mut entry.runtime,
            self.generator.as_ref(),
            self.sea_level,
        );
        let decoration = DecorationType::from_name(request.decoration)
            .or_else(|| DecorationType::from_name("minecraft:mansion"))
            .unwrap_or_else(DecorationType::player);
        MapData::add_target_decoration(stack, pos, "+", decoration);
        true
    }

    /// The scale of `id` in the server-wide store (`ServerLevel.getMapData`).
    fn map_scale(&self, id: MapId) -> Option<i8> {
        self.maps.borrow().get(id).map(|entry| entry.data.scale)
    }

    /// `onCraftedBySystem` against the store and counter behind the seam.
    fn crafted_map_post_process(&self, stack: &mut ItemStack) {
        apply_map_post_processing(
            &mut self.maps.borrow_mut(),
            &mut self.index.borrow_mut(),
            stack,
        );
    }
}

/// `MapItem.renderBiomePreviewMap`: the watery biomes of the map's area outline it in orange,
/// with a brown shore, at the map's scale around its centre. The colours are vanilla's packed
/// `MapColor` ids (orange 15, brown 26, with a brightness).
///
/// The biome lookup is Paper's, not vanilla's: vanilla reads the level's zoomed biome at the
/// block, while Paper 26.3 patches exactly this line ("Use seed based lookup for treasure
/// maps") to the uncached noise biome at the quart position, which the generator's `biome_at`
/// is. Plank follows Paper here and differs from vanilla (`docs/known-differences.md`); the
/// saved colours of both exploration map scenarios are compared with Paper's pixel by pixel in
/// `differential_exploration_maps`.
fn paint_biome_preview(
    data: &mut MapData,
    runtime: &mut MapRuntime,
    generator: &dyn plank_ports::ChunkGenerator,
    sea_level: i32,
) {
    const SIZE: i32 = 128;
    let scale = 1i32 << u32::try_from(data.scale).unwrap_or(0);
    let start_x = data.center_x / scale - 64;
    let start_z = data.center_z / scale - 64;
    let water = plank_data::tags::registry_tag(
        "minecraft:worldgen/biome",
        "minecraft:water_on_map_outlines",
    );
    let biomes = plank_data::registry::synced_registry("minecraft:worldgen/biome");
    let mut watery = [false; 16384];
    for row in 0..SIZE {
        for column in 0..SIZE {
            let pos = BlockPos::new(
                (start_x + column) * scale,
                sea_level,
                (start_z + row) * scale,
            );
            let is_watery = generator
                .biome_at(pos)
                .and_then(|name| biomes.and_then(|registry| registry.id_of(name.as_str())))
                .is_some_and(|id| water.is_some_and(|tag| tag.contains(id)));
            #[allow(clippy::cast_sign_loss, reason = "0..16384, the pixel index")]
            {
                watery[(row * SIZE + column) as usize] = is_watery;
            }
        }
    }
    #[allow(clippy::cast_sign_loss, reason = "0..16384, the pixel index")]
    let watery_at = |x: i32, z: i32| watery[(z * SIZE + x) as usize];
    for map_x in 1..SIZE - 1 {
        for map_z in 1..SIZE - 1 {
            let mut count = 0;
            for dx in -1..=1 {
                for dz in -1..=1 {
                    if (dx != 0 || dz != 0) && watery_at(map_x + dx, map_z + dz) {
                        count += 1;
                    }
                }
            }
            // Brightness ids: LOW 0, NORMAL 1, HIGH 2, LOWEST 3.
            let mut brightness = 3u8;
            let mut color = 0u8;
            if watery_at(map_x, map_z) {
                color = 15;
                if count > 7 && map_z % 2 == 0 {
                    #[allow(clippy::cast_precision_loss, reason = "vanilla's float arithmetic")]
                    let wave = (map_z as f32).sin() * 7.0;
                    #[allow(clippy::cast_possible_truncation, reason = "vanilla's int cast")]
                    let offset = wave as i32;
                    match ((map_x + offset) / 8) % 5 {
                        0 | 4 => brightness = 0,
                        1 | 3 => brightness = 1,
                        2 => brightness = 2,
                        _ => {}
                    }
                } else if count > 7 {
                    color = 0;
                } else if count > 5 {
                    brightness = 1;
                } else if count > 1 {
                    brightness = 0;
                }
            } else if count > 0 {
                color = 26;
                brightness = if count > 3 { 1 } else { 3 };
            }
            if color != 0 {
                data.set_color(runtime, map_x, map_z, (color << 2) | brightness);
            }
        }
    }
}

#[cfg(test)]
mod tests;
