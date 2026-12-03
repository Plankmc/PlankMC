//! Shared natural-spawning seams (M11b design §4).
//!
//! The package implementations fill these neutral records and entry points. Keeping the
//! scheduler-facing shapes here prevents the application from owning mob rules.

use plank_data::entities::MobCategory;
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::placement;
use super::spawn::{self, SpawnGroupData};
use super::spawn_data::PotentialCalculator;
use crate::hooks::{PreEntitySpawn, PreSpawnDecision, SpawnReason};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::BlockWorld;

/// The application-owned nearby-player index as the domain sees it.
pub trait NearbyPlayerAccess {
    /// Sorted player indices whose tick view owns `chunk`.
    fn owners(&self, chunk: ChunkPos) -> &[usize];
    /// Remaining per-player capacity for `category` in `chunk`.
    fn allowance(&self, chunk: ChunkPos, category: MobCategory) -> i32;
    /// Counts one existing mob against one owner during the cycle's single store pass.
    fn record_existing(&self, owner: usize, category: MobCategory);
    /// Records a successful spawn for every owner of `chunk`.
    fn record_spawn(&mut self, chunk: ChunkPos, category: MobCategory);
    /// Records a cancelled or aborted attempt for every owner of `chunk`.
    fn record_backoff(&mut self, chunk: ChunkPos, category: MobCategory);
}

/// One weighted biome or structure spawn-list entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpawnEntry {
    /// The `minecraft:entity_type` registry id.
    pub type_id: i32,
    /// The selection weight.
    pub weight: i32,
    /// Minimum pack size.
    pub min_count: i32,
    /// Maximum pack size.
    pub max_count: i32,
}

/// The counts returned by one category/chunk attempt.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpawnOutcome {
    /// Mobs successfully added.
    pub spawned: i32,
    /// Candidates cancelled by a pre-spawn or add hook.
    pub cancelled: i32,
    /// Candidate attempts made.
    pub attempted: i32,
}

/// Counts and spawn-cost charge shared by every chunk of one spawn cycle.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpawnState {
    /// Existing mobs per category at the start of the cycle.
    pub category_counts: [i32; 8],
    potential: PotentialCalculator,
}

impl SpawnState {
    /// Builds one cycle's state. Package NP replaces this neutral body with the single store
    /// aggregation required by the design.
    pub fn build(
        world: &mut dyn BlockWorld,
        _spawnable_chunks: &[ChunkPos],
        nearby: &dyn NearbyPlayerAccess,
    ) -> Self {
        let existing: Vec<_> = world
            .context_ref()
            .entities
            .iter()
            .filter_map(|entity| {
                let info = crate::entity::types::info(entity.base.type_id)?;
                if matches!(info.category, MobCategory::Misc | MobCategory::Unset) {
                    return None;
                }
                if matches!(
                    &entity.kind,
                    crate::entity::EntityKind::Mob(mob) if mob.mob.persistence_required
                ) {
                    return None;
                }
                Some((entity.base.block_pos(), entity.base.type_id, info.category))
            })
            .collect();
        let mut state = Self::default();
        for (pos, type_id, category) in existing {
            let Some(index) = category_index(category) else {
                continue;
            };
            state.category_counts[index] = state.category_counts[index].saturating_add(1);
            let chunk = ChunkPos::new(pos.x >> 4, pos.z >> 4);
            for &owner in nearby.owners(chunk) {
                nearby.record_existing(owner, category);
            }
            let biome = crate::environment::biome_zoom::biome_at(world, pos);
            if let Some(cost) = super::spawn_data::biome_spawn_cost(biome, type_id) {
                state.potential.add(pos, cost.charge);
            }
        }
        state
    }
}

fn category_index(category: MobCategory) -> Option<usize> {
    use MobCategory as C;
    match category {
        C::Monster => Some(0),
        C::Creature => Some(1),
        C::Ambient => Some(2),
        C::Axolotls => Some(3),
        C::UndergroundWaterCreature => Some(4),
        C::WaterCreature => Some(5),
        C::WaterAmbient => Some(6),
        C::Misc => Some(7),
        C::Unset => None,
    }
}

