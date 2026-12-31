//! [`BlockWorld`] over the loaded chunks (design D6), and the block-change state the server
//! keeps between ticks.
//!
//! [`LevelBlocks`] is a short-lived view built for one handler or command
//! ([`ServerState::level_blocks`]): it lends the chunk manager and the long-lived
//! [`BlockChanges`] (the rules' [`WorldContext`], the per-chunk changed-position sets waiting for
//! the next broadcast, and the per-player acknowledgement sequence numbers).
//!
//! A chunk that is not `Ready` counts as unloaded: reads give air and writes are refused.
//! Every loaded chunk's changes are recorded for the broadcast, which sends them to the players
//! the chunk was sent to, block ticking or not: Paper does the same (M9 spike S2, D6 dropped).
//! Block ticking comes from the ticking levels ([`super::chunks::ticking`], D5).
//!
//! The rules read a snapshot of the level (D13): the dimension's facts in
//! [`plank_game::world::Environment`] (the fluid attributes, sky light, `infiniburn`) are
//! refreshed whenever a view is built, its time and weather facts once per tick
//! (`game::environment`, M9b D4), and the game rules ([`plank_game::world::Rules`]) whenever a
//! rule changes ([`ServerState::refresh_rules`], from `set_game_rule`) and whenever
//! [`ServerState::level_blocks`] builds a view, so a `/gamerule` applies at once to the next
//! view, including the ones built directly with [`LevelBlocks::new`] (digging, signs, block
//! use, container decisions), as in vanilla. The difficulty is refreshed with every
//! [`ServerState::level_blocks`] view and every tick.
//!
//! The raw block-entity mutators drop the live entry of their position from the domain's
//! block-entity store (M9 design D15) and keep the block-entity tickers in step (D9): storing
//! a block entity adds, rebinds or drops the ticker of its position, removing one drops it; the
//! quiet mutator (M9b D23) neither drops the live entry nor makes the chunk unsaved. The players
//! with a container menu open ([`super::containers::viewer_snapshot`], D17) and the players in
//! the level (M9b D4) are snapshots taken when [`ServerState::level_blocks`] builds the view.

use std::cell::OnceCell;
use std::sync::Arc;

use indexmap::IndexMap;
use plank_data::dimension::DimensionType;
use plank_data::shapes::Aabb;
use plank_game::blocks::{self, BlockBehaviour};
use plank_game::environment::attributes;
use plank_game::world::events::ChangedBlocks;
use plank_game::world::flags::DEFAULT_MAX_CHAINED_NEIGHBOR_UPDATES;
use plank_game::world::{
    BlockWorld, ContainerViewer, Environment, PlayerFacts, Rules, WorldBorder, WorldContext,
};
use plank_ports::{ChunkGenerator, ConnectionId, LevelId, SpawnPoint, WorldStorage};
use plank_types::{BlockPos, ChunkPos};
use plank_world::HeightmapKind;
use plank_world::{BlockEntity, BlockWrite, Chunk, LocalPos, ScheduledTicks};
use rustc_hash::FxHashMap;
use uuid::Uuid;

use super::ServerState;
use super::chunks::ChunkManager;
use super::world_state::game_rules::GameRules;

/// Half the width of a standing player's bounding box: vanilla halves the float width (0.6f /
/// 2.0f) and widens it, 0.30000001192092896 (a jab at a far face exactly 2.0 away hits, X2 S12).
const PLAYER_HALF_WIDTH: f64 = 0.3_f32 as f64;
/// Height of a standing player's bounding box (1.8f widened).
const PLAYER_HEIGHT: f64 = 1.8_f32 as f64;
/// Height of a crouching player's bounding box.
const CROUCHING_HEIGHT: f64 = 1.5;
/// Eye height of a standing player (1.62f widened, like `getEyeY`).
const STANDING_EYE_HEIGHT: f64 = 1.620_000_004_768_371_6;
/// Eye height of a crouching player (1.27f widened).
const CROUCHING_EYE_HEIGHT: f64 = 1.269_999_980_926_513_7;
/// Height of a swimming, crawling, gliding or spinning player's box (0.6f widened).
const LOW_HEIGHT: f64 = 0.6_f32 as f64;
/// Eye height of a swimming, crawling, gliding or spinning player (0.4f widened).
const LOW_EYE_HEIGHT: f64 = 0.4_f32 as f64;

/// What block changes leave behind between ticks: one per level (`game::levels`).
#[derive(Debug)]
pub(crate) struct BlockChanges {
    /// The rules' outbox, neighbour updater and scheduled-tick counter.
    pub context: WorldContext,
    /// Changed positions per chunk, in the order the chunks first changed (vanilla's
    /// `chunkHoldersToBroadcast`).
    pub changed: IndexMap<ChunkPos, ChangedBlocks>,
    /// Positions whose block entity changed without a state change
    /// (`BlockEntity.setChanged`): only their `block_entity_data` goes out.
    pub entity_only: IndexMap<ChunkPos, Vec<BlockPos>>,
    /// Highest sequence number to acknowledge per player this tick (`ackBlockChangesUpTo`).
    acks: FxHashMap<ConnectionId, i32>,
    /// Source of sound seeds.
    seed: u64,
    /// The [`GameRules::version`] the snapshot in `context.rules` was built from:
    /// `None` until the first refresh, so a fresh or swapped-in context always
    /// rebuilds once. Swapped with the snapshot by
    /// [`BlockChanges::hand_over_shared`], so the pair stays together.
    cached_rules_version: Option<u64>,
    /// Who receives the `minecraft:neighbor_updates` debug events (M9 D30, `game::debug`).
    pub debug_audience: super::debug::NeighborUpdateAudience,
    /// What the tick phases did and the side effects tests push into them
    /// (`level_tick::TickProbe`).
    #[cfg(test)]
    pub probe: super::level_tick::TickProbe,
    /// The game events a test's listener received.
    #[cfg(test)]
    pub(in crate::game) captured_events: super::game_events::GameEventCapture,
}

impl Default for BlockChanges {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CHAINED_NEIGHBOR_UPDATES, 0)
    }
}

impl BlockChanges {
    /// Nothing changed yet; neighbour update runs are capped at `max_chained_neighbor_updates`
    /// (`server.properties`, negative for no cap); the level's randoms are seeded from `seed`.
    pub fn new(max_chained_neighbor_updates: i32, seed: i64) -> Self {
        Self {
            context: WorldContext::new(max_chained_neighbor_updates, seed),
            changed: IndexMap::new(),
            entity_only: IndexMap::new(),
            acks: FxHashMap::default(),
            seed: 0x5DEE_CE66_D1CE_4E5B,
            cached_rules_version: None,
            debug_audience: super::debug::NeighborUpdateAudience::default(),
            #[cfg(test)]
            probe: super::level_tick::TickProbe::default(),
            #[cfg(test)]
            captured_events: super::game_events::GameEventCapture::default(),
        }
    }

    /// `ackBlockChangesUpTo`: remembers `sequence` for the player's next acknowledgement (the
    /// highest one wins). A negative sequence is refused (`false`): Paper kicks the player.
    pub fn ack(&mut self, connection: ConnectionId, sequence: i32) -> bool {
        if sequence < 0 {
            return false;
        }
        let entry = self.acks.entry(connection).or_insert(sequence);
        *entry = (*entry).max(sequence);
        true
    }

    /// Hands what the levels share to `incoming`, the level the game is about to work on
    /// (`game::levels`): the game-rule snapshot, the crossbow sound flags, the statistics
    /// port, the loot random sequences, the acknowledgements waiting for the end of the tick and the debug audience (the
    /// test probe too).
    pub fn hand_over_shared(&mut self, incoming: &mut Self) {
        let (from, to) = (&mut self.context, &mut incoming.context);
        std::mem::swap(&mut from.rules, &mut to.rules);
        std::mem::swap(
            &mut self.cached_rules_version,
            &mut incoming.cached_rules_version,
        );
        std::mem::swap(&mut from.crossbow_sounds, &mut to.crossbow_sounds);
        std::mem::swap(&mut from.award, &mut to.award);
        // `MinecraftServer.randomSequences`: one store for every level. Levels tick one after
        // the other on the game thread, so the level worked on has it.
        std::mem::swap(&mut from.loot_sequences, &mut to.loot_sequences);
        std::mem::swap(&mut self.acks, &mut incoming.acks);
        std::mem::swap(&mut self.debug_audience, &mut incoming.debug_audience);
        #[cfg(test)]
        std::mem::swap(&mut self.probe, &mut incoming.probe);
    }

    /// Takes every pending acknowledgement.
    pub fn take_acks(&mut self) -> FxHashMap<ConnectionId, i32> {
        std::mem::take(&mut self.acks)
    }

    /// The next sound seed (a `SplitMix64` sequence; seeds are random in vanilla too).
    pub fn next_seed(&mut self) -> i64 {
        self.seed = self.seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)).cast_signed()
    }

    /// Records a changed block entity for the next broadcast (its data packet only).
    fn block_entity_changed(&mut self, pos: BlockPos) {
        let positions = self.entity_only.entry(pos.chunk()).or_default();
        if !positions.contains(&pos) {
            positions.push(pos);
        }
    }

    /// Records a changed block for the next broadcast (`ChunkHolder.blockChanged`).
    fn block_changed(&mut self, dimension: &DimensionType, pos: BlockPos) {
        self.changed
            .entry(pos.chunk())
            .or_insert_with(|| {
                ChangedBlocks::new(dimension.min_section_y(), dimension.section_count())
            })
            .mark(pos);
    }
}

