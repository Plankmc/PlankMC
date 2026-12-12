//! The creature pass of a newly generated chunk (vanilla `ChunkGenerator.spawnOriginalMobs`
//! and `NaturalSpawner.spawnMobsForChunkGeneration`, M11b design D8 and D9).
//!
//! Vanilla runs it once per generated chunk, at the `SPAWN` status: after the light and before
//! the chunk is full, never for a chunk loaded from disk. Plank runs it when a newly generated
//! chunk is first lit (the animal spawn rule reads the light), on the live level, before the
//! chunk ticks. Only noise generators whose settings allow mob generation have a pass.
//!
//! Two randoms take part, as in vanilla:
//!
//! * the **generation random**, a legacy source with the chunk's decoration seed
//!   (`setDecorationSeed(world seed, min x, min z)`): the probability loop, the entry, the pack
//!   size, the start column, every yaw and every move;
//! * the **region random** (`WorldGenRegion.getRandom`, the settings' positional
//!   `minecraft:worldgen_region_random` at the chunk's corner): the type spawn rules and
//!   `finalizeSpawn`. The level's own random is untouched.
//!
//! The pass handles `CREATURE` only and runs while the generation random's next float is below
//! the biome's creature probability. Each round picks one weighted entry of the biome at the
//! chunk's corner (top of the level), samples its pack size and a start column, then gives every
//! member up to four attempts. An attempt takes the column's top position (heightmap, placement
//! adjustment); when the placement accepts it, the mob stands at the column's corner clamped one
//! width inside the chunk. If its spawn box collides with blocks or the type's spawn rule fails,
//! the attempt ends without moving (the next attempts retry the same column); otherwise the mob
//! is created, turned by a yaw draw, and spawns when its own rule and the region's obstruction
//! check (no liquid; a generation region sees no entities) pass: `finalizeSpawn(CHUNK_GEN)`
//! with the region's local difficulty (never inhabited), then the `entity.spawn` hook and the
//! level. Whatever the outcome, the column then moves by two differences of `nextInt(5)`, and
//! a move that leaves the chunk redraws around the start column until it is back inside.
//!
//! Kinds Plank does not simulate yet keep every generation-random draw: their spawn rule is
//! checked (taken to pass for kinds without a typed species) and, once the yaw is drawn, the
//! member counts as spawned, but nothing is created and the region random draws nothing for
//! them (a known difference).

use plank_data::entities::MobCategory;
use plank_data::shapes::Aabb;
use plank_game::entity::EntityKind;
use plank_game::entity::mob::natural::SpawnEntry;
use plank_game::entity::mob::{placement, spawn, spawn_data, species::Species};
use plank_game::entity::physics::collide::no_collision;
use plank_game::entity::physics::shapes::CollisionContext;
use plank_game::environment::biome_zoom::biome_at;
use plank_game::hooks::SpawnReason;
use plank_game::loot::random::{LegacyRandom, RandomSource, Seed128, Xoroshiro};
use plank_game::world::BlockWorld;
use plank_game::world::difficulty::DifficultyInstance;
use plank_ports::RegionRandomSeed;
use plank_types::{BlockPos, ChunkPos, Vec3};

/// One member the pass placed, in order: its type, position and yaw, and whether it entered
/// the level (`false` for kinds Plank does not simulate yet and cancelled spawns).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GeneratedSpawn {
    /// The `minecraft:entity_type` registry id.
    pub type_id: i32,
    /// The position.
    pub pos: Vec3,
    /// The yaw (`nextFloat × 360`, not wrapped).
    pub yaw: f32,
    /// The mob was added to the level.
    pub added: bool,
}

/// The generation random of `chunk`: a legacy source with the decoration seed of the world
/// seed `seed` at the chunk's corner (`WorldgenRandom.setDecorationSeed`).
pub(crate) fn decoration_random(seed: i64, chunk: ChunkPos) -> LegacyRandom {
    LegacyRandom::new(decoration_seed(seed, chunk))
}

