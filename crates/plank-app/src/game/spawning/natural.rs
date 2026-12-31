//! Per-level natural-spawn scheduler.

use plank_data::entities::MobCategory;
use plank_data::shapes::Aabb;
use plank_game::blocks::{self, BlockBehaviour};
use plank_game::entity::mob::natural::{NearbyPlayerAccess, SpawnState, spawn_category_for_chunk};
use plank_game::loot::random::RandomSource;
use plank_game::world::{
    BlockWorld, ContainerViewer, PlayerFacts, WorldContext, for_each_chunk_state,
};
use plank_types::{BlockPos, ChunkPos};
use plank_world::{BlockEntity, BlockWrite, Chunk, LocalPos, ScheduledTicks};

use super::super::chunks::ChunkManager;
use super::NearbyPlayers;

/// Vanilla's global-cap arithmetic, retained for diagnostics even though per-player caps are
/// authoritative.
pub(super) fn scaled_cap(limit: i32, spawnable_chunks: usize) -> i32 {
    let chunks = i64::try_from(spawnable_chunks).unwrap_or(i64::MAX);
    i32::try_from(i64::from(limit).saturating_mul(chunks) / (17 * 17)).unwrap_or(i32::MAX)
}

/// Whether `category` is due at `game_time`, the level's game time (the tick counter that
/// never stands still, not the day time a frozen daylight cycle keeps): the creatures spawn
/// every 400 ticks (Paper's `ticks-per.animal-spawns`), the other categories every tick.
pub(super) fn category_due(category: MobCategory, game_time: i64) -> bool {
    category != MobCategory::Creature || game_time.rem_euclid(400) == 0
}

/// State kept between natural-spawn ticks.
#[derive(Debug, Default)]
pub(crate) struct SpawnScheduler {
    nearby: NearbyPlayers,
    /// Each player's spawn radius in chunks (Paper's `PlayerNaturallySpawnCreaturesEvent`),
    /// refreshed only on ticks that spawn: with `spawn_mobs` off the last radii stay, and a
    /// player who never had one counts for no chunk.
    spawn_radii: Vec<(i32, i32)>,
    /// The level's custom spawners (M11c1: phantoms and patrols).
    pub(crate) custom: super::custom::CustomSpawners,
}

/// The dimension type of the level that ticks the custom spawners.
const OVERWORLD: &str = "minecraft:overworld";

/// Spigot's default `mob-spawn-range` and its cap, in chunks.
const MAX_SPAWN_RADIUS: i32 = 8;

impl SpawnScheduler {
    /// The scheduler of a world whose `wandering_trader` `data` is `wandering_trader`.
    pub(crate) fn from_saved(wandering_trader: Option<&plank_nbt::Compound>) -> Self {
        let mut scheduler = Self::default();
        scheduler.custom.wandering_trader =
            crate::game::village::spawners::WanderingTraderSpawner::from_saved(wandering_trader);
        scheduler
    }