/// A [`BlockWorld`] over the chunk manager; see the module documentation.
pub(crate) struct LevelBlocks<'a> {
    chunks: &'a mut ChunkManager,
    changes: &'a mut BlockChanges,
    game_time: i64,
    /// Bounding boxes of the players that block building (and any other boxes the caller
    /// already has).
    obstacles: Vec<Aabb>,
    /// The building entities' boxes: built from the store the first time they are needed,
    /// and kept (see [`LevelBlocks::building_boxes`]).
    entity_boxes: OnceCell<Vec<Aabb>>,
    /// Whether the store's building entities block building too.
    building_entities: bool,
    /// The players with a container menu open (D17).
    viewers: Vec<ContainerViewer>,
    /// The players in the level (M9b D4).
    players: Vec<PlayerFacts>,
    /// The level's raids (M11e RV), when the view was built with them.
    raids: Option<&'a mut super::village::RaidsLevel>,
    /// The exploration-map seam (the structure search and the map store), when the view was
    /// built with it.
    maps: Option<super::map::MapSeam<'a>>,
    /// The level's generator, for the ender-eye structure search, when the view was built
    /// with it.
    generator: Option<Arc<dyn plank_ports::ChunkGenerator>>,
    behaviour: &'static dyn BlockBehaviour,
}

impl<'a> LevelBlocks<'a> {
    /// A view over `chunks` at `game_time`, with the given entity boxes blocking building.
    /// The dimension's facts in the rules' environment snapshot are refreshed (D13); its time
    /// and weather facts stay as the tick computed them.
    pub fn new(
        chunks: &'a mut ChunkManager,
        changes: &'a mut BlockChanges,
        game_time: i64,
        obstacles: Vec<Aabb>,
    ) -> Self {
        refresh_dimension(&mut changes.context.environment, chunks.dimension());
        Self {
            chunks,
            changes,
            game_time,
            obstacles,
            entity_boxes: OnceCell::new(),
            building_entities: false,
            viewers: Vec::new(),
            players: Vec::new(),
            raids: None,
            maps: None,
            generator: None,
            behaviour: blocks::vanilla(),
        }
    }

    /// The same view, blocking building with the boxes of the store's entities too (mobs,
    /// vehicles, primed TNT, ...): the boxes are built only when [`BlockWorld::obstructing`]
    /// first asks for them, not for every view.
    #[must_use]
    pub fn with_building_entities(mut self) -> Self {
        self.building_entities = true;
        self
    }

    /// The building entities' boxes, built once: the store cannot change behind the view
    /// before this is first read (see [`LevelBlocks::context`]).
    fn building_boxes(&self) -> &[Aabb] {
        if !self.building_entities {
            return &[];
        }
        self.entity_boxes
            .get_or_init(|| building_entity_boxes(&self.changes.context.entities))
    }

    /// The same view with the players who have a container menu open.
    #[must_use]
    pub fn with_viewers(mut self, viewers: Vec<ContainerViewer>) -> Self {
        self.viewers = viewers;
        self
    }

    /// The same view with the players in the level.
    #[must_use]
    pub fn with_players(mut self, players: Vec<PlayerFacts>) -> Self {
        self.players = players;
        self
    }

    /// The same view with the level's raids (M11e RV).
    #[must_use]
    pub fn with_raids(mut self, raids: &'a mut super::village::RaidsLevel) -> Self {
        self.raids = Some(raids);
        self
    }

    /// The same view with the exploration-map seam (an `exploration_map` loot function).
    #[must_use]
    pub fn with_maps(mut self, maps: super::map::MapSeam<'a>) -> Self {
        self.maps = Some(maps);
        self
    }

    /// The same view with the level generator (the ender-eye structure search).
    #[must_use]
    pub fn with_generator(mut self, generator: Arc<dyn plank_ports::ChunkGenerator>) -> Self {
        self.generator = Some(generator);
        self
    }

    fn chunk(&self, pos: BlockPos) -> Option<&Chunk> {
        self.chunks.get(pos.chunk())
    }

    fn chunk_mut(&mut self, pos: BlockPos) -> Option<&mut Chunk> {
        self.chunks.get_mut(pos.chunk())
    }

    /// Loads or generates the chunk at `pos` so its blocks can be read now
    /// (official `ServerLevel.getBlockState`): `true` when it is `Ready`
    /// afterwards. See [`ChunkManager::ensure_ready`].
    pub(crate) fn ensure_chunk(
        &mut self,
        pos: ChunkPos,
        storage: &dyn WorldStorage,
        generator: &dyn ChunkGenerator,
        now: u64,
    ) -> bool {
        self.chunks.ensure_ready(
            pos,
            storage,
            generator,
            now,
            self.changes.context.rules.mob_griefing,
        )
    }
}

/// Refreshes the dimension's facts the block rules read (D13, D22; M9b D4).
fn refresh_dimension(environment: &mut Environment, dimension: &DimensionType) {
    environment.dimension = dimension.name;
    environment.fast_lava = dimension.fast_lava;
    environment.water_evaporates = dimension.water_evaporates;
    environment.has_skylight = dimension.has_skylight;
    environment.infiniburn = infiniburn(dimension);
}

/// The dimension type's `infiniburn` block tag, from its registry data (the overworld's for a
/// dimension type the data does not know).
fn infiniburn(dimension: &DimensionType) -> &'static str {
    attributes::dimension(dimension.name).map_or("minecraft:infiniburn_overworld", |facts| {
        facts.infiniburn.as_str()
    })
}

/// The game rules the block rules read (D13; M9b D4; M10 D46), as they are now.
fn rules(rules: &GameRules) -> Rules {
    let defaults = Rules::default();
    let int = |name: &str, default: i32| rules.get_int(name).unwrap_or(default);
    Rules {
        random_tick_speed: rules
            .get_int("random_tick_speed")
            .unwrap_or(defaults.random_tick_speed),
        water_source_conversion: rules.get_bool("water_source_conversion"),
        lava_source_conversion: rules.get_bool("lava_source_conversion"),
        fire_spread_radius_around_player: rules
            .get_int("fire_spread_radius_around_player")
            .unwrap_or(defaults.fire_spread_radius_around_player),
        max_snow_accumulation_height: rules
            .get_int("max_snow_accumulation_height")
            .unwrap_or(defaults.max_snow_accumulation_height),
        spread_vines: rules.get_bool("spread_vines"),
        block_drops: rules.get_bool("block_drops"),
        entity_drops: rules.get_bool("entity_drops"),
        mob_griefing: rules.get_bool("mob_griefing"),
        tnt_explodes: rules.get_bool("tnt_explodes"),
        tnt_explosion_drop_decay: rules.get_bool("tnt_explosion_drop_decay"),
        block_explosion_drop_decay: rules.get_bool("block_explosion_drop_decay"),
        mob_explosion_drop_decay: rules.get_bool("mob_explosion_drop_decay"),
        projectiles_can_break_blocks: rules.get_bool("projectiles_can_break_blocks"),
        fall_damage: rules.get_bool("fall_damage"),
        fire_damage: rules.get_bool("fire_damage"),
        drowning_damage: rules.get_bool("drowning_damage"),
        freeze_damage: rules.get_bool("freeze_damage"),
        natural_health_regeneration: rules.get_bool("natural_health_regeneration"),
        keep_inventory: rules.get_bool("keep_inventory"),
        show_death_messages: rules.get_bool("show_death_messages"),
        immediate_respawn: rules.get_bool("immediate_respawn"),
        pvp: rules.get_bool("pvp"),
        respawn_radius: int("respawn_radius", defaults.respawn_radius),
        max_entity_cramming: int("max_entity_cramming", defaults.max_entity_cramming),
        mob_drops: rules.get_bool("mob_drops"),
        ender_pearls_vanish_on_death: rules.get_bool("ender_pearls_vanish_on_death"),
        universal_anger: rules.get_bool("universal_anger"),
        forgive_dead_players: rules.get_bool("forgive_dead_players"),
        spawn_mobs: rules.get_bool("spawn_mobs"),
        spawn_monsters: rules.get_bool("spawn_monsters"),
        spawn_phantoms: rules.get_bool("spawn_phantoms"),
        spawner_blocks_work: rules.get_bool("spawner_blocks_work"),
        spawn_patrols: rules.get_bool("spawn_patrols"),
        spawn_wandering_traders: rules.get_bool("spawn_wandering_traders"),
        raids: rules.get_bool("raids"),
        spawn_wardens: rules.get_bool("spawn_wardens"),
        show_advancement_messages: rules.get_bool("show_advancement_messages"),
        // Paper's per-world setting, not a game rule: Paper's default (on) until a
        // configuration surface exposes it.
        cooldown_failed_beehive_releases: defaults.cooldown_failed_beehive_releases,
        send_command_feedback: rules.get_bool("send_command_feedback"),
        global_sound_events: rules.get_bool("global_sound_events"),
    }
}

fn local(pos: BlockPos) -> (usize, usize) {
    // `& 15` keeps 0..=15.
    #[allow(clippy::cast_sign_loss)]
    let xz = ((pos.x & 15) as usize, (pos.z & 15) as usize);
    xz
}

fn local_pos(pos: BlockPos) -> LocalPos {
    LocalPos::from_block(pos.x, pos.y, pos.z)
}