/// Runs one category's pack attempts for one chunk.
#[allow(
    clippy::too_many_arguments,
    reason = "the seam keeps every spawn input explicit"
)]
pub fn spawn_category_for_chunk(
    world: &mut dyn BlockWorld,
    chunk: ChunkPos,
    category: MobCategory,
    state: &mut SpawnState,
    nearby: &mut dyn NearbyPlayerAccess,
    level_spawn: BlockPos,
) -> SpawnOutcome {
    if nearby.allowance(chunk, category) <= 0 {
        return SpawnOutcome::default();
    }
    let mut random = world.context_ref().random.clone();
    let x = chunk.x.saturating_mul(16) + random.next_int_bounded(16);
    let z = chunk.z.saturating_mul(16) + random.next_int_bounded(16);
    let top = world_surface(world, x, z).saturating_add(1);
    let y = random.next_int_between(world.min_y(), top);
    let start = BlockPos::new(x, y, z);
    if crate::redstone::signal::is_conductor(world, world.state(start), start) {
        world.context().random = random;
        return SpawnOutcome::default();
    }
    let outcome = spawn_packs_for_entries(
        world,
        start,
        category,
        None,
        state,
        nearby,
        level_spawn,
        &mut random,
    );
    world.context().random = random;
    outcome
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the exact pack loop keeps its inputs, checks and random order together"
)]
fn spawn_packs_for_entries(
    world: &mut dyn BlockWorld,
    start: BlockPos,
    category: MobCategory,
    entries: Option<&[SpawnEntry]>,
    state: &mut SpawnState,
    nearby: &mut dyn NearbyPlayerAccess,
    level_spawn: BlockPos,
    random: &mut LegacyRandom,
) -> SpawnOutcome {
    let mut outcome = SpawnOutcome::default();
    if entries.is_some_and(<[SpawnEntry]>::is_empty) {
        return outcome;
    }
    let mut x = start.x;
    let mut z = start.z;
    for _ in 0..3 {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "ceil of a float in [0, 4) is an integer in 0..=4"
        )]
        let attempts = (random.next_float() * 4.0).ceil() as i32;
        let mut selected = None;
        let mut group = SpawnGroupData::default();
        let mut group_size = 0;
        let mut left = attempts;
        while left > 0 {
            left -= 1;
            x += random.next_int_bounded(6) - random.next_int_bounded(6);
            z += random.next_int_bounded(6) - random.next_int_bounded(6);
            let candidate = BlockPos::new(x, start.y, z);
            let at = Vec3::new(f64::from(x) + 0.5, f64::from(start.y), f64::from(z) + 0.5);
            if !far_from_players(world, at) || !far_from_level_spawn(candidate, level_spawn) {
                continue;
            }
            outcome.attempted = outcome.attempted.saturating_add(1);
            let entry = if let Some(entry) = selected {
                entry
            } else {
                let Some(entry) = random_spawn_entry(world, candidate, category, entries, random)
                else {
                    break;
                };
                left = random
                    .next_int_between(entry.min_count, entry.max_count)
                    .saturating_sub(1);
                selected = Some(entry);
                entry
            };
            if !super::species::Species::for_type(entry.type_id).has_runtime_codec() {
                break;
            }
            let candidate_chunk = ChunkPos::new(candidate.x >> 4, candidate.z >> 4);
            let allowed_before = nearby.allowance(candidate_chunk, category);
            if allowed_before <= 0 {
                continue;
            }
            let type_name = crate::entity::types::type_name(entry.type_id).unwrap_or("");
            let context = world.context_ref();
            let decision = if context.hooks.active() {
                context.hooks.pre_entity_spawn(
                    context.hook_scope(),
                    &PreEntitySpawn {
                        entity_type: type_name,
                        pos: at,
                        reason: SpawnReason::Natural,
                    },
                )
            } else {
                PreSpawnDecision::Allow
            };
            match decision {
                PreSpawnDecision::Allow => {
                    if entries.is_none() && !can_spawn_at(world, candidate, category, entry) {
                        continue;
                    }
                    let placement = placement::placement_for(entry.type_id);
                    if !placement::check_position(world, entry.type_id, placement, candidate)
                        || !placement::check_type_rule(
                            world,
                            entry.type_id,
                            SpawnReason::Natural,
                            candidate,
                            random,
                        )
                    {
                        continue;
                    }
                    let biome = crate::environment::biome_zoom::biome_at(world, candidate);
                    let cost = super::spawn_data::biome_spawn_cost(biome, entry.type_id);
                    if cost.is_some_and(|cost| !state.potential.within_budget(candidate, cost)) {
                        continue;
                    }
                    let mut entity = spawn::create(world, entry.type_id, at);
                    let yaw = wrap_degrees(random.next_float() * 360.0);
                    entity.base.yaw = yaw;
                    entity.base.old_yaw = yaw;
                    entity.base.pitch = 0.0;
                    if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
                        mob.mob.body.head_yaw = yaw;
                        mob.mob.body.body_yaw = yaw;
                    }
                    if !placement::check_mob_rule(world, &entity, SpawnReason::Natural, random)
                        || !placement::check_obstruction(world, &entity)
                    {
                        continue;
                    }
                    world.context().random = random.clone();
                    spawn::finalize_spawn(world, &mut entity, SpawnReason::Natural, &mut group);
                    *random = world.context_ref().random.clone();
                    // `getMaxSpawnClusterSize` and `isMaxGroupSizeReached` (FI: the fish's).
                    let (max_cluster, group_full) = match &entity.kind {
                        crate::entity::EntityKind::Mob(mob) => (
                            super::kinds::max_spawn_cluster_size(&mob.species),
                            super::kinds::is_max_group_size_reached(&mob.species, group_size + 1),
                        ),
                        _ => (4, false),
                    };
                    if spawn::add_mob(world, entity, SpawnReason::Natural).is_none() {
                        outcome.cancelled = outcome.cancelled.saturating_add(1);
                        continue;
                    }
                    outcome.spawned = outcome.spawned.saturating_add(1);
                    if let Some(index) = category_index(category) {
                        state.category_counts[index] =
                            state.category_counts[index].saturating_add(1);
                    }
                    if let Some(cost) = cost {
                        state.potential.add(candidate, cost.charge);
                    }
                    nearby.record_spawn(candidate_chunk, category);
                    group_size += 1;
                    if outcome.spawned >= allowed_before || outcome.spawned >= max_cluster {
                        return outcome;
                    }
                    if group_full {
                        break;
                    }
                }
                PreSpawnDecision::Cancel => {
                    outcome.cancelled = outcome.cancelled.saturating_add(1);
                    nearby.record_backoff(
                        ChunkPos::new(candidate.x >> 4, candidate.z >> 4),
                        category,
                    );
                }
                PreSpawnDecision::Abort => {
                    outcome.cancelled = outcome.cancelled.saturating_add(1);
                    nearby.record_backoff(
                        ChunkPos::new(candidate.x >> 4, candidate.z >> 4),
                        category,
                    );
                    break;
                }
            }
        }
    }
    outcome
}