    /// Runs the spawn phase over the spawning chunks: the entity-ticking chunks, in their list
    /// order, whose centre is closer than a non-spectator player's spawn radius (Paper's
    /// `collectSpawningChunks`). Each gains one tick of `InhabitedTime`, then, with
    /// `spawn_mobs` on and a player present, the categories spawn. `game_time` is the level's
    /// game time, which paces the creature category.
    pub(crate) fn tick(
        &mut self,
        chunks: &mut ChunkManager,
        context: &mut WorldContext,
        players: &[PlayerFacts],
        tick_radius: i32,
        level_spawn: Option<BlockPos>,
        game_time: i64,
    ) {
        let spawning = context.rules.spawn_mobs && !players.is_empty();
        if spawning {
            let radius = chunks.view_distance().clamp(0, MAX_SPAWN_RADIUS);
            self.spawn_radii = players.iter().map(|p| (p.entity_id, radius)).collect();
        }
        self.nearby.rebuild(players, tick_radius);
        let spawnable: Vec<ChunkPos> = chunks
            .ticking
            .entity_ticking()
            .iter()
            .copied()
            .filter(|pos| self.near_player(*pos, players))
            .collect();
        for pos in &spawnable {
            if let Some(chunk) = chunks.get_mut(*pos) {
                chunk.increment_inhabited_time();
            }
        }
        // Paper seeds its chunk-shuffle random from the level random every chunk tick, then
        // keeps the list order under per-player caps.
        let _ = context.random.next_long();
        let mut world = SpawnWorld {
            chunks,
            context,
            players,
            game_time,
        };
        let categories = spawning && !self.nearby.is_empty() && !spawnable.is_empty();
        let mut state = if categories {
            Some(SpawnState::build(&mut world, &spawnable, &self.nearby))
        } else {
            None
        };
        for chunk in spawnable {
            // M11c1 (design 3.7): `tickThunder` of every spawning chunk, before its categories.
            plank_game::world::thunder::tick_chunk(&mut world, chunk);
            let Some(state) = state.as_mut() else {
                continue;
            };
            for category in CATEGORIES {
                if category == MobCategory::Monster && !world.context_ref().spawning_monsters {
                    continue;
                }
                if category_due(category, game_time) && self.nearby.allowance(chunk, category) > 0 {
                    let _ = spawn_category_for_chunk(
                        &mut world,
                        chunk,
                        category,
                        state,
                        &mut self.nearby,
                        level_spawn,
                    );
                }
            }
        }
        // M11c1 (design 3.7): `tickCustomSpawners(spawnEnemies)` after the chunk pass, with
        // `spawn_mobs` on, in the overworld only. Paper gates it on `doMobSpawning`
        // (`spawn_mobs` and at least one player in the level): with nobody in the overworld
        // the custom spawners' timers freeze.
        let rules = world.context_ref().rules;
        if rules.spawn_mobs
            && !players.is_empty()
            && world.context_ref().environment.dimension == OVERWORLD
        {
            // The level's stored flag; peaceful is refused where each mob is created.
            let spawn_enemies = world.context_ref().spawning_monsters;
            let _ = self.custom.tick(&mut world, players, spawn_enemies);
        }
    }

    /// Whether a non-spectator player with a spawn radius is closer to the centre of `chunk`
    /// than that radius (`playerIsCloseEnoughForSpawning`, horizontal distance).
    fn near_player(&self, chunk: ChunkPos, players: &[PlayerFacts]) -> bool {
        let centre_x = f64::from(chunk.x * 16 + 8);
        let centre_z = f64::from(chunk.z * 16 + 8);
        players
            .iter()
            .filter(|player| !player.spectator)
            .any(|player| {
                self.spawn_radii
                    .iter()
                    .find(|(id, _)| *id == player.entity_id)
                    .is_some_and(|&(_, radius)| {
                        let range = f64::from((radius << 4) * (radius << 4));
                        let dx = centre_x - player.feet.x;
                        let dz = centre_z - player.feet.z;
                        dx * dx + dz * dz < range
                    })
            })
    }
}

const CATEGORIES: [MobCategory; 7] = [
    MobCategory::Monster,
    MobCategory::Creature,
    MobCategory::Ambient,
    MobCategory::Axolotls,
    MobCategory::UndergroundWaterCreature,
    MobCategory::WaterCreature,
    MobCategory::WaterAmbient,
];

struct SpawnWorld<'a> {
    chunks: &'a mut ChunkManager,
    context: &'a mut WorldContext,
    players: &'a [PlayerFacts],
    game_time: i64,
}

impl SpawnWorld<'_> {
    fn chunk(&self, pos: BlockPos) -> Option<&Chunk> {
        self.chunks.get(pos.chunk())
    }

    fn chunk_mut(&mut self, pos: BlockPos) -> Option<&mut Chunk> {
        self.chunks.get_mut(pos.chunk())
    }
}

fn local(pos: BlockPos) -> (usize, usize) {
    #[allow(clippy::cast_sign_loss)]
    ((pos.x & 15) as usize, (pos.z & 15) as usize)
}

fn local_pos(pos: BlockPos) -> LocalPos {
    LocalPos::from_block(pos.x, pos.y, pos.z)
}