impl BlockWorld for LevelBlocks<'_> {
    fn as_dyn(&self) -> &dyn BlockWorld {
        self
    }

    /// M11c1 L6: the rods of the level's point-of-interest index.
    fn lightning_rods_in_square(&self, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        self.chunks
            .portals
            .in_square_of(crate::game::portal::PoiKind::LightningRod, center, radius)
    }

    /// M11d BE: the hives and nests of the level's point-of-interest index, hives first.
    fn bee_hives_in_square(&self, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        let mut hives =
            self.chunks
                .portals
                .in_square_of(crate::game::portal::PoiKind::Beehive, center, radius);
        hives.extend(self.chunks.portals.in_square_of(
            crate::game::portal::PoiKind::BeeNest,
            center,
            radius,
        ));
        hives
    }

    fn as_dyn_mut(&mut self) -> &mut dyn BlockWorld {
        self
    }

    fn world_border(&self) -> WorldBorder {
        self.chunks.world_border
    }

    fn min_y(&self) -> i32 {
        self.chunks.dimension().min_y
    }

    fn height(&self) -> i32 {
        self.chunks.dimension().height
    }

    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.chunk(pos).is_some()
    }

    fn state_reads_chunks(&self) -> bool {
        true
    }

    fn state(&self, pos: BlockPos) -> u16 {
        let (x, z) = local(pos);
        self.chunk(pos).map_or(0, |chunk| chunk.block(x, pos.y, z))
    }

    /// One chunk lookup where the default asks `is_loaded` and then `state`.
    fn state_if_loaded(&self, pos: BlockPos) -> Option<u16> {
        let (x, z) = local(pos);
        self.chunk(pos).map(|chunk| chunk.block(x, pos.y, z))
    }

    fn column_tops(&self, x: i32, z: i32) -> Option<[i32; 3]> {
        let pos = BlockPos::new(x, 0, z);
        let chunk = self.chunk(pos)?;
        // A debug level's blocks are a view over the stored ones, whose heightmaps do not
        // describe them.
        if chunk.heightmaps_stale() || chunk.has_debug_blocks() {
            return None;
        }
        let (local_x, local_z) = local(pos);
        let below = self.min_y() - 1;
        let top = |kind| {
            let entry = chunk.heightmaps().get(kind)?.get(local_x + local_z * 16);
            i32::try_from(entry).ok().map(|entry| below + entry)
        };
        Some([
            top(HeightmapKind::WorldSurface)?,
            top(HeightmapKind::OceanFloor)?,
            top(HeightmapKind::MotionBlocking)?,
        ])
    }

    fn entities_pending(&self, pos: BlockPos) -> bool {
        self.chunks.items.has_arrivals(pos.chunk())
    }

    fn for_each_state(&self, min: BlockPos, max: BlockPos, visit: &mut dyn FnMut(BlockPos, u16)) {
        plank_game::world::for_each_chunk_state(
            min,
            max,
            |chunk| self.chunks.get(chunk).map(Some),
            visit,
        );
    }

    fn write_state(&mut self, pos: BlockPos, state: u16) -> Option<BlockWrite> {
        let (x, z) = local(pos);
        let write = self.chunk_mut(pos)?.set_block_state(x, pos.y, z, state)?;
        // M12 Q2: the level's portal points of interest follow the write.
        self.chunks.portals.on_write(pos, write.old, state);
        // M11e PO: the level's village points of interest follow the write too.
        self.chunks.poi.on_block_changed(pos, write.old, state);
        Some(write)
    }

    /// M11e BR: the level's POI index, the one the villager packages claim beds from.
    fn poi_manager(&mut self) -> Option<&mut plank_game::village::poi::PoiManager> {
        Some(self.chunks.poi.manager_mut())
    }

    /// M11e RV: the level's raids, for the raider goals.
    fn raid_level(&mut self) -> Option<&mut dyn plank_game::village::raid_store::RaidLevel> {
        self.raids
            .as_deref_mut()
            .map(|raids| raids as &mut dyn plank_game::village::raid_store::RaidLevel)
    }

    /// M11e RA: the level's raids saved data for a shared read.
    fn raid_store(&self) -> Option<&plank_game::village::raid_store::RaidsStore> {
        self.raids
            .as_deref()
            .and_then(super::village::RaidsLevel::store)
    }

    /// M11e RA: the occupied village points within `radius` of `center`.
    fn village_pois_in_range(&self, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        self.chunks
            .poi
            .manager()
            .get_in_range(
                plank_game::village::poi::PoiKind::is_village,
                center,
                radius,
                plank_game::village::poi::Occupancy::IsOccupied,
            )
            .into_iter()
            .map(plank_game::village::poi::PoiRecord::pos)
            .collect()
    }

    /// M11e BA: the villager daily queries over the same live index.
    fn poi_type(&self, pos: BlockPos) -> Option<plank_game::village::poi::PoiKind> {
        self.chunks.poi.manager().get_type(pos)
    }

    /// The wandering trader spawner's reference: the first meeting point (a bell) in the
    /// index's scan order within the radius.
    fn meeting_point_near(&self, center: BlockPos, radius: i32) -> Option<BlockPos> {
        self.chunks.poi.manager().find_meeting_point(center, radius)
    }

    fn poi_find_all_with_type(
        &self,
        kind: plank_game::village::poi::PoiKind,
        filter: &mut dyn FnMut(BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: plank_game::village::poi::Occupancy,
    ) -> Vec<BlockPos> {
        // The manager's scan order, then the caller's filter (which only rejects positions).
        self.chunks
            .poi
            .manager()
            .get_in_range(|k| k == kind, center, radius, occupancy)
            .into_iter()
            .map(plank_game::village::poi::PoiRecord::pos)
            .filter(|&pos| filter(pos))
            .collect()
    }

    fn poi_find_closest(
        &self,
        matches: &dyn Fn(plank_game::village::poi::PoiKind) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: plank_game::village::poi::Occupancy,
    ) -> Option<(plank_game::village::poi::PoiKind, BlockPos)> {
        self.chunks
            .poi
            .manager()
            .find_closest_with_type(matches, center, radius, occupancy)
    }

    fn poi_sections_to_village(&self, pos: plank_types::SectionPos) -> i32 {
        self.chunks.poi.manager().sections_to_village(pos)
    }

    fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity> {
        self.chunk(pos)?.block_entities().get(local_pos(pos))
    }

    fn block_entity_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        self.changes.context.block_entities.invalidate(pos);
        self.chunk_mut(pos)?
            .block_entities_mut()
            .get_mut(local_pos(pos))
    }

    fn block_entity_quiet_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        let chunk = self.chunk_mut(pos)?;
        // Only unshare the block entities when there is one to write.
        chunk.block_entities().get(local_pos(pos))?;
        chunk.block_entities_quiet_mut().get_mut(local_pos(pos))
    }

    fn put_block_entity(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity> {
        self.changes.context.block_entities.invalidate(pos);
        let kind = entity.kind;
        let state = self.state(pos);
        let old = self
            .chunk_mut(pos)?
            .block_entities_mut()
            .insert(local_pos(pos), entity);
        // D9: a ticking kind gets (or rebinds) its ticker, any other kind drops it.
        let context = &mut self.changes.context;
        context
            .tickers
            .update(pos, kind, state, &context.environment);
        old
    }

    fn take_block_entity(&mut self, pos: BlockPos) -> Option<BlockEntity> {
        self.changes.context.block_entities.note_removed(pos);
        self.changes.context.block_entities.invalidate(pos);
        self.changes
            .context
            .game_events
            .unregister_block_entities_at(pos);
        self.changes.context.tickers.remove(pos);
        let chunk = self.chunk_mut(pos)?;
        // Only unshare (and dirty) the block entities when there is one to remove.
        chunk.block_entities().get(local_pos(pos))?;
        chunk.block_entities_mut().remove(local_pos(pos))
    }

    fn block_changed(&mut self, pos: BlockPos) {
        if self.chunk(pos).is_some() {
            self.changes.block_changed(self.chunks.dimension(), pos);
        }
    }

    fn block_entity_changed(&mut self, pos: BlockPos) {
        if self.chunk(pos).is_some() {
            self.changes.block_entity_changed(pos);
        }
    }

    fn obstructing(&self, aabb: &Aabb) -> bool {
        self.obstacles
            .iter()
            .chain(self.building_boxes())
            .any(|o| (0..3).all(|axis| o[axis] < aabb[axis + 3] && aabb[axis] < o[axis + 3]))
    }

    fn ticks(&self, pos: BlockPos) -> Option<&ScheduledTicks> {
        Some(self.chunk(pos)?.scheduled_ticks())
    }

    fn ticks_mut(&mut self, pos: BlockPos) -> Option<&mut ScheduledTicks> {
        Some(self.chunk_mut(pos)?.scheduled_ticks_mut())
    }

    fn game_time(&self) -> i64 {
        self.game_time
    }

    fn context(&mut self) -> &mut WorldContext {
        // The store can change through the context: pin the building boxes first, so they
        // stay the snapshot the view was built with (what the eager list used to be).
        let _ = self.building_boxes();
        &mut self.changes.context
    }

    fn context_ref(&self) -> &WorldContext {
        &self.changes.context
    }

    fn exploration_maps(&self) -> Option<&dyn plank_game::exploration::ExplorationMaps> {
        self.maps
            .as_ref()
            .map(|maps| maps as &dyn plank_game::exploration::ExplorationMaps)
    }

    fn find_nearest_eye_structure(&self, pos: BlockPos) -> Option<BlockPos> {
        let generator = self.generator.as_ref()?;
        let targets = structures_in("minecraft:eye_of_ender_located")?;
        generator
            .locate_structure(&targets, pos, 100, &|chunk| {
                self.world_border().is_chunk_in_bounds(chunk)
            })
            .map(|(found, _)| found)
    }

    fn find_nearest_dolphin_structure(&self, pos: BlockPos) -> Option<BlockPos> {
        let generator = self.generator.as_ref()?;
        let targets = structures_in("minecraft:dolphin_located")?;
        generator.locate_map_structure(&targets, pos, 50, false)
    }

    fn behaviour(&self) -> &'static dyn BlockBehaviour {
        self.behaviour
    }

    fn chunk_at(&self, pos: ChunkPos) -> Option<&Chunk> {
        self.chunks.get(pos)
    }

    fn is_block_ticking(&self, pos: ChunkPos) -> bool {
        self.chunks.is_block_ticking(pos)
    }

    fn is_entity_ticking(&self, pos: ChunkPos) -> bool {
        self.chunks.is_entity_ticking(pos)
    }

    fn container_viewers(&self) -> &[ContainerViewer] {
        &self.viewers
    }

    fn players(&self) -> &[PlayerFacts] {
        &self.players
    }

    /// The trait's routing, after the tests' capture saw the delivery.
    #[cfg(test)]
    fn handle_game_event(
        &mut self,
        delivery: plank_game::world::game_event::Delivery,
        event: plank_game::world::game_event::GameEvent,
        context: &plank_game::world::game_event::GameEventContext,
        origin: plank_types::Vec3,
    ) -> bool {
        self.changes
            .captured_events
            .record(delivery.key, event, context, origin);
        plank_game::world::game_event::route_delivery(self, delivery, event, context, origin)
    }
}

