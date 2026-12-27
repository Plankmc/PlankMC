//! Configured features placed into the live world (M12): the adapter of the game's
//! [`FeaturePlacer`] port, used for trees grown from saplings and for bone meal.
//!
//! Vanilla places these features straight into the `ServerLevel`, and Paper captures the
//! writes (`captureTreeGeneration`). Here a feature runs over a snapshot of the 3×3 loaded
//! chunks around its origin, with the states the capture recorded so far on top, through a
//! [`FeatureLevel`] in live mode:
//!
//! * every accepted write is logged with its flags and then replayed, in order, into the
//!   world it was given ([`BlockWorld::set_block`]), so the game's capture records it as
//!   Paper's does;
//! * writes create no block entities: the capture keeps them out of the world, so a tree's
//!   beehive decorator finds no hive to fill (the capture's replay adds the bees);
//! * ticks the tree's shape updates schedule go to the world directly;
//! * entities a feature adds (an end spike's crystal) join the world between the writes
//!   made before and after them;
//! * a feature that reads the world seed (`end_spike`, geodes) reads the level's;
//! * the feature draws from the caller's random (the level random for bone meal, the random
//!   of random ticks for a sapling's tick), taken from the world and stored back afterwards;
//!   `level.getRandom()` is the level random, except under bone meal, where the feature
//!   random already is that random: there the few region draws (the pale moss carpet's
//!   topper sides) come from a separate stream seeded from the origin and the game time.
//!
//! Writes outside the 3×3 chunks are refused (`false`), as a `WorldGenRegion` would; every
//! feature gameplay grows stays well inside 16 blocks of its origin.

use std::collections::HashMap;
use std::sync::Mutex;

use plank_data::dimension::dimension_type;
use plank_game::entity::item::uuid_tag;
use plank_game::entity::nbt::Decoded;
use plank_game::entity::{EntityKind, add_fresh_entity};
use plank_game::environment::biome_zoom::noise_biome;
use plank_game::util::uuid::insecure_uuid;
use plank_game::world::BlockWorld;
use plank_game::world::end_spikes::{END_SPIKE_Y, EndSpike};
use plank_game::world::features::{FeaturePlacer, FeatureRandom};
use plank_game::world::flags::{UPDATE_LIMIT, UpdateFlags};
use plank_game::world::ticks::{TickKind, TickPriority, schedule_tick};
use plank_nbt::Compound;
use plank_ports::PlaceLevel;
use plank_types::{BlockPos, ChunkPos};
use plank_world::{Chunk, SavedTick};
use serde_json::Value;

use crate::feature::decorate::{biome_lists, biome_name};
use crate::feature::end::place_spike;
use crate::feature::level::{FeatureLevel, ProtoChunk};
use crate::feature::provider::HeightContext;
use crate::feature::{FeatureCompiler, FeatureContext, FeatureError, FeatureSet};
use crate::random::{Random, positional_seed};
use rustc_hash::FxHashMap;

/// `#minecraft:can_spawn_from_bone_meal` (`worldgen/feature` tags of the 26.3 data).
pub const CAN_SPAWN_FROM_BONE_MEAL: &[&str] = &[
    "minecraft:flower_default",
    "minecraft:flower_flower_forest",
    "minecraft:flower_swamp",
    "minecraft:flower_plain",
    "minecraft:flower_meadow",
    "minecraft:flower_cherry",
    "minecraft:wildflower",
    "minecraft:flower_pale_garden",
];

/// The [`FeaturePlacer`] over the built-in 26.3 features; see the module documentation.
pub struct LiveFeatures {
    features: FeatureSet,
    bone_meal: Mutex<HashMap<u32, Vec<String>>>,
}

impl std::fmt::Debug for LiveFeatures {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LiveFeatures")
            .field("configured", &self.features.configured_len())
            .finish_non_exhaustive()
    }
}

impl LiveFeatures {
    /// Compiles the built-in configured and placed features.
    ///
    /// # Errors
    ///
    /// When the built-in feature data does not compile.
    pub fn new() -> Result<Self, FeatureError> {
        Ok(Self {
            features: FeatureCompiler::overworld()?,
            bone_meal: Mutex::new(HashMap::new()),
        })
    }

    /// [`LiveFeatures::new`] behind the game's port, for the composition root.
    ///
    /// # Errors
    ///
    /// When the built-in feature data does not compile.
    pub fn shared() -> Result<std::sync::Arc<dyn FeaturePlacer>, FeatureError> {
        Ok(std::sync::Arc::new(Self::new()?))
    }