impl BlockWorld for SpawnWorld<'_> {
    fn as_dyn(&self) -> &dyn BlockWorld {
        self
    }

    /// M11c1 L6: the rods of the level's point-of-interest index.
    fn lightning_rods_in_square(&self, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        self.chunks
            .portals
            .in_square_of(crate::game::portal::PoiKind::LightningRod, center, radius)
    }

    fn as_dyn_mut(&mut self) -> &mut dyn BlockWorld {
        self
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

    fn state(&self, pos: BlockPos) -> u16 {
        let (x, z) = local(pos);
        self.chunk(pos).map_or(0, |chunk| chunk.block(x, pos.y, z))
    }

    /// One chunk lookup where the default asks `is_loaded` and then `state`.
    fn state_if_loaded(&self, pos: BlockPos) -> Option<u16> {
        let (x, z) = local(pos);
        self.chunk(pos).map(|chunk| chunk.block(x, pos.y, z))
    }

    fn for_each_state(&self, min: BlockPos, max: BlockPos, visit: &mut dyn FnMut(BlockPos, u16)) {
        for_each_chunk_state(min, max, |chunk| self.chunks.get(chunk).map(Some), visit);
    }

    fn write_state(&mut self, pos: BlockPos, state: u16) -> Option<BlockWrite> {
        let (x, z) = local(pos);
        let write = self.chunk_mut(pos)?.set_block_state(x, pos.y, z, state)?;
        self.chunks.portals.on_write(pos, write.old, state);
        Some(write)
    }

    fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity> {
        self.chunk(pos)?.block_entities().get(local_pos(pos))
    }

    fn block_entity_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        self.context.block_entities.invalidate(pos);
        self.chunk_mut(pos)?
            .block_entities_mut()
            .get_mut(local_pos(pos))
    }

    fn block_entity_quiet_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        let chunk = self.chunk_mut(pos)?;
        chunk.block_entities().get(local_pos(pos))?;
        chunk.block_entities_quiet_mut().get_mut(local_pos(pos))
    }

    fn put_block_entity(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity> {
        self.context.block_entities.invalidate(pos);
        let kind = entity.kind;
        let state = self.state(pos);
        let old = self
            .chunk_mut(pos)?
            .block_entities_mut()
            .insert(local_pos(pos), entity);
        self.context
            .tickers
            .update(pos, kind, state, &self.context.environment);
        old
    }

    fn take_block_entity(&mut self, pos: BlockPos) -> Option<BlockEntity> {
        self.context.block_entities.invalidate(pos);
        self.context.tickers.remove(pos);
        let chunk = self.chunk_mut(pos)?;
        chunk.block_entities().get(local_pos(pos))?;
        chunk.block_entities_mut().remove(local_pos(pos))
    }

    fn block_changed(&mut self, _pos: BlockPos) {}

    fn obstructing(&self, aabb: &Aabb) -> bool {
        self.players
            .iter()
            .filter(|player| !player.spectator)
            .any(|player| {
                let other = player.bounding_box;
                (0..3).all(|axis| other[axis] < aabb[axis + 3] && aabb[axis] < other[axis + 3])
            })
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
        self.context
    }

    fn context_ref(&self) -> &WorldContext {
        self.context
    }

    fn behaviour(&self) -> &'static dyn BlockBehaviour {
        blocks::vanilla()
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

    fn world_border(&self) -> plank_game::world::WorldBorder {
        self.chunks.world_border
    }

    fn container_viewers(&self) -> &[ContainerViewer] {
        &[]
    }

    fn players(&self) -> &[PlayerFacts] {
        self.players
    }

    fn meeting_point_near(&self, center: BlockPos, radius: i32) -> Option<BlockPos> {
        self.chunks.poi.manager().find_meeting_point(center, radius)
    }

    /// The level's village points of interest: the cat spawner and the siege ask them.
    fn poi_manager(&mut self) -> Option<&mut plank_game::village::poi::PoiManager> {
        Some(self.chunks.poi.manager_mut())
    }

    /// The village distance the patrol spawner keeps away from.
    fn poi_sections_to_village(&self, pos: plank_types::SectionPos) -> i32 {
        self.chunks.poi.manager().sections_to_village(pos)
    }
}

#[cfg(test)]
mod tests {
    use plank_data::entities::MobCategory;

    use super::{category_due, scaled_cap};

    #[test]
    fn m11b_natural_cap_scales_by_the_17_squared_spawn_area() {
        assert_eq!(scaled_cap(70, 0), 0);
        assert_eq!(scaled_cap(70, 288), 69);
        assert_eq!(scaled_cap(70, 289), 70);
        assert_eq!(scaled_cap(70, 578), 140);
    }

    #[test]
    fn m11b_natural_creatures_use_the_400_tick_persistent_cadence() {
        assert!(category_due(MobCategory::Creature, 0));
        assert!(!category_due(MobCategory::Creature, 399));
        assert!(category_due(MobCategory::Creature, 400));
        assert!(category_due(MobCategory::Monster, 399));
        assert!(category_due(MobCategory::Ambient, 399));
    }
}