/// The members of the structure tag `name` in the running version, as registry ids.
fn structures_in(name: &str) -> Option<Vec<plank_types::Identifier>> {
    let version = plank_data::game_data::current();
    let tag = plank_data::tags::structure_tag(version, name)?;
    let structures = plank_data::worldgen::current_tables().structures;
    Some(
        tag.ids
            .iter()
            .filter_map(|&index| {
                let name = structures.get(usize::try_from(index).ok()?)?.0;
                plank_types::Identifier::parse(name).ok()
            })
            .collect(),
    )
}

impl ServerState {
    /// Refreshes the rules' game-rule snapshot (D13) from the level's game rules. The
    /// snapshot is rebuilt only when the rule store's version moved: every write to the
    /// store bumps it ([`GameRules::set`], whichever path writes), loading starts a
    /// store at version 0 with no snapshot cached yet, and a level switch swaps the
    /// snapshot and its version together ([`BlockChanges::hand_over_shared`]).
    pub(crate) fn refresh_rules(&mut self) {
        let version = self.game_rules().version();
        if self.block_changes.cached_rules_version == Some(version) {
            return;
        }
        self.block_changes.context.rules = rules(self.game_rules());
        self.block_changes.cached_rules_version = Some(version);
    }

    /// The block state at `pos` straight from the chunk manager: the answer
    /// [`LevelBlocks::state`] gives (air for an unloaded chunk or a position outside
    /// its height), without building a level snapshot for a single read.
    pub(crate) fn block_state_at(&self, pos: BlockPos) -> u16 {
        let (x, z) = local(pos);
        self.world
            .chunks
            .get(pos.chunk())
            .map_or(0, |chunk| chunk.block(x, pos.y, z))
    }

    /// The overworld's blocks as a [`BlockWorld`]: players that are not spectators block
    /// building with a standing player's box; the players with a container menu open are
    /// snapshotted for the opener rechecks, and every player for the fire and growth rules
    /// (M9b D4); the rules' game-rule snapshot (D13) and the difficulty (M9b D4) are
    /// refreshed.
    pub(crate) fn level_blocks(&mut self) -> LevelBlocks<'_> {
        let inputs = self.level_inputs();
        let generator = Arc::clone(&self.world.generator);
        let dimension = super::map::dimension_name(self.world.level);
        let maps =
            super::map::MapSeam::new(generator, &mut self.maps, &mut self.map_index, dimension);
        LevelBlocks::new(
            &mut self.world.chunks,
            &mut self.block_changes,
            inputs.game_time,
            inputs.obstacles,
        )
        .with_building_entities()
        .with_viewers(inputs.viewers)
        .with_players(inputs.players)
        .with_raids(&mut self.world.raids)
        .with_maps(maps)
        .with_generator(Arc::clone(&self.world.generator))
    }

    /// [`ServerState::level_blocks`] next to the player map: the living tick resolves its
    /// damage sources from the map while the world view is borrowed.
    pub(crate) fn level_blocks_with_players(
        &mut self,
        facts: Vec<PlayerFacts>,
    ) -> (
        LevelBlocks<'_>,
        &rustc_hash::FxHashMap<plank_ports::ConnectionId, super::player::Player>,
    ) {
        // The caller's facts are the view's players: this snapshot's own are not built.
        let inputs = self.level_inputs_inner(false);
        let generator = Arc::clone(&self.world.generator);
        let dimension = super::map::dimension_name(self.world.level);
        let maps =
            super::map::MapSeam::new(generator, &mut self.maps, &mut self.map_index, dimension);
        let world = LevelBlocks::new(
            &mut self.world.chunks,
            &mut self.block_changes,
            inputs.game_time,
            inputs.obstacles,
        )
        .with_building_entities()
        .with_viewers(inputs.viewers)
        .with_players(facts)
        .with_raids(&mut self.world.raids)
        .with_maps(maps)
        .with_generator(Arc::clone(&self.world.generator));
        (world, &self.players)
    }

    /// The players' facts alone: like [`ServerState::level_blocks`] it refreshes the rules and
    /// the difficulty, but it builds no world snapshot (for the paths that only read the
    /// facts).
    pub(crate) fn player_facts(&mut self) -> Vec<PlayerFacts> {
        self.refresh_rules();
        self.refresh_difficulty();
        let level = self.world.level;
        self.refresh_spawn_protections_cache();
        player_snapshot(
            &self.players,
            &self.tracking,
            level,
            &self.block_changes.context.teams,
            &self.spawn_protections_cache.map,
        )
    }

    /// Spawn protection per connection, as the block rules see it.
    pub(crate) fn spawn_protections(
        &self,
    ) -> rustc_hash::FxHashMap<
        plank_ports::ConnectionId,
        plank_game::interaction::rules::SpawnProtection,
    > {
        // Both versions read it: 26.4's brittle ice, and farmland trampling and turtle eggs
        // in either.
        let spawn = self.world.level_state.spawn();
        let any_ops = self.admin.snapshot().ops().next().is_some();
        self.players
            .iter()
            .map(|(connection, player)| {
                (
                    *connection,
                    plank_game::interaction::rules::SpawnProtection {
                        spawn: spawn.pos,
                        radius: self.settings.spawn_protection,
                        any_ops,
                        is_op: self.is_op(player.uuid()),
                        in_spawn_dimension: player.level() == spawn.level,
                    },
                )
            })
            .collect()
    }

    /// Refreshes the cached spawn protections when anything they were computed from
    /// moved: the admin lists (the generation an op, deop or any other publish bumps),
    /// the world spawn, the data version, or the players themselves (connection,
    /// UUID and level, in map order). A snapshot whose key still matches reuses the
    /// cached map, so its per-player op lookups happen once per change, not once per
    /// snapshot.
    fn refresh_spawn_protections_cache(&mut self) {
        let version = plank_data::game_data::current();
        let generation = self.admin.generation();
        let spawn = self.world.level_state.spawn();
        let cache = &self.spawn_protections_cache;
        if cache.valid
            && cache.version == version
            && cache.generation == generation
            && cache.spawn == spawn
            && cache.players.len() == self.players.len()
            && cache.players.iter().zip(self.players.iter()).all(
                |(cached, (connection, player))| {
                    cached.0 == *connection
                        && cached.1 == player.uuid()
                        && cached.2 == player.level()
                },
            )
        {
            return;
        }
        let map = self.spawn_protections();
        let players = self
            .players
            .iter()
            .map(|(connection, player)| (*connection, player.uuid(), player.level()))
            .collect();
        self.spawn_protections_cache = SpawnProtectionsCache {
            valid: true,
            version,
            generation,
            spawn,
            players,
            map,
        };
    }

    /// What [`ServerState::level_blocks`] builds its world from, with the rules and the
    /// difficulty refreshed (M10b: the entity phase builds the world beside the player port,
    /// `entities::player_port`).
    pub(crate) fn level_inputs(&mut self) -> LevelInputs {
        self.level_inputs_inner(true)
    }

    /// Brings [`plank_game::world::WorldContext::away_players`] in step with the players of
    /// the other levels (`PlayerList.getPlayer` finds a player in any level, parked ones too).
    /// It runs for every level view, so no death can read an earlier state of them: the
    /// entries are written over in place, and a main-hand stack is cloned only when it
    /// differs from the entry's.
    fn sync_away_players(&mut self) {
        let level = self.world.level;
        let away = &mut self.block_changes.context.away_players;
        let mut count = 0;
        for (connection, player) in self.players.iter().chain(self.levels.away.iter()) {
            // Still a player of the server while it waits for its exit from this level.
            if (player.level() == level && !player.awaiting_exit()) || player.is_disconnected() {
                continue;
            }
            let crouching = self.tracking.is_crouching(*connection);
            let sneaking = self.tracking.is_holding_shift(*connection);
            let height = if player.in_low_pose() {
                LOW_HEIGHT
            } else if crouching {
                CROUCHING_HEIGHT
            } else {
                PLAYER_HEIGHT
            };
            let game_mode = player.game_mode();
            let hand = player.inventory().items.main_hand().stack();
            let same_hand = away.get(count).is_some_and(|entry| {
                hand.map_or_else(
                    || entry.main_hand.is_empty(),
                    |hand| *hand == entry.main_hand,
                )
            });
            let main_hand = if same_hand {
                std::mem::take(&mut away[count].main_hand)
            } else {
                hand.cloned().unwrap_or_default()
            };
            let entry = plank_game::world::AwayPlayer {
                uuid: player.uuid().as_u128(),
                entity_id: player.entity_id(),
                luck: player.living().luck(),
                feet: player.pos(),
                half_width: PLAYER_HALF_WIDTH,
                height,
                on_ground: player.facts_on_ground(),
                sneaking,
                creative_flying: game_mode == plank_types::GameMode::Creative && player.is_flying(),
                game_mode,
                input: player.ride_input(),
                main_hand,
            };
            match away.get_mut(count) {
                Some(slot) => *slot = entry,
                None => away.push(entry),
            }
            count += 1;
        }
        away.truncate(count);
    }

    /// [`ServerState::level_inputs`], building the players' facts only when
    /// `rebuild_players`: the living tick hands its own facts to the view
    /// ([`ServerState::level_blocks_with_players`]) and discards this snapshot's, so
    /// building it (and the spawn protections it carries) would be work nobody reads.
    /// Everything else the inputs carry is built either way.
    fn level_inputs_inner(&mut self, rebuild_players: bool) -> LevelInputs {
        self.refresh_rules();
        self.refresh_difficulty();
        // M12: only the players in this level (the others may be parked already).
        let level = self.world.level;
        self.sync_away_players();
        let viewers = super::containers::viewer_snapshot(&self.containers, &self.players, level);
        let players = if rebuild_players {
            self.refresh_spawn_protections_cache();
            player_snapshot(
                &self.players,
                &self.tracking,
                level,
                &self.block_changes.context.teams,
                &self.spawn_protections_cache.map,
            )
        } else {
            Vec::new()
        };
        let obstacles: Vec<Aabb> = self
            .players
            .values()
            .filter(|p| p.level() == level && !p.is_spectator() && !p.awaiting_exit())
            .map(|p| {
                let pos = p.pos();
                [
                    pos.x - PLAYER_HALF_WIDTH,
                    pos.y,
                    pos.z - PLAYER_HALF_WIDTH,
                    pos.x + PLAYER_HALF_WIDTH,
                    pos.y + PLAYER_HEIGHT,
                    pos.z + PLAYER_HALF_WIDTH,
                ]
            })
            .collect();
        LevelInputs {
            game_time: self.game_time(),
            obstacles,
            viewers,
            players,
        }
    }
}