/// `NaturalSpawner.getRandomSpawnMobAt`: in a `#reduce_water_ambient_spawns` biome a water
/// ambient pick first draws a float and gives up below 0.98; otherwise one weighted entry of
/// the spawn list at `pos` (`entries` when a test fixes it). An empty list draws nothing.
fn random_spawn_entry(
    world: &dyn BlockWorld,
    pos: BlockPos,
    category: MobCategory,
    entries: Option<&[SpawnEntry]>,
    random: &mut dyn RandomSource,
) -> Option<SpawnEntry> {
    if category == MobCategory::WaterAmbient {
        let biome = crate::environment::biome_zoom::biome_at(world, pos);
        let reduced = plank_data::tags::registry_tag(
            "minecraft:worldgen/biome",
            "minecraft:reduce_water_ambient_spawns",
        )
        .is_some_and(|tag| tag.contains(biome));
        if reduced && random.next_float() < 0.98 {
            return None;
        }
    }
    let choices = entries.unwrap_or_else(|| spawn_list_at(world, pos, category));
    (!choices.is_empty()).then(|| select_entry(choices, random))
}

/// `NaturalSpawner.canSpawnMobAt`: the spawn list at `pos` still holds `entry` (same type and
/// counts; the weight is not compared).
fn can_spawn_at(
    world: &dyn BlockWorld,
    pos: BlockPos,
    category: MobCategory,
    entry: SpawnEntry,
) -> bool {
    spawn_list_at(world, pos, category).iter().any(|other| {
        other.type_id == entry.type_id
            && other.min_count == entry.min_count
            && other.max_count == entry.max_count
    })
}

