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

/// A test-only record of the pack loop: the candidates that passed the type checks and the
/// mobs added, in order (the spawn oracle's extra-test and callback lists).
#[cfg(test)]
pub(crate) mod trace {
    use std::cell::RefCell;

    use plank_types::{BlockPos, Vec3};

    thread_local! {
        /// `(type id, candidate)` per passed type check.
        pub(crate) static TESTED: RefCell<Vec<(i32, BlockPos)>> = const { RefCell::new(Vec::new()) };
        /// `(type id, position, yaw)` per mob added.
        pub(crate) static SPAWNED: RefCell<Vec<(i32, Vec3, f32)>> = const { RefCell::new(Vec::new()) };
    }
}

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
                // `NaturalSpawner.createState` skips persistent mobs and mobs requiring
                // custom persistence (passengers, leashed mobs, bucket fish, raiders in a
                // raid, ...): none of them count toward the caps.
                if matches!(
                    &entity.kind,
                    crate::entity::EntityKind::Mob(mob)
                        if mob.mob.persistence_required
                            || super::despawn::mob_requires_custom_persistence(entity)
                ) {
                    return None;
                }
                // Paper's `count-all-mobs-for-spawning` defaults to false: only natural and
                // chunk-generation spawns count (toward the caps and the spawn-cost
                // potential alike).
                if !matches!(
                    super::despawn::paper_spawn_reason(entity),
                    SpawnReason::Natural | SpawnReason::ChunkGen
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

/// Runs one category's pack attempts for one chunk (`NaturalSpawner.spawnCategoryForChunk`
/// with Paper's per-player cap).
///
/// The chunk's allowance (Paper's `maxSpawns`: the smallest remaining capacity of the players
/// whose tick view holds the chunk) is read once, before the start is drawn: a chunk without
/// one draws nothing. The start is drawn from `L` (`getRandomPosWithin`: x and z in the chunk,
/// y from the level's bottom to the column's first free block above `WORLD_SURFACE`,
/// inclusive), and a start on the bottom layer spawns nothing.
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
    level_spawn: Option<BlockPos>,
) -> SpawnOutcome {
    let max_spawns = nearby.allowance(chunk, category);
    if max_spawns <= 0 {
        return SpawnOutcome::default();
    }
    let mut random = world.context_ref().random.clone();
    let x = chunk.x.saturating_mul(16) + random.next_int_bounded(16);
    let z = chunk.z.saturating_mul(16) + random.next_int_bounded(16);
    let min_y = world.min_y();
    let top = world_surface(world, x, z).max(min_y);
    // `Mth.randomBetweenInclusive`: one draw even for a one-block span.
    let y = random.next_int_between_inclusive(min_y, top);
    let outcome = if y > min_y {
        spawn_category_for_position(
            world,
            BlockPos::new(x, y, z),
            category,
            None,
            state,
            nearby,
            level_spawn,
            max_spawns,
            &mut random,
        )
    } else {
        SpawnOutcome::default()
    };
    world.context().random = random;
    outcome
}