/// The boxes of the entities with `blocksBuilding` (alive): mobs, boats and minecarts,
/// armor stands, end crystals, primed TNT and falling blocks. Items, experience orbs,
/// projectiles, frames, paintings and clouds do not block building.
///
/// The box order is not the entity id order: only [`BlockWorld::obstructing`] reads the list
/// (an `any` over the boxes), so it is not observable.
pub(crate) fn building_entity_boxes(store: &plank_game::entity::store::EntityStore) -> Vec<Aabb> {
    use plank_game::entity::EntityKind;
    use plank_game::entity::static_entity::StaticKind;
    let mut boxes = Vec::new();
    for e in store.values() {
        let building = e.base.is_alive()
            && match &e.kind {
                EntityKind::Mob(_)
                | EntityKind::Vehicle(_)
                | EntityKind::PrimedTnt(_)
                | EntityKind::FallingBlock(_) => true,
                EntityKind::Static(stored) => matches!(
                    stored.kind(),
                    Some(StaticKind::ArmorStand | StaticKind::EndCrystal)
                ),
                _ => false,
            };
        if building {
            boxes.push(e.bounding_box());
        }
    }
    boxes
}

/// The spawn protections of the last snapshot and the facts they were computed from
/// (`ServerState::refresh_spawn_protections_cache`): the data version, the admin lists'
/// generation, the world spawn and the players' (connection, UUID, level) in map order.
/// Anything not listed here (a player's position, equipment, effects) does not feed a
/// protection, so it cannot stale the cache.
#[derive(Default)]
pub(crate) struct SpawnProtectionsCache {
    /// Whether `map` was computed at all.
    valid: bool,
    /// The data version the map was computed under (another version has no protections).
    version: plank_data::GameVersion,
    /// The admin lists' generation at the computation.
    generation: u64,
    /// The world spawn at the computation.
    spawn: SpawnPoint,
    /// The players at the computation, in map iteration order.
    players: Vec<(ConnectionId, Uuid, LevelId)>,
    /// The protections, per connection.
    map: FxHashMap<ConnectionId, plank_game::interaction::rules::SpawnProtection>,
}

/// The snapshots a [`LevelBlocks`] of the level is built from ([`ServerState::level_inputs`]).
pub(crate) struct LevelInputs {
    /// The level's game time.
    pub(crate) game_time: i64,
    /// The boxes of the players that block building (the store's entities are added by the
    /// view, [`LevelBlocks::with_building_entities`], when something asks for them).
    pub(crate) obstacles: Vec<Aabb>,
    /// The players with a container menu open.
    pub(crate) viewers: Vec<ContainerViewer>,
    /// The players' facts.
    pub(crate) players: Vec<PlayerFacts>,
}

/// The players in the level as the block and entity rules see them (M9b D4; M10 D5), in
/// connection order.
fn player_snapshot(
    players: &rustc_hash::FxHashMap<plank_ports::ConnectionId, super::player::Player>,
    tracking: &super::tracking::Tracking,
    level: plank_ports::LevelId,
    teams: &plank_game::scoreboard::TeamRules,
    protections: &rustc_hash::FxHashMap<
        plank_ports::ConnectionId,
        plank_game::interaction::rules::SpawnProtection,
    >,
) -> Vec<PlayerFacts> {
    let mut connections: Vec<_> = players.keys().copied().collect();
    connections.sort_unstable();
    // The effects the facts ask for by name, resolved once per build instead of once per
    // player: the registry does not change between them (or between builds).
    let effect = plank_game::living::effects::effect_id;
    let invisibility = effect("minecraft:invisibility");
    let bad_omen = effect("minecraft:bad_omen");
    let trial_omen = effect("minecraft:trial_omen");
    // The players of the level are at most all of them: one allocation for the list.
    let mut facts = Vec::with_capacity(players.len());
    facts.extend(
        connections
            .into_iter()
            .filter_map(|connection| players.get(&connection).map(|p| (connection, p)))
            // A player waiting for its exit from the end is gone from it.
            .filter(|(_, player)| player.level() == level && !player.awaiting_exit())
            .map(|(connection, player)| {
                let feet = player.pos();
                let crouching = tracking.is_crouching(connection);
                let (height, eye) = if player.in_low_pose() {
                    (LOW_HEIGHT, LOW_EYE_HEIGHT)
                } else if crouching {
                    (CROUCHING_HEIGHT, CROUCHING_EYE_HEIGHT)
                } else {
                    (PLAYER_HEIGHT, STANDING_EYE_HEIGHT)
                };
                let game_mode = player.game_mode();
                let equipment = super::inventory::equipment::current_equipment_items(player);
                let effects = &player.living().effects.active;
                PlayerFacts {
                    known_movement: player.vitals().known_movement,
                    input: player.ride_input(),
                    knockback_resistance: player
                        .living()
                        .attributes
                        .value("minecraft:knockback_resistance"),
                    explosion_knockback_resistance: player
                        .living()
                        .attributes
                        .value("minecraft:explosion_knockback_resistance"),
                    block_interaction_range: player
                        .living()
                        .attributes
                        .value("minecraft:block_interaction_range"),
                    luck: player.living().luck(),
                    team: teams.member_id(player.name()),
                    entity_id: player.entity_id(),
                    view_distance: player.view().radius,
                    feet,
                    bounding_box: [
                        feet.x - PLAYER_HALF_WIDTH,
                        feet.y,
                        feet.z - PLAYER_HALF_WIDTH,
                        feet.x + PLAYER_HALF_WIDTH,
                        feet.y + height,
                        feet.z + PLAYER_HALF_WIDTH,
                    ],
                    eyes: plank_types::Vec3::new(feet.x, feet.y + eye, feet.z),
                    game_mode,
                    // `isAlive`: a dead or dying player is no target, pusher or despawn anchor.
                    alive: !player.is_dead(),
                    invulnerable_time: player.living().invulnerable_time,
                    invulnerable: player.flags().invulnerable,
                    silent: player.flags().silent,
                    sneaking: tracking.is_holding_shift(connection),
                    creative_flying: game_mode == plank_types::GameMode::Creative
                        && player.is_flying(),
                    spectator: player.is_spectator(),
                    on_ground: player.facts_on_ground(),
                    in_powder_snow: player.vitals().body.is_in_powder_snow,
                    vehicle: player.vehicle(),
                    // M11a: what the mobs' AI reads of a player.
                    sprinting: tracking.is_sprinting(connection),
                    swimming: player.is_swimming(),
                    invisible: player.living().effects.has(invisibility),
                    hands: [equipment[0], equipment[1]],
                    head: equipment[5],
                    armor: [equipment[2], equipment[3], equipment[4], equipment[5]],
                    uuid: player.uuid().as_u128(),
                    time_since_rest: player.time_since_rest(),
                    warden_tracker: player.warden_tracker(),
                    bad_omen: effects.get(&bad_omen).map(|instance| instance.amplifier),
                    trial_omen: effects.get(&trial_omen).map(|instance| instance.duration),
                    spawn_protection: protections.get(&connection).copied(),
                }
            }),
    );
    facts
}