/// The decoration seed of `chunk` in a world with `seed` (`WorldgenRandom.setDecorationSeed`):
/// a positional value, the same for every run and different for every chunk.
pub(crate) fn decoration_seed(seed: i64, chunk: ChunkPos) -> i64 {
    let mut random = LegacyRandom::new(seed);
    let x_scale = random.next_long() | 1;
    let z_scale = random.next_long() | 1;
    i64::from(chunk.min_block_x())
        .wrapping_mul(x_scale)
        .wrapping_add(i64::from(chunk.min_block_z()).wrapping_mul(z_scale))
        ^ seed
}

/// Runs the creature pass of the newly generated `chunk` of a world with seed `seed`, with
/// the region random `region` (see the module documentation).
pub(in crate::game) fn spawn_new_chunk(
    world: &mut dyn BlockWorld,
    chunk: ChunkPos,
    seed: i64,
    region: RegionRandomSeed,
) -> Vec<GeneratedSpawn> {
    let mut generation = decoration_random(seed, chunk);
    match region {
        RegionRandomSeed::Xoroshiro { lo, hi } => {
            let mut level = Xoroshiro::from_seed128(Seed128 { lo, hi });
            spawn_creatures(world, chunk, &mut generation, &mut level)
        }
        RegionRandomSeed::Legacy(seed) => {
            let mut level = LegacyRandom::new(seed);
            spawn_creatures(world, chunk, &mut generation, &mut level)
        }
    }
}

/// `NaturalSpawner.spawnMobsForChunkGeneration` of `chunk`: `generation` is the generation
/// random, `level` the region random.
pub(crate) fn spawn_creatures(
    world: &mut dyn BlockWorld,
    chunk: ChunkPos,
    generation: &mut LegacyRandom,
    level: &mut dyn RandomSource,
) -> Vec<GeneratedSpawn> {
    let mut placed = Vec::new();
    if !world.context_ref().rules.spawn_mobs {
        return placed;
    }
    let (xo, zo) = (chunk.min_block_x(), chunk.min_block_z());
    let source = BlockPos::new(xo, world.min_y() + world.height() - 1, zo);
    let biome = biome_at(world, source);
    let entries = spawn_data::biome_spawns(biome, MobCategory::Creature);
    if entries.is_empty() {
        return placed;
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the biome attribute is a float in vanilla"
    )]
    let probability = spawn_data::creature_spawn_probability(biome) as f32;
    while generation.next_float() < probability {
        let Some(entry) = select_entry(entries, generation) else {
            continue;
        };
        let count = generation.next_int_between(entry.min_count, entry.max_count);
        let mut group = spawn::SpawnGroupData::default();
        let start_x = xo + generation.next_int_bounded(16);
        let start_z = zo + generation.next_int_bounded(16);
        let (mut x, mut z) = (start_x, start_z);
        for _ in 0..count {
            let mut success = false;
            let mut attempts = 0;
            while !success && attempts < 4 {
                attempts += 1;
                match attempt(world, chunk, entry, (x, z), generation, level, &mut group) {
                    Attempt::Stay => continue,
                    Attempt::Failed => {}
                    Attempt::Placed(spawned) => {
                        placed.push(spawned);
                        success = true;
                    }
                }
                x += generation.next_int_bounded(5) - generation.next_int_bounded(5);
                z += generation.next_int_bounded(5) - generation.next_int_bounded(5);
                while x < xo || x >= xo + 16 || z < zo || z >= zo + 16 {
                    x = start_x + generation.next_int_bounded(5) - generation.next_int_bounded(5);
                    z = start_z + generation.next_int_bounded(5) - generation.next_int_bounded(5);
                }
            }
        }
    }
    placed
}

/// How one attempt ended.
enum Attempt {
    /// The spawn box collided or the type's spawn rule failed: no move follows.
    Stay,
    /// The position was refused or the mob's own checks failed.
    Failed,
    /// A member was placed (added or not).
    Placed(GeneratedSpawn),
}