    /// Runs `place` over a live snapshot around `origin` and replays its writes into `world`.
    fn run(
        world: &mut dyn BlockWorld,
        origin: BlockPos,
        mut random: FeatureRandom<'_>,
        place: impl FnOnce(&mut FeatureContext<'_, '_>, &mut Random) -> bool,
    ) -> bool {
        let level_random = world.context().random.clone();
        let (mut feature_random, mut region_random) = match &random {
            FeatureRandom::Level => {
                let seed = positional_seed(origin.x, origin.y, origin.z) ^ world.game_time();
                (Random::from_level(level_random), Random::legacy(seed))
            }
            FeatureRandom::Tick(tick) => (
                Random::from_tick((**tick).clone()),
                Random::from_level(level_random),
            ),
        };
        let heights = HeightContext {
            min_y: world.min_y(),
            height: world.height(),
            sea_level: world.context_ref().environment.sea_level,
        };
        let zoom_seed = world.context_ref().environment.biome_zoom_seed;
        let world_seed = world.context_ref().environment.world_seed;
        let mut chunks = snapshot(world.as_dyn(), origin.chunk());
        let mut writes = Vec::new();
        let (placed, entities) = {
            let view = world.as_dyn();
            let fallback = |x: i32, y: i32, z: i32| noise_biome(view, x, y, z);
            // The live level's own facts (one source with the generation regions').
            let environment = view.context_ref().environment;
            let facts = plank_ports::GenerationFacts {
                difficulty: environment.difficulty,
                day_time: environment.day_time,
                game_time: view.game_time(),
                moon_brightness: environment.moon_brightness,
            };
            let mut level =
                FeatureLevel::new(&mut chunks, origin.chunk(), 0, heights.sea_level, &fallback)
                    .with_facts(facts)
                    .with_world_seed(world_seed)
                    .live(&mut writes, zoom_seed, region_random.clone());
            let mut context = FeatureContext {
                level: &mut level,
                heights,
            };
            let placed = place(&mut context, &mut feature_random);
            region_random = level.region_random().clone();
            (placed, level.take_live_entities())
        };
        match &mut random {
            FeatureRandom::Level => {
                if let Some(level) = feature_random.into_level() {
                    world.context().random = level;
                }
            }
            FeatureRandom::Tick(tick) => {
                if let Some(state) = feature_random.into_tick() {
                    **tick = state;
                }
                if let Some(level) = region_random.into_level() {
                    world.context().random = level;
                }
            }
        }
        replay(world, writes, entities);
        for proto in chunks.into_values() {
            for tick in proto.block_ticks {
                schedule(world, TickKind::Block, &tick);
            }
            for tick in proto.fluid_ticks {
                schedule(world, TickKind::Fluid, &tick);
            }
        }
        placed
    }
}

/// Replays a feature's writes into the live world, with each entity at its place among them.
fn replay(
    world: &mut dyn BlockWorld,
    writes: Vec<(BlockPos, u16, u32)>,
    entities: Vec<(usize, Compound)>,
) {
    let mut entities = entities.into_iter().peekable();
    for (index, (pos, state, flags)) in writes.into_iter().enumerate() {
        while let Some((_, entity)) = entities.next_if(|(before, _)| *before <= index) {
            add_saved_entity(world, &entity);
        }
        world.set_block(pos, state, UpdateFlags(flags), UPDATE_LIMIT);
    }
    for (_, entity) in entities {
        add_saved_entity(world, &entity);
    }
}

/// `addFreshEntity` of an entity a feature made, from its saved form.
fn add_saved_entity(world: &mut dyn BlockWorld, saved: &Compound) {
    let Decoded::Record(record) =
        plank_game::entity::nbt::decode_with(saved, &mut world.context().entity_random)
    else {
        return;
    };
    let mut entity = *record;
    if entity.base.uuid == 0 {
        entity.base.uuid = insecure_uuid(&mut world.context().entity_random);
        // A static record keeps its compound as its disk form.
        if let EntityKind::Static(stored) = &mut entity.kind {
            stored.raw.insert("UUID", uuid_tag(entity.base.uuid));
        }
    }
    entity.base.id = world.context().entity_ids.next();
    add_fresh_entity(world, entity);
}

/// Schedules a tick a feature's shape updates asked for in the live world.
fn schedule(world: &mut dyn BlockWorld, kind: TickKind, tick: &SavedTick) {
    let priority = match tick.priority {
        ..=-3 => TickPriority::ExtremelyHigh,
        -2 => TickPriority::VeryHigh,
        -1 => TickPriority::High,
        0 => TickPriority::Normal,
        1 => TickPriority::Low,
        2 => TickPriority::VeryLow,
        _ => TickPriority::ExtremelyLow,
    };
    schedule_tick(world, kind, tick.pos, tick.kind, tick.delay, priority);
}