/// `NaturalSpawner.spawnCategoryForPosition` with Paper's changes, from `start` with the level
/// random `random` (the spawn oracle's `C` lines).
///
/// Nothing happens when the start block is not loaded or conducts redstone. Then three packs
/// each restart from the start column: a pack draws its attempt budget (`ceil(nextFloat × 4)`)
/// and walks by two differences of `nextInt(6)` per attempt. An attempt needs a nearest player
/// (alive, not a spectator): without one, within 24 blocks of it, in an unloaded block or
/// within 24 blocks of the level spawn it is skipped (it still used its budget). The first
/// attempt that passes picks the pack's entry and replaces the budget by the entry's sampled
/// count, the attempts already made included. A candidate in an unloaded or out-of-border
/// block, or in a chunk that is neither the start chunk nor entity-ticking inside the
/// border, is skipped before any of that. Paper's pre-spawn event comes next: a cancel
/// skips the attempt and an abort ends the position, both charging the owners' backoff. Then
/// the type checks (the category, the far-from-player rule, `canSummon`, the spawn list at the
/// candidate, the placement position, the type's rule and a free spawn box), the spawn-cost
/// budget, construction with a yaw draw, the mob's distance, rule and obstruction checks and
/// `finalizeSpawn`. A mob added counts toward the cluster: reaching Paper's `maxSpawns` or the
/// mob's `getMaxSpawnClusterSize` ends the position, `isMaxGroupSizeReached` ends the pack
/// (both also checked, with unchanged counts, after a cancelled add).
///
/// A selected kind Plank does not simulate ends its pack once its entry and count are drawn
/// (design D4: every draw before construction is kept, nothing is created).
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the exact pack loop keeps its inputs, checks and random order together"
)]
pub(crate) fn spawn_category_for_position(
    world: &mut dyn BlockWorld,
    start: BlockPos,
    category: MobCategory,
    entries: Option<&[SpawnEntry]>,
    state: &mut SpawnState,
    nearby: &mut dyn NearbyPlayerAccess,
    level_spawn: Option<BlockPos>,
    max_spawns: i32,
    random: &mut LegacyRandom,
) -> SpawnOutcome {
    let mut outcome = SpawnOutcome::default();
    if !world.is_loaded(start)
        || crate::redstone::signal::is_conductor(world, world.state(start), start)
    {
        return outcome;
    }
    let mut cluster_size = 0;
    for _ in 0..3 {
        let mut x = start.x;
        let mut z = start.z;
        let mut selected: Option<SpawnEntry> = None;
        let mut group = SpawnGroupData::default();
        #[allow(
            clippy::cast_possible_truncation,
            reason = "ceil of a float in [0, 4) is an integer in 0..=4"
        )]
        let mut max = (random.next_float() * 4.0).ceil() as i32;
        let mut group_size = 0;
        let mut used = 0;
        while used < max {
            used += 1;
            x += random.next_int_bounded(6) - random.next_int_bounded(6);
            z += random.next_int_bounded(6) - random.next_int_bounded(6);
            let candidate = BlockPos::new(x, start.y, z);
            let at = Vec3::new(f64::from(x) + 0.5, f64::from(start.y), f64::from(z) + 0.5);
            let Some(distance) = nearest_player_distance_sqr(world, at) else {
                continue;
            };
            if !candidate_in_spawnable_chunk(world, start, candidate)
                || distance <= 24.0 * 24.0
                || !far_from_level_spawn(candidate, level_spawn)
            {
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
                max = random.next_int_in_range(entry.min_count, entry.max_count);
                selected = Some(entry);
                entry
            };
            if !super::species::Species::for_type(entry.type_id).has_runtime_codec() {
                break;
            }
            let candidate_chunk = ChunkPos::new(candidate.x >> 4, candidate.z >> 4);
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
                PreSpawnDecision::Allow => {}
                PreSpawnDecision::Cancel => {
                    outcome.cancelled = outcome.cancelled.saturating_add(1);
                    nearby.record_backoff(candidate_chunk, category);
                    continue;
                }
                PreSpawnDecision::Abort => {
                    outcome.cancelled = outcome.cancelled.saturating_add(1);
                    nearby.record_backoff(candidate_chunk, category);
                    return outcome;
                }
            }
            if !valid_spawn_position_for_type(
                world, category, entries, entry, candidate, at, distance, random,
            ) {
                continue;
            }
            #[cfg(test)]
            trace::TESTED.with(|tested| tested.borrow_mut().push((entry.type_id, candidate)));
            let biome = crate::environment::biome_zoom::biome_at(world, candidate);
            let cost = super::spawn_data::biome_spawn_cost(biome, entry.type_id);
            if cost.is_some_and(|cost| !state.potential.within_budget(candidate, cost)) {
                continue;
            }
            // `getMobForSpawn`: `create` answers nothing, which ends the category's attempt.
            if spawn::refused_in_peaceful(world, entry.type_id) {
                return outcome;
            }
            let mut entity = spawn::create(world, entry.type_id, at);
            // `snapTo` keeps the drawn yaw as it is (not wrapped).
            let yaw = random.next_float() * 360.0;
            entity.base.yaw = yaw;
            entity.base.old_yaw = yaw;
            entity.base.pitch = 0.0;
            if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
                mob.mob.body.head_yaw = yaw;
                mob.mob.body.body_yaw = yaw;
            }
            if !valid_position_for_mob(world, &entity, distance, random) {
                continue;
            }
            world.context().random = random.clone();
            spawn::finalize_spawn(world, &mut entity, SpawnReason::Natural, &mut group);
            *random = world.context_ref().random.clone();
            #[cfg(test)]
            let record = (entry.type_id, entity.base.pos, entity.base.yaw);
            let species = match &entity.kind {
                crate::entity::EntityKind::Mob(mob) => Some(mob.species.clone()),
                _ => None,
            };
            if spawn::add_mob(world, entity, SpawnReason::Natural).is_some() {
                #[cfg(test)]
                trace::SPAWNED.with(|spawned| spawned.borrow_mut().push(record));
                cluster_size += 1;
                group_size += 1;
                outcome.spawned = outcome.spawned.saturating_add(1);
                if let Some(index) = category_index(category) {
                    state.category_counts[index] = state.category_counts[index].saturating_add(1);
                }
                if let Some(cost) = cost {
                    state.potential.add(candidate, cost.charge);
                }
                nearby.record_spawn(candidate_chunk, category);
            } else {
                outcome.cancelled = outcome.cancelled.saturating_add(1);
            }
            // `getMaxSpawnClusterSize` and `isMaxGroupSizeReached` (the fish's own).
            let (max_cluster, group_full) = species.as_ref().map_or((4, false), |species| {
                (
                    super::kinds::max_spawn_cluster_size(species),
                    super::kinds::is_max_group_size_reached(species, group_size),
                )
            });
            if cluster_size >= max_spawns || cluster_size >= max_cluster {
                return outcome;
            }
            if group_full {
                break;
            }
        }
    }
    outcome
}