/// The build before the per-player lookups were hoisted and the equipment stacks skipped,
/// kept as the test oracle (see `player_snapshot_matches_the_stack_building_path`).
#[cfg(test)]
pub(crate) fn player_snapshot_full(
    players: &rustc_hash::FxHashMap<plank_ports::ConnectionId, super::player::Player>,
    tracking: &super::tracking::Tracking,
    level: plank_ports::LevelId,
    teams: &plank_game::scoreboard::TeamRules,
    protections: &rustc_hash::FxHashMap<
        plank_ports::ConnectionId,
        plank_game::interaction::rules::SpawnProtection,
    >,
) -> Vec<PlayerFacts> {
    let mut connections: Vec<_> = players.keys().copied().collect();
    connections.sort_unstable();
    connections
        .into_iter()
        .filter_map(|connection| players.get(&connection).map(|p| (connection, p)))
        .filter(|(_, player)| player.level() == level && !player.awaiting_exit())
        .map(|(connection, player)| {
            let feet = player.pos();
            let crouching = tracking.is_crouching(connection);
            let (height, eye) = if player.in_low_pose() {
                (LOW_HEIGHT, LOW_EYE_HEIGHT)
            } else if crouching {
                (CROUCHING_HEIGHT, CROUCHING_EYE_HEIGHT)
            } else {
                (PLAYER_HEIGHT, STANDING_EYE_HEIGHT)
            };
            let game_mode = player.game_mode();
            let equipment = super::inventory::equipment::current_equipment(player);
            let effects = &player.living().effects.active;
            let omen = |name: &str| effects.get(&plank_game::living::effects::effect_id(name));
            PlayerFacts {
                known_movement: player.vitals().known_movement,
                input: player.ride_input(),
                knockback_resistance: player
                    .living()
                    .attributes
                    .value("minecraft:knockback_resistance"),
                explosion_knockback_resistance: player
                    .living()
                    .attributes
                    .value("minecraft:explosion_knockback_resistance"),
                block_interaction_range: player
                    .living()
                    .attributes
                    .value("minecraft:block_interaction_range"),
                luck: player.living().luck(),
                team: teams.member_id(player.name()),
                entity_id: player.entity_id(),
                view_distance: player.view().radius,
                feet,
                bounding_box: [
                    feet.x - PLAYER_HALF_WIDTH,
                    feet.y,
                    feet.z - PLAYER_HALF_WIDTH,
                    feet.x + PLAYER_HALF_WIDTH,
                    feet.y + height,
                    feet.z + PLAYER_HALF_WIDTH,
                ],
                eyes: plank_types::Vec3::new(feet.x, feet.y + eye, feet.z),
                game_mode,
                // `isAlive`: a dead or dying player is no target, pusher or despawn anchor.
                alive: !player.is_dead(),
                invulnerable_time: player.living().invulnerable_time,
                invulnerable: player.flags().invulnerable,
                silent: player.flags().silent,
                sneaking: tracking.is_holding_shift(connection),
                creative_flying: game_mode == plank_types::GameMode::Creative && player.is_flying(),
                spectator: player.is_spectator(),
                on_ground: player.facts_on_ground(),
                in_powder_snow: player.vitals().body.is_in_powder_snow,
                vehicle: player.vehicle(),
                // M11a: what the mobs' AI reads of a player.
                sprinting: tracking.is_sprinting(connection),
                swimming: player.is_swimming(),
                invisible: player
                    .living()
                    .effects
                    .has(plank_game::living::effects::effect_id(
                        "minecraft:invisibility",
                    )),
                hands: [equipment[0].item(), equipment[1].item()],
                head: equipment[5].item(),
                armor: [
                    equipment[2].item(),
                    equipment[3].item(),
                    equipment[4].item(),
                    equipment[5].item(),
                ],
                uuid: player.uuid().as_u128(),
                time_since_rest: player.time_since_rest(),
                warden_tracker: player.warden_tracker(),
                bad_omen: omen("minecraft:bad_omen").map(|instance| instance.amplifier),
                trial_omen: omen("minecraft:trial_omen").map(|instance| instance.duration),
                spawn_protection: protections.get(&connection).copied(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The eager list the view used to build for every caller, kept as the test oracle: the
    /// store's records in id order, alive building entities only, boxed.
    fn eager_obstacles(store: &plank_game::entity::store::EntityStore) -> Vec<Aabb> {
        use plank_game::entity::EntityKind;
        use plank_game::entity::static_entity::StaticKind;
        store
            .iter()
            .filter(|e| {
                e.base.is_alive()
                    && match &e.kind {
                        EntityKind::Mob(_)
                        | EntityKind::Vehicle(_)
                        | EntityKind::PrimedTnt(_)
                        | EntityKind::FallingBlock(_) => true,
                        EntityKind::Static(stored) => matches!(
                            stored.kind(),
                            Some(StaticKind::ArmorStand | StaticKind::EndCrystal)
                        ),
                        _ => false,
                    }
            })
            .map(plank_game::entity::Entity::bounding_box)
            .collect()
    }

    fn overlaps(a: &Aabb, b: &Aabb) -> bool {
        (0..3).all(|axis| a[axis] < b[axis + 3] && b[axis] < a[axis + 3])
    }

    /// The lazily built entity boxes answer exactly like the eager list, through random
    /// adds, removals, moves and teleports, and a mutation made through the view's own
    /// `context()` does not change its answers (the boxes are pinned first, as the eager
    /// snapshot was taken at construction).
    #[test]
    #[allow(
        clippy::too_many_lines,
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "one randomized scenario; the casts only pick random test positions and ids"
    )]
    fn lazy_building_entity_boxes_match_the_eager_snapshot() {
        use plank_data::dimension::dimension_type;
        use plank_game::entity::orb;
        use plank_game::entity::tnt::PrimedTnt;
        use plank_game::entity::{Entity, EntityBase, EntityKind};
        use plank_ports::LevelId;
        use plank_types::Vec3;

        use crate::StorageTuning;

        fn record(id: i32, pos: Vec3, building: bool) -> Entity {
            let mut entity = if building {
                let state = plank_data::blocks::default_state("minecraft:tnt").unwrap();
                let type_id = plank_game::entity::types::type_id("minecraft:tnt").unwrap();
                Entity {
                    base: EntityBase::new(
                        id,
                        u128::from(id.unsigned_abs()),
                        type_id,
                        pos,
                        0.98,
                        0.98,
                    ),
                    kind: EntityKind::PrimedTnt(PrimedTnt::new(state, None)),
                }
            } else {
                orb::new_entity(
                    id,
                    u128::from(id.unsigned_abs()),
                    pos,
                    1,
                    Vec3::new(0.0, 0.0, 0.0),
                    0.0,
                )
            };
            // Passengers and vehicles are records like any other: their boxes still count.
            if id % 5 == 0 {
                entity.base.passenger_ids = vec![id + 1];
            }
            if id % 7 == 0 {
                entity.base.vehicle = Some(id - 1);
            }
            entity
        }
        plank_mojang::testing::install_registries().expect("official server jar");

        let overworld = dimension_type("minecraft:overworld").unwrap();
        let mut chunks =
            ChunkManager::new(LevelId::OVERWORLD, overworld, 2, &StorageTuning::default());
        let mut changes = BlockChanges::default();
        let mut next = 0x2545_F491_4F6C_DD1Du64;
        let mut random = move || {
            next ^= next << 13;
            next ^= next >> 7;
            next ^= next << 17;
            next
        };
        let pos = |random: &mut dyn FnMut() -> u64| {
            let f = |bits: u64| (bits % 10_000) as f64 / 20.0 - 250.0;
            Vec3::new(f(random()), f(random()), f(random()))
        };
        let mut next_id = 1;
        for round in 0..40 {
            for _ in 0..(random() % 5) {
                let alive: Vec<i32> = changes
                    .context
                    .entities
                    .iter()
                    .filter(|e| e.base.is_alive())
                    .map(plank_game::entity::Entity::id)
                    .collect();
                match random() % 5 {
                    // A new building record, a new non-building record.
                    0 | 1 => {
                        let at = pos(&mut random);
                        let e = record(next_id, at, random() % 2 == 0);
                        changes.context.entities.add(e);
                        next_id += 1;
                    }
                    // A removal (kept in the store, not alive).
                    2 => {
                        if let Some(&id) = alive.get((random() as usize) % alive.len().max(1)) {
                            changes
                                .context
                                .entities
                                .remove(id, plank_game::entity::RemovalReason::Killed);
                        }
                    }
                    // A short move and a teleport.
                    3 | 4 => {
                        if let Some(&id) = alive.get((random() as usize) % alive.len().max(1)) {
                            let at = if random() % 2 == 0 {
                                let old = changes.context.entities.get(id).unwrap().base.pos;
                                Vec3::new(old.x + 1.5, old.y, old.z - 0.5)
                            } else {
                                pos(&mut random)
                            };
                            changes.context.entities.get_mut(id).unwrap().base.pos = at;
                            changes.context.entities.moved(id);
                        }
                    }
                    _ => unreachable!(),
                }
            }
            let oracle = eager_obstacles(&changes.context.entities);
            let mut world =
                LevelBlocks::new(&mut chunks, &mut changes, 0, Vec::new()).with_building_entities();
            // A mutation through the view: the boxes stay the pre-view snapshot (the context
            // pins them before handing out the store).
            world
                .context()
                .entities
                .add(record(10_000 + round, Vec3::new(0.0, 0.0, 0.0), true));
            // The added entity's own box would block here if the snapshot were not pinned.
            let targeted = [-1.0, -1.0, -1.0, 1.0, 3.0, 1.0];
            assert_eq!(
                world.obstructing(&targeted),
                oracle.iter().any(|o| overlaps(o, &targeted)),
                "the pin of round {round}"
            );
            for _ in 0..200 {
                let at = pos(&mut random);
                let aabb = [
                    at.x - 3.0,
                    at.y - 2.0,
                    at.z - 3.0,
                    at.x + 3.0,
                    at.y + 4.0,
                    at.z + 3.0,
                ];
                let expected = oracle.iter().any(|o| overlaps(o, &aabb));
                assert_eq!(world.obstructing(&aabb), expected, "round {round}");
            }
        }

        // A second dimension has its own store and view: its records never leak into the
        // overworld's answers.
        let nether = dimension_type("minecraft:the_nether").unwrap();
        let mut chunks = ChunkManager::new(LevelId::NETHER, nether, 2, &StorageTuning::default());
        let mut changes = BlockChanges::default();
        changes
            .context
            .entities
            .add(record(1, Vec3::new(0.0, 64.0, 0.0), true));
        changes
            .context
            .entities
            .add(record(2, Vec3::new(8.0, 64.0, 0.0), false));
        let oracle = eager_obstacles(&changes.context.entities);
        let world =
            LevelBlocks::new(&mut chunks, &mut changes, 0, Vec::new()).with_building_entities();
        for _ in 0..100 {
            let at = pos(&mut random);
            let aabb = [
                at.x - 3.0,
                at.y - 2.0,
                at.z - 3.0,
                at.x + 3.0,
                at.y + 4.0,
                at.z + 3.0,
            ];
            let expected = oracle.iter().any(|o| overlaps(o, &aabb));
            assert_eq!(world.obstructing(&aabb), expected, "the nether");
        }
    }

    #[test]
    fn acks_keep_the_highest_sequence_and_refuse_negative_ones() {
        let mut changes = BlockChanges::default();
        let a: ConnectionId = 1;
        assert!(changes.ack(a, 5));
        assert!(changes.ack(a, 3));
        assert!(!changes.ack(a, -1));
        assert!(changes.ack(2, 0));
        let acks = changes.take_acks();
        assert_eq!(acks.get(&a), Some(&5));
        assert_eq!(acks.get(&2), Some(&0));
        assert!(changes.take_acks().is_empty());
    }

    #[test]
    fn sound_seeds_differ() {
        let mut changes = BlockChanges::default();
        assert_ne!(changes.next_seed(), changes.next_seed());
    }

    /// M11e RV: the view answers the level's raid saved data through `BlockWorld::raid_level`.
    #[test]
    fn m11e_rv_raid_level_is_the_levels() {
        use plank_ports::{SpawnPoint, WorldInfo};
        use plank_types::{BlockPos, Difficulty};

        use super::super::tests::state_with;

        plank_mojang::testing::install_registries().expect("official server jar");
        let info = WorldInfo::transient(
            "world",
            5,
            SpawnPoint {
                pos: BlockPos::new(0, -60, 0),
                yaw: 0.0,
                pitch: 0.0,
                ..Default::default()
            },
            Difficulty::Easy,
            false,
        );
        let (mut state, _storage, _channel) = state_with(2, |_| {}, info);
        {
            let mut store = plank_game::village::raid_store::RaidsStore::new();
            store.put(plank_game::village::raid::RaidData::create(
                2,
                BlockPos::new(10, 64, 10),
                2,
            ));
            state.world.raids.set_store(store);
        }
        let mut world = state.level_blocks();
        let level = world
            .raid_level()
            .expect("the view carries the level's raids");
        let raid = level
            .raids()
            .and_then(|store| store.get(2))
            .expect("raid 2");
        assert_eq!(raid.id, 2);
        assert_eq!(raid.center, BlockPos::new(10, 64, 10));
    }

    /// D13: every view refreshes the rules' snapshot of the game rules (a `/gamerule` between
    /// ticks applies to the next view) and of the dimension.
    #[test]
    fn rules_refreshed_per_view() {
        use plank_data::dimension::dimension_type;
        use plank_ports::{LevelId, SpawnPoint, WorldInfo};
        use plank_types::{BlockPos, Difficulty};

        use super::super::tests::state_with;
        use super::super::world_state::game_rules::RuleValue;
        use crate::StorageTuning;

        plank_mojang::testing::install_registries().expect("official server jar");
        let info = WorldInfo::transient(
            "world",
            5,
            SpawnPoint {
                pos: BlockPos::new(0, -60, 0),
                yaw: 0.0,
                pitch: 0.0,
                ..Default::default()
            },
            Difficulty::Easy,
            false,
        );
        let (mut state, _storage, _channel) = state_with(2, |_| {}, info);
        assert_eq!(state.level_blocks().context_ref().rules, Rules::default());
        state
            .set_game_rule("random_tick_speed", RuleValue::Int(7))
            .unwrap();
        state
            .set_game_rule("water_source_conversion", RuleValue::Bool(false))
            .unwrap();
        state
            .set_game_rule("spawn_mobs", RuleValue::Bool(false))
            .unwrap();
        state
            .set_game_rule("spawn_monsters", RuleValue::Bool(false))
            .unwrap();
        // The snapshot follows each change at once.
        assert_eq!(state.block_changes.context.rules.random_tick_speed, 7);
        assert!(!state.block_changes.context.rules.water_source_conversion);
        assert!(!state.block_changes.context.rules.spawn_mobs);
        assert!(!state.block_changes.context.rules.spawn_monsters);
        let world = state.level_blocks();
        assert_eq!(
            world.context_ref().rules,
            Rules {
                random_tick_speed: 7,
                water_source_conversion: false,
                lava_source_conversion: false,
                spawn_mobs: false,
                spawn_monsters: false,
                ..Rules::default()
            }
        );
        // The overworld's facts.
        let environment = world.context_ref().environment;
        assert_eq!(
            (
                environment.fast_lava,
                environment.water_evaporates,
                environment.has_skylight,
                environment.infiniburn
            ),
            (false, false, true, "minecraft:infiniburn_overworld")
        );
        state
            .set_game_rule("lava_source_conversion", RuleValue::Bool(true))
            .unwrap();
        assert!(
            state
                .level_blocks()
                .context_ref()
                .rules
                .lava_source_conversion
        );

        // The nether's fluid attributes, from any view over its chunks.
        let nether = dimension_type("minecraft:the_nether").unwrap();
        let mut chunks =
            ChunkManager::new(LevelId::OVERWORLD, nether, 2, &StorageTuning::default());
        let mut changes = BlockChanges::default();
        changes.context.environment.raining = true;
        let world = LevelBlocks::new(&mut chunks, &mut changes, 0, Vec::new());
        // The dimension's facts change; the weather the tick computed stays.
        assert_eq!(
            world.context_ref().environment,
            Environment {
                dimension: "minecraft:the_nether",
                fast_lava: true,
                water_evaporates: true,
                has_skylight: false,
                infiniburn: "minecraft:infiniburn_nether",
                raining: true,
                ..Environment::default()
            }
        );
    }

    /// A `/gamerule` reaches the rules at once: the next handler's view, built directly with
    /// [`LevelBlocks::new`] like digging's, sees it without a `level_blocks` view in between.
    #[test]
    fn gamerule_command_reaches_the_next_direct_view() {
        use plank_ports::{SpawnPoint, WorldInfo};
        use plank_types::{BlockPos, Difficulty};

        use super::super::tests::state_with;

        plank_mojang::testing::install_registries().expect("official server jar");
        let info = WorldInfo::transient(
            "world",
            5,
            SpawnPoint {
                pos: BlockPos::new(0, -60, 0),
                yaw: 0.0,
                pitch: 0.0,
                ..Default::default()
            },
            Difficulty::Easy,
            false,
        );
        let (mut state, _storage, _channel) = state_with(2, |_| {}, info);
        assert_eq!(state.level_blocks().context_ref().rules, Rules::default());
        state.console_command("gamerule random_tick_speed 9");
        state.console_command("/gamerule lava_source_conversion true");
        let game_time = state.game_time();
        let world = LevelBlocks::new(
            &mut state.world.chunks,
            &mut state.block_changes,
            game_time,
            Vec::new(),
        );
        assert_eq!(world.context_ref().rules.random_tick_speed, 9);
        assert!(world.context_ref().rules.lava_source_conversion);
    }

    /// D9: storing a block entity adds, rebinds or drops its position's ticker; removing one
    /// drops it.
    #[test]
    fn tickers_follow_block_entity_writes() {
        use plank_data::dimension::{DimensionType, dimension_type};
        use plank_data::registry::static_registry;
        use plank_ports::testing::{CollectingSink, MemoryStorage};
        use plank_ports::{ChunkGenerator, ChunkLoadResult, LevelId};

        use super::super::chunks::ChunkCtx;
        use crate::StorageTuning;

        struct Empty;
        impl ChunkGenerator for Empty {
            fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
                Chunk::empty(pos, dimension, 0)
            }
            fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
                0
            }
        }
        plank_mojang::testing::install_registries().expect("official server jar");

        let overworld = dimension_type("minecraft:overworld").unwrap();
        let mut chunks =
            ChunkManager::new(LevelId::OVERWORLD, overworld, 2, &StorageTuning::default());
        let storage = MemoryStorage::new(CollectingSink::new());
        chunks.add_player(1, ChunkPos::new(0, 0), 0);
        let ctx = ChunkCtx {
            storage: &storage,
            generator: &Empty,
            game_time: 0,
            entities: None,
        };
        chunks.tick(1, &ctx);
        let origin = ChunkPos::new(0, 0);
        let chunk = Box::new(Chunk::empty(origin, overworld, 0));
        chunks.on_loaded(origin, ChunkLoadResult::Loaded(chunk), 1);

        let id = |name| {
            static_registry("minecraft:block_entity_type")
                .and_then(|registry| registry.id_of(name))
                .unwrap()
        };
        let (piston, chest) = (id("minecraft:piston"), id("minecraft:chest"));
        let pos = BlockPos::new(3, -60, 4);
        let entity = |kind| BlockEntity::new_at(kind, pos.x, pos.y, pos.z).unwrap();
        let mut changes = BlockChanges::default();
        let mut world = LevelBlocks::new(&mut chunks, &mut changes, 0, Vec::new());
        world.put_block_entity(pos, entity(piston));
        let tickers = |world: &LevelBlocks<'_>| -> Vec<(BlockPos, u32)> {
            world
                .context_ref()
                .tickers
                .tickers()
                .iter()
                .map(|t| (t.pos, t.kind))
                .collect()
        };
        assert_eq!(tickers(&world), [(pos, piston)]);
        // A chest replaces the moving piston: no ticker.
        world.put_block_entity(pos, entity(chest));
        assert!(tickers(&world).is_empty());
        world.put_block_entity(pos, entity(piston));
        assert_eq!(tickers(&world), [(pos, piston)]);
        assert!(world.take_block_entity(pos).is_some());
        assert!(tickers(&world).is_empty());
        // Unloaded chunks take nothing.
        let far = BlockPos::new(500, -60, 4);
        assert!(world.put_block_entity(far, entity(piston)).is_none());
        assert!(tickers(&world).is_empty());
    }

    /// M11e BR: `BlockWorld::poi_manager` is the level's POI index: a bed written into a
    /// loaded chunk is indexed, and a ticket claimed through one view is still taken in the
    /// next one.
    #[test]
    fn m11e_br_poi_manager_is_the_levels() {
        use plank_data::dimension::{DimensionType, dimension_type};
        use plank_game::village::poi::PoiKind;
        use plank_ports::testing::{CollectingSink, MemoryStorage};
        use plank_ports::{ChunkGenerator, ChunkLoadResult, LevelId};

        use super::super::chunks::ChunkCtx;
        use crate::StorageTuning;

        struct Empty;
        impl ChunkGenerator for Empty {
            fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
                Chunk::empty(pos, dimension, 0)
            }
            fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
                0
            }
        }
        plank_mojang::testing::install_registries().expect("official server jar");

        let overworld = dimension_type("minecraft:overworld").unwrap();
        let mut chunks =
            ChunkManager::new(LevelId::OVERWORLD, overworld, 2, &StorageTuning::default());
        let storage = MemoryStorage::new(CollectingSink::new());
        chunks.add_player(1, ChunkPos::new(0, 0), 0);
        let ctx = ChunkCtx {
            storage: &storage,
            generator: &Empty,
            game_time: 0,
            entities: None,
        };
        chunks.tick(1, &ctx);
        let origin = ChunkPos::new(0, 0);
        chunks.on_loaded(
            origin,
            ChunkLoadResult::Loaded(Box::new(Chunk::empty(origin, overworld, 0))),
            1,
        );
        chunks.reconcile_poi(origin);

        // A bed head written through the level view reaches the POI index.
        let bed = BlockPos::new(3, -60, 4);
        let bed_state = plank_data::blocks::block_of_state(
            plank_data::blocks::default_state("minecraft:red_bed").unwrap(),
        )
        .unwrap()
        .state_with(&[("part", "head")])
        .unwrap();
        let mut changes = BlockChanges::default();
        let mut world = LevelBlocks::new(&mut chunks, &mut changes, 0, Vec::new());
        assert!(world.write_state(bed, bed_state).is_some());
        let villager = 7;
        let ticket = world
            .poi_manager()
            .expect("the level keeps a POI index")
            .take(
                |kind| kind == PoiKind::Home,
                |_, _| true,
                BlockPos::new(0, -60, 0),
                48,
                villager,
            );
        assert_eq!(ticket.map(|ticket| ticket.pos), Some(bed));

        // The next view shares the manager: the ticket is still taken.
        drop(world);
        let mut world = LevelBlocks::new(&mut chunks, &mut changes, 0, Vec::new());
        let manager = world.poi_manager().expect("poi");
        assert_eq!(manager.get_type(bed), Some(PoiKind::Home));
        assert_eq!(manager.free_tickets(bed), Some(0));
    }

    /// The cached game-rule snapshot equals a freshly built one after every kind of rule
    /// write: loading stored values, `/gamerule` through `set_game_rule`, the game rules
    /// screen through `apply_game_rule` (including an unchanged value), a direct write
    /// to the rule store, and a level switch, for every rule and both data versions.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one table-driven pass over every rule write path"
    )]
    fn cached_rules_match_fresh_after_every_rule_write() {
        use plank_data::game_rules::GameRuleValue;
        use plank_data::{GameVersion, game_data};
        use plank_ports::{GameRuleSetting, LevelId, SpawnPoint, WorldInfo};
        use plank_types::{BlockPos, Difficulty};

        use super::super::tests::levels::{state_with_levels, three_levels};
        use super::super::tests::state_with;
        use super::super::world_state::game_rules::RuleValue;

        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            game_data::with_version(version, || {
                plank_mojang::testing::install_registries().expect("official server jar");
                let info = WorldInfo::transient(
                    "world",
                    5,
                    SpawnPoint {
                        pos: BlockPos::new(0, -60, 0),
                        yaw: 0.0,
                        pitch: 0.0,
                        ..Default::default()
                    },
                    Difficulty::Easy,
                    false,
                );
                let mut stored_info = info.clone();
                stored_info.game_rules = vec![
                    ("random_tick_speed".to_owned(), GameRuleSetting::Int(9)),
                    ("minecraft:pvp".to_owned(), GameRuleSetting::Bool(false)),
                ];
                // Loading: a state built from stored values snapshots them at once.
                let (mut state, _storage, _channel) = state_with(2, |_| {}, stored_info);
                state.refresh_rules();
                assert_eq!(state.block_changes.context.rules, rules(state.game_rules()));
                let expected = rules(state.game_rules());
                assert_eq!(
                    state.level_blocks().context_ref().rules,
                    expected,
                    "loading, {version:?}"
                );
                // Every rule, both ways: through the command path and through a direct
                // write to the rule store.
                let table: Vec<(&'static str, RuleValue, RuleValue)> = state
                    .game_rules()
                    .iter()
                    .map(|(rule, value)| {
                        let other = match (rule.value, value) {
                            (GameRuleValue::Bool(_), RuleValue::Bool(on)) => RuleValue::Bool(!on),
                            (GameRuleValue::Int { min, max, .. }, RuleValue::Int(current)) => {
                                RuleValue::Int(if current < max { current + 1 } else { min })
                            }
                            _ => value,
                        };
                        (rule.name, value, other)
                    })
                    .collect();
                assert!(!table.is_empty(), "the rule table of {version:?}");
                for (name, original, other) in table {
                    state.set_game_rule(name, other).unwrap();
                    assert_eq!(
                        state.block_changes.context.rules,
                        rules(state.game_rules()),
                        "set_game_rule {name}, {version:?}"
                    );
                    let expected = rules(state.game_rules());
                    assert_eq!(
                        state.level_blocks().context_ref().rules,
                        expected,
                        "view after set_game_rule {name}, {version:?}"
                    );
                    state
                        .world
                        .level_state
                        .rules_mut()
                        .set(name, original)
                        .unwrap();
                    let expected = rules(state.game_rules());
                    assert_eq!(
                        state.level_blocks().context_ref().rules,
                        expected,
                        "direct store write {name}, {version:?}"
                    );
                    // The game rules screen path, including writing the value the
                    // rule already has (the screen re-applies side effects).
                    assert!(state.apply_game_rule(name, other), "apply {name}");
                    let expected = rules(state.game_rules());
                    assert_eq!(
                        state.level_blocks().context_ref().rules,
                        expected,
                        "apply_game_rule {name}, {version:?}"
                    );
                    assert!(state.apply_game_rule(name, other), "re-apply {name}");
                    let expected = rules(state.game_rules());
                    assert_eq!(
                        state.level_blocks().context_ref().rules,
                        expected,
                        "apply_game_rule unchanged {name}, {version:?}"
                    );
                    state.set_game_rule(name, original).unwrap();
                }
                // A level switch (the level state and the snapshot move together) keeps
                // the snapshot equal to a fresh build.
                let (mut state, _storage, _channel) =
                    state_with_levels(three_levels(), &[LevelId::NETHER]);
                state
                    .set_game_rule("random_tick_speed", RuleValue::Int(11))
                    .unwrap();
                assert!(state.enter_level(LevelId::NETHER));
                let expected = rules(state.game_rules());
                assert_eq!(
                    state.level_blocks().context_ref().rules,
                    expected,
                    "after entering the nether, {version:?}"
                );
                state.set_game_rule("pvp", RuleValue::Bool(false)).unwrap();
                assert!(state.enter_level(LevelId::OVERWORLD));
                let expected = rules(state.game_rules());
                assert_eq!(
                    state.level_blocks().context_ref().rules,
                    expected,
                    "after returning to the overworld, {version:?}"
                );
            });
        }
    }
}