/// The 3×3 chunks around `center` as proto chunks: the loaded ones copied (an unloaded one
/// empty), with the states the tree capture recorded on top.
fn snapshot(world: &dyn BlockWorld, center: ChunkPos) -> FxHashMap<ChunkPos, ProtoChunk> {
    let mut chunks = FxHashMap::default();
    for dx in -1..=1 {
        for dz in -1..=1 {
            let pos = ChunkPos::new(center.x + dx, center.z + dz);
            let chunk = world.chunk_at(pos).cloned().or_else(|| {
                dimension_type("minecraft:overworld")
                    .map(|dimension| Chunk::empty(pos, dimension, 0))
            });
            if let Some(chunk) = chunk {
                let mut proto = ProtoChunk::new(chunk);
                proto.decorated = true;
                chunks.insert(pos, proto);
            }
        }
    }
    for (pos, state) in world.captured_states() {
        if let Some(proto) = chunks.get_mut(&pos.chunk()) {
            let (x, z) = (
                usize::try_from(pos.x & 15).unwrap_or(0),
                usize::try_from(pos.z & 15).unwrap_or(0),
            );
            proto.chunk.set_block(x, pos.y, z, state);
        }
    }
    chunks
}

impl FeaturePlacer for LiveFeatures {
    fn place_configured(
        &self,
        world: &mut dyn BlockWorld,
        id: &str,
        origin: BlockPos,
        random: FeatureRandom<'_>,
    ) -> bool {
        let Some(feature) = self.features.configured(id) else {
            return false;
        };
        Self::run(world, origin, random, |context, random| {
            feature.place(context, random, origin)
        })
    }

    fn place_placed(
        &self,
        world: &mut dyn BlockWorld,
        id: &str,
        origin: BlockPos,
        random: FeatureRandom<'_>,
    ) -> bool {
        let Some(feature) = self.features.placed(id) else {
            return false;
        };
        Self::run(world, origin, random, |context, random| {
            feature.place(context, random, origin)
        })
    }

    fn place_end_spike(
        &self,
        world: &mut dyn BlockWorld,
        spike: EndSpike,
        invulnerable: bool,
        beam_target: Option<BlockPos>,
        random: FeatureRandom<'_>,
    ) -> bool {
        let origin = BlockPos::new(spike.center_x, END_SPIKE_Y, spike.center_z);
        Self::run(world, origin, random, |context, random| {
            place_spike(context.level, random, &spike, invulnerable, beam_target);
            true
        })
    }

    fn bone_meal_features(&self, biome: u32) -> Vec<String> {
        let mut cache = self
            .bone_meal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache
            .entry(biome)
            .or_insert_with(|| bone_meal_features(biome))
            .clone()
    }
}

/// `BiomeGenerationSettings.getBoneMealFeatures` of `biome` from the extracted data.
fn bone_meal_features(biome: u32) -> Vec<String> {
    let Some(lists) = biome_name(biome).and_then(|name| biome_lists(&name).ok()) else {
        return Vec::new();
    };
    let mut features = Vec::new();
    for id in lists.iter().flatten() {
        placed_features(&Value::String(id.clone()), &mut features);
    }
    features.retain(|id| CAN_SPAWN_FROM_BONE_MEAL.contains(&id.as_str()));
    features
}

/// `PlacedFeature.getFeatures` of a placed feature (an id or an inline object): its named
/// configured feature, then that feature's nested ones.
fn placed_features(placed: &Value, out: &mut Vec<String>) {
    let resolved;
    let placed = match placed {
        Value::String(id) => {
            let Some(parsed) = plank_data::worldgen::placed_feature(id)
                .and_then(|source| serde_json::from_str::<Value>(source).ok())
            else {
                return;
            };
            resolved = parsed;
            &resolved
        }
        other => other,
    };
    match placed.get("feature") {
        Some(Value::String(id)) => {
            out.push(id.clone());
            if let Some(configured) = plank_data::worldgen::feature(id)
                .and_then(|source| serde_json::from_str::<Value>(source).ok())
            {
                sub_features(&configured, out);
            }
        }
        Some(inline @ Value::Object(_)) => sub_features(inline, out),
        _ => {}
    }
}