/// Paper's candidate gate before `isRightDistanceToPlayerAndSpawnPoint`: the candidate must
/// be loaded and inside the world border (`isLoadedAndInBounds`), and its chunk must be the
/// pack's start chunk or an entity-ticking chunk inside the border
/// (`canSpawnEntitiesInChunk`).
fn candidate_in_spawnable_chunk(
    world: &dyn BlockWorld,
    start: BlockPos,
    candidate: BlockPos,
) -> bool {
    if !world.is_loaded(candidate) || !world.world_border().is_within_bounds_block(candidate) {
        return false;
    }
    let candidate_chunk = candidate.chunk();
    candidate_chunk == start.chunk()
        || (world.is_entity_ticking(candidate_chunk)
            && world.world_border().is_within_bounds_chunk(candidate_chunk))
}

/// `isValidSpawnPostitionForType` after Paper's pre-spawn event: the category, the
/// far-from-player rule, `canSummon`, the spawn list at the candidate (skipped for a list a
/// test fixes), the placement position, the type's rule (`L` draws) and a spawn box free of
/// block collisions.
#[allow(
    clippy::too_many_arguments,
    reason = "the vanilla check reads every input of the attempt"
)]
fn valid_spawn_position_for_type(
    world: &dyn BlockWorld,
    category: MobCategory,
    entries: Option<&[SpawnEntry]>,
    entry: SpawnEntry,
    candidate: BlockPos,
    at: Vec3,
    distance: f64,
    random: &mut LegacyRandom,
) -> bool {
    let Some(info) = crate::entity::types::info(entry.type_id) else {
        return false;
    };
    if matches!(info.category, MobCategory::Misc | MobCategory::Unset) {
        return false;
    }
    if !can_spawn_far_from_player(entry.type_id, info.category)
        && distance > despawn_distance_sqr(info.category)
    {
        return false;
    }
    if !info.summonable {
        return false;
    }
    if entries.is_none() && !can_spawn_at(world, candidate, category, entry) {
        return false;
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
        return false;
    }
    let Some(spawn_box) = crate::entity::types::spawn_aabb(entry.type_id, at.x, at.y, at.z) else {
        return false;
    };
    crate::entity::physics::collide::no_collision(
        world,
        &spawn_box,
        &crate::entity::physics::shapes::CollisionContext::empty(),
    )
}