/// `NaturalSpawner.mobsAt`: the structure-first spawn list at `pos`.
///
/// A monster above nether bricks inside a valid fortress's bounding box takes the fortress
/// list. Otherwise each structure referenced by the chunk at `pos` (in saved order) that
/// overrides `category` is tested: its override applies when one of its valid starts holds a
/// piece containing `pos` (`piece` overrides) or whose bounding box, grown by the terrain
/// margin, contains it (`full` overrides). Without an override the biome list applies. Only
/// loaded chunks are read; a start in a chunk that is not loaded is skipped (vanilla would
/// load it, but every referenced start lies within 8 chunks and is normally loaded already).
pub fn spawn_list_at(
    world: &dyn BlockWorld,
    pos: BlockPos,
    category: MobCategory,
) -> &'static [SpawnEntry] {
    use super::spawn_data::{OverrideBounds, biome_spawns, structure_override};
    use plank_world::structure_bounds as bounds;

    const FORTRESS: &str = "minecraft:fortress";

    let holder = pos.chunk();
    let structures = world
        .chunk_at(holder)
        .and_then(plank_world::Chunk::structures);
    if let Some(structures) = structures {
        let start_of = |origin: ChunkPos, name: &str| {
            world
                .chunk_at(origin)
                .and_then(plank_world::Chunk::structures)
                .and_then(|data| bounds::start(data, name))
        };
        if category == MobCategory::Monster
            && let Some(fortress) = structure_override(FORTRESS, category)
        {
            let below = BlockPos::new(pos.x, pos.y.saturating_sub(1), pos.z);
            let on_bricks = crate::blocks::families::state::name(world.state(below))
                == "minecraft:nether_bricks";
            if on_bricks
                && bounds::references(structures, FORTRESS, holder).any(|origin| {
                    start_of(origin, FORTRESS)
                        .is_some_and(|start| bounds::bounding_box_contains(start, pos, 0))
                })
            {
                return &fortress.spawns;
            }
        }
        if let Some(references) = structures.compound("References") {
            for (name, _) in references.iter() {
                let Some(rule) = structure_override(name, category) else {
                    continue;
                };
                let inside = bounds::references(structures, name, holder).any(|origin| {
                    start_of(origin, name).is_some_and(|start| match rule.bounds {
                        OverrideBounds::Piece => bounds::has_piece_at(start, pos),
                        OverrideBounds::Full => {
                            bounds::bounding_box_contains(start, pos, rule.margin)
                        }
                    })
                });
                if inside {
                    return &rule.spawns;
                }
            }
        }
    }
    biome_spawns(
        crate::environment::biome_zoom::biome_at(world, pos),
        category,
    )
}

fn select_entry(entries: &[SpawnEntry], random: &mut dyn RandomSource) -> SpawnEntry {
    let total = entries
        .iter()
        .fold(0_i32, |sum, entry| sum.saturating_add(entry.weight.max(0)));
    let mut value = random.next_int_bounded(total.max(1));
    for entry in entries {
        value -= entry.weight.max(0);
        if value < 0 {
            return *entry;
        }
    }
    entries[entries.len() - 1]
}

fn far_from_players(world: &dyn BlockWorld, at: Vec3) -> bool {
    world
        .players()
        .iter()
        .filter(|player| player.alive && !player.spectator)
        .all(|player| {
            let dx = player.feet.x - at.x;
            let dy = player.feet.y - at.y;
            let dz = player.feet.z - at.z;
            dx * dx + dy * dy + dz * dz > 24.0 * 24.0
        })
}

fn far_from_level_spawn(candidate: BlockPos, level_spawn: BlockPos) -> bool {
    let dx = f64::from(candidate.x) - f64::from(level_spawn.x);
    let dy = f64::from(candidate.y) - f64::from(level_spawn.y);
    let dz = f64::from(candidate.z) - f64::from(level_spawn.z);
    dx * dx + dy * dy + dz * dz >= 24.0 * 24.0
}

fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

fn world_surface(world: &dyn BlockWorld, x: i32, z: i32) -> i32 {
    use plank_world::HeightmapKind;

    let Some(chunk) = world.chunk_at(ChunkPos::new(x >> 4, z >> 4)) else {
        return world.min_y();
    };
    #[allow(clippy::cast_sign_loss)]
    let index = ((x & 15) | ((z & 15) << 4)) as usize;
    let stored = match chunk.heightmaps().get(HeightmapKind::WorldSurface) {
        Some(map) if !chunk.heightmaps_stale() => map.get(index),
        _ => chunk
            .primed_heightmap(HeightmapKind::WorldSurface)
            .get(index),
    };
    chunk.min_y() + i32::try_from(stored).unwrap_or(0)
}

#[cfg(test)]
mod tests;