/// One attempt of `entry` at column `(x, z)`.
fn attempt(
    world: &mut dyn BlockWorld,
    chunk: ChunkPos,
    entry: SpawnEntry,
    (x, z): (i32, i32),
    generation: &mut LegacyRandom,
    level: &mut dyn RandomSource,
    group: &mut spawn::SpawnGroupData,
) -> Attempt {
    let kind = entry.type_id;
    let Some(info) = plank_game::entity::types::info(kind) else {
        return Attempt::Failed;
    };
    let placement = placement::placement_for(kind);
    let top = placement::top_position(world, kind, placement, x, z);
    if !placement::check_position(world, kind, placement, top) {
        return Attempt::Failed;
    }
    let width = f64::from(info.width);
    let (xo, zo) = (
        f64::from(chunk.min_block_x()),
        f64::from(chunk.min_block_z()),
    );
    let fx = clamp(f64::from(x), xo + width, xo + 16.0 - width);
    let fz = clamp(f64::from(z), zo + width, zo + 16.0 - width);
    let y = f64::from(top.y);
    let fits = plank_game::entity::types::spawn_aabb(kind, fx, y, fz)
        .is_some_and(|aabb| no_collision(world, &aabb, &CollisionContext::empty()));
    if !fits {
        return Attempt::Stay;
    }
    let species = Species::for_type(kind);
    let simulated = species.has_runtime_codec();
    let rule_pos = BlockPos::new(floor(fx), top.y, floor(fz));
    // A typed species has its spawn rule even before its codec; an unimplemented M11d kind
    // keeps the pre-seam generic path (see placement::has_type_rule).
    if placement::has_type_rule(&species)
        && !placement::check_type_rule(world, kind, SpawnReason::ChunkGen, rule_pos, level)
    {
        return Attempt::Stay;
    }
    let at = Vec3::new(fx, y, fz);
    if !simulated {
        let yaw = generation.next_float() * 360.0;
        return Attempt::Placed(GeneratedSpawn {
            type_id: kind,
            pos: at,
            yaw,
            added: false,
        });
    }
    let mut entity = spawn::create(world, kind, at);
    let yaw = generation.next_float() * 360.0;
    entity.base.yaw = yaw;
    entity.base.old_yaw = yaw;
    entity.base.pitch = 0.0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = yaw;
        mob.mob.body.body_yaw = yaw;
    }
    if !placement::check_mob_rule(world, &entity, SpawnReason::ChunkGen, level)
        || contains_liquid(world, &entity.base.bounding_box())
    {
        return Attempt::Failed;
    }
    let environment = world.context_ref().environment;
    let difficulty = DifficultyInstance::new(
        environment.difficulty,
        environment.day_time,
        0,
        environment.moon_brightness,
    );
    spawn::finalize_with_random(
        world,
        &mut entity,
        SpawnReason::ChunkGen,
        group,
        difficulty,
        level,
    );
    let added = spawn::add_mob(world, entity, SpawnReason::ChunkGen).is_some();
    Attempt::Placed(GeneratedSpawn {
        type_id: kind,
        pos: at,
        yaw,
        added,
    })
}

/// `WeightedList.getRandom`: `None` (and no draw) for a list without weight.
fn select_entry(entries: &[SpawnEntry], random: &mut LegacyRandom) -> Option<SpawnEntry> {
    let total = entries
        .iter()
        .fold(0_i32, |sum, entry| sum.saturating_add(entry.weight.max(0)));
    if total <= 0 {
        return None;
    }
    let mut pick = random.next_int_bounded(total);
    entries.iter().copied().find(|entry| {
        pick -= entry.weight.max(0);
        pick < 0
    })
}

/// `Mth.clamp(double, double, double)`.
fn clamp(value: f64, min: f64, max: f64) -> f64 {
    if value < min { min } else { value.min(max) }
}

/// `Mth.floor` of a block coordinate.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the coordinate lies inside the chunk"
)]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

/// `Level.containsAnyLiquid(box)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "block coordinates of a mob's box"
)]
fn contains_liquid(world: &dyn BlockWorld, aabb: &Aabb) -> bool {
    for x in aabb[0].floor() as i32..aabb[3].ceil() as i32 {
        for y in aabb[1].floor() as i32..aabb[4].ceil() as i32 {
            for z in aabb[2].floor() as i32..aabb[5].ceil() as i32 {
                let state = world.state(BlockPos::new(x, y, z));
                if !plank_game::fluids::state::fluid_state(state).is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

mod region;
pub use region::PregenLevel;
pub(crate) use region::pregenerated_creatures;

#[cfg(test)]
mod tests;