/// `isValidPositionForMob`: a mob beyond its category's despawn distance that would despawn
/// there fails; otherwise its own rule (`L`) and the obstruction check decide.
fn valid_position_for_mob(
    world: &dyn BlockWorld,
    entity: &crate::entity::Entity,
    distance: f64,
    random: &mut LegacyRandom,
) -> bool {
    let category = crate::entity::types::info(entity.base.type_id)
        .map_or(MobCategory::Unset, |info| info.category);
    let far = distance > despawn_distance_sqr(category)
        && match &entity.kind {
            crate::entity::EntityKind::Mob(mob) => super::despawn::remove_when_far_away(
                &mob.species,
                entity.base.custom_name.is_some(),
                entity.base.tick_count,
            ),
            _ => true,
        };
    !far && placement::check_mob_rule(world, entity, SpawnReason::Natural, random)
        && placement::check_obstruction(world, entity)
}

/// `EntityType.canSpawnFarFromPlayer`: creatures and misc entities by default, plus the two
/// types registered with it (the pillager, for its patrols, and the shulker).
fn can_spawn_far_from_player(type_id: i32, category: MobCategory) -> bool {
    matches!(category, MobCategory::Creature | MobCategory::Misc)
        || matches!(
            crate::entity::types::type_name(type_id),
            Some("minecraft:pillager" | "minecraft:shulker")
        )
}

/// The square of `MobCategory.getDespawnDistance`: 64 blocks for water ambient mobs, 128 for
/// every other category.
fn despawn_distance_sqr(category: MobCategory) -> f64 {
    let distance = if category == MobCategory::WaterAmbient {
        64.0
    } else {
        128.0
    };
    distance * distance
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

/// The squared distance from `at` to the nearest player that affects spawning (alive, not a
/// spectator: Paper's `getNearestPlayer` predicate), or `None` without one.
fn nearest_player_distance_sqr(world: &dyn BlockWorld, at: Vec3) -> Option<f64> {
    world
        .players()
        .iter()
        .filter(|player| player.alive && !player.spectator)
        .map(|player| {
            let dx = player.feet.x - at.x;
            let dy = player.feet.y - at.y;
            let dz = player.feet.z - at.z;
            dx * dx + dy * dy + dz * dz
        })
        .min_by(f64::total_cmp)
}

/// Whether `candidate` (its column centre, at its bottom) is at least 24 blocks from the centre
/// of the level's respawn block (`closerToCenterThan`), or always true when the respawn point
/// is in another dimension (`level_spawn` is `None`: vanilla applies the check only when
/// `respawnData.dimension() == level.dimension()`).
fn far_from_level_spawn(candidate: BlockPos, level_spawn: Option<BlockPos>) -> bool {
    let Some(level_spawn) = level_spawn else {
        return true;
    };
    let dx = f64::from(candidate.x) - f64::from(level_spawn.x);
    let dy = f64::from(candidate.y) - (f64::from(level_spawn.y) + 0.5);
    let dz = f64::from(candidate.z) - f64::from(level_spawn.z);
    dx * dx + dy * dy + dz * dz >= 24.0 * 24.0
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