/// `getSubFeatures` of a configured feature: the placed features of the selectors.
fn sub_features(configured: &Value, out: &mut Vec<String>) {
    let kind = configured.get("type").and_then(Value::as_str).unwrap_or("");
    let list = |value: Option<&Value>, out: &mut Vec<String>| match value {
        Some(Value::Array(entries)) => {
            for entry in entries {
                placed_features(entry, out);
            }
        }
        Some(entry) => placed_features(entry, out),
        None => {}
    };
    match kind {
        "minecraft:random_selector" => {
            if let Some(Value::Array(entries)) = configured.get("features") {
                for entry in entries {
                    list(entry.get("feature"), out);
                }
            }
            list(configured.get("default"), out);
        }
        "minecraft:simple_random_selector" | "minecraft:overlay" | "minecraft:sequence" => {
            list(configured.get("features"), out);
        }
        "minecraft:random_boolean_selector" => {
            list(configured.get("feature_true"), out);
            list(configured.get("feature_false"), out);
        }
        "minecraft:weighted_random_selector" => {
            if let Some(Value::Array(entries)) = configured.get("features") {
                for entry in entries {
                    list(entry.get("data"), out);
                }
            }
        }
        _ => {}
    }
}

/// Runs `f` over a [`FeatureLevel`] built from a 3×3 snapshot of `level` around `center`
/// (a command's `/place`), then replays its writes, block entities, entities and ticks into
/// `level`. The writes are recorded with their flags while the proto chunks keep their block
/// entities ([`FeatureLevel::recording`]); only block entities that changed are written back.
/// `random` is the decoration random (vanilla's `level.getRandom()`).
pub(crate) fn run_place<R>(
    level: &mut dyn PlaceLevel,
    center: ChunkPos,
    seed: i64,
    random: &mut Random,
    f: impl FnOnce(&mut FeatureLevel<'_>, &mut Random) -> R,
) -> R {
    run_place_area(
        level,
        center,
        ChunkPos::new(center.x - 1, center.z - 1),
        ChunkPos::new(center.x + 1, center.z + 1),
        seed,
        random,
        f,
    )
}

/// [`run_place`] over the chunk rectangle `min..=max` instead of a 3×3 neighbourhood: a
/// template placement writes straight to the level, so every chunk the template covers
/// (plus one chunk of margin for the reads around its edge) is snapshotted and writable.
pub(crate) fn run_place_area<R>(
    level: &mut dyn PlaceLevel,
    center: ChunkPos,
    min: ChunkPos,
    max: ChunkPos,
    seed: i64,
    random: &mut Random,
    f: impl FnOnce(&mut FeatureLevel<'_>, &mut Random) -> R,
) -> R {
    let heights = HeightContext {
        min_y: level.min_y(),
        height: level.height(),
        sea_level: level.sea_level(),
    };
    let zoom_seed = level.biome_zoom_seed();
    let mut originals = FxHashMap::default();
    let mut chunks = FxHashMap::default();
    for chunk_x in min.x..=max.x {
        for chunk_z in min.z..=max.z {
            let pos = ChunkPos::new(chunk_x, chunk_z);
            let Some(chunk) = level.chunk(pos) else {
                continue;
            };
            originals.insert(pos, chunk.block_entities().clone());
            let mut proto = ProtoChunk::new(chunk);
            proto.decorated = true;
            chunks.insert(pos, proto);
        }
    }
    let mut writes = Vec::new();
    let result = {
        let fallback = |_: i32, _: i32, _: i32| crate::plains_biome_id();
        let mut feature_level =
            FeatureLevel::new(&mut chunks, center, seed, heights.sea_level, &fallback)
                .with_dimensions(heights.min_y, heights.height)
                .with_write_area(min, max)
                .recording(&mut writes, zoom_seed, random.clone());
        f(&mut feature_level, random)
    };
    for (pos, state, flags) in writes {
        level.set_block(pos, state, flags);
    }
    for (chunk_pos, proto) in chunks {
        let origin = BlockPos::new(
            chunk_pos.x.saturating_mul(16),
            0,
            chunk_pos.z.saturating_mul(16),
        );
        let original = originals.get(&chunk_pos);
        for (local, entity) in proto.chunk.block_entities().live() {
            if original.and_then(|chunk| chunk.get(*local)) == Some(entity) {
                continue;
            }
            let pos = BlockPos::new(
                origin.x + i32::from(local.x),
                local.y,
                origin.z + i32::from(local.z),
            );
            level.set_block_entity(pos, entity.nbt.clone());
        }
        for entity in proto.entities {
            level.add_entity(entity);
        }
        for tick in proto.block_ticks {
            level.schedule_block_tick(tick.pos, tick.kind, tick.delay);
        }
        for tick in proto.fluid_ticks {
            level.schedule_fluid_tick(tick.pos, tick.kind, tick.delay);
        }
    }
    result
}
