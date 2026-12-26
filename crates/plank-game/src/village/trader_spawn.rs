//! The wandering trader's saved data and spawner (M11e WT): `WanderingTraderData`,
//! `WanderingTraderSpawner`'s tick and its spawn search.
//!
//! The saved data is `minecraft:wandering_trader` (`WanderingTraderData.TYPE`), a document of
//! two optional int keys: `spawn_delay` (default 24000) and `spawn_chance` (default 25). It is
//! the overworld level's `data/minecraft/wandering_trader.dat` (Paper's layout; the root
//! `data/wandering_trader.dat` in vanilla's). The spawner's own random is not the level's
//! random; it travels with the data ([`WanderingTraderData::random`]) and WT owns every draw.
//!
//! The spawner ticks every level tick while the game rule is on: every 1200 ticks it subtracts
//! 1200 from the saved spawn delay; when the delay is spent it resets to 24000, raises the
//! chance by 25 (clamped 25 to 75) and draws `nextInt(100) <= old chance`; a successful
//! attempt (or no player at all) puts the chance back to 25. An attempt picks an alive player,
//! passes a `nextInt(10) != 0` gate, looks for a meeting point within 48 blocks (the player's
//! position until the POI index lands), tries ten x/z positions (x drawn before z) around it
//! from the motion-blocking-no-leaves heightmap, requires the on-ground placement, two empty
//! blocks of space and a biome that allows traders, spawns the trader, tries two leashed trader
//! llamas, and sets its 48000-tick despawn delay (Paper sets it before the spawn event),
//! wander target and home.

use plank_nbt::Compound;
use plank_types::{BlockPos, ChunkPos};
use plank_world::HeightmapKind;

use crate::entity::EntityKind;
use crate::entity::EntityRef;
use crate::entity::mob::species::Species;
use crate::entity::mob::{leash, placement, spawn};
use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::{BlockWorld, PlayerFacts};

/// `WanderingTraderData.TYPE`: the saved data's id (also its file name).
pub const TYPE: &str = "minecraft:wandering_trader";
/// The default spawn delay.
pub const DEFAULT_SPAWN_DELAY: i32 = 24000;
/// The default spawn chance (percent).
pub const DEFAULT_SPAWN_CHANCE: i32 = 25;
/// The spawner's tick delay (`WanderingTraderSpawner.TICK_DELAY`).
pub const TICK_DELAY: i32 = 1200;
/// How far from the player a trader may spawn (`spawnRadius` of the position search).
pub const SPAWN_RADIUS: i32 = 48;
/// The lowest spawn chance the source clamps to.
pub const MIN_SPAWN_CHANCE: i32 = 25;
/// The highest spawn chance the source clamps to.
pub const MAX_SPAWN_CHANCE: i32 = 75;
/// How much a failed day raises the chance (`SPAWN_CHANCE_INCREASE`).
pub const SPAWN_CHANCE_INCREASE: i32 = 25;
/// The one-in-ten gate after the player is picked (`SPAWN_ONE_IN_X_CHANCE`).
pub const SPAWN_ONE_IN_X_CHANCE: i32 = 10;
/// How many positions each spawn search tries (`NUMBER_OF_SPAWN_ATTEMPTS`).
pub const SPAWN_ATTEMPTS: i32 = 10;
/// The chance a trader despawns after this many ticks without a customer.
pub const DESPAWN_DELAY: i32 = 48000;
/// The home radius the spawner gives the trader (`setHomeTo(referencePos, 16)`).
pub const HOME_RADIUS: i32 = 16;
/// The llama search radius around the trader (`tryToSpawnLlamaFor(level, trader, 4)`).
pub const LLAMA_RADIUS: i32 = 4;
/// The seed the spawner's own stream starts from. Vanilla's `RandomSource.create()` is
/// unseeded; Plank keeps a deterministic stream so a level replays, and tests reseed it.
pub const SPAWNER_RANDOM_SEED: i64 = 0;

/// `WanderingTraderData`: the spawn timer and chance of one level, lossless, plus the
/// spawner's own transient state.
#[derive(Debug, Clone)]
pub struct WanderingTraderData {
    /// `spawn_delay`: ticks to the next attempt.
    pub spawn_delay: i32,
    /// `spawn_chance`: percent chance of an attempt spawning a trader.
    pub spawn_chance: i32,
    /// The keys the record does not own, kept for a lossless save.
    extra: Compound,
    /// `WanderingTraderSpawner.tickDelay`: ticks to the next 1200-tick step (not saved).
    pub tick_delay: i32,
    /// `WanderingTraderSpawner.random`: the spawner's own stream, not the level's (not saved).
    pub random: JavaRandom,
}

impl WanderingTraderData {
    /// A fresh record: the source's defaults.
    pub fn new() -> Self {
        Self {
            spawn_delay: DEFAULT_SPAWN_DELAY,
            spawn_chance: DEFAULT_SPAWN_CHANCE,
            extra: Compound::new(),
            tick_delay: TICK_DELAY,
            random: JavaRandom::new(SPAWNER_RANDOM_SEED),
        }
    }

    /// The record stored in `nbt`: missing or mistyped keys take their defaults, unknown keys
    /// are kept. The spawner's transient state starts fresh, as a reloaded spawner does.
    pub fn from_nbt(nbt: &Compound) -> Self {
        let mut extra = nbt.clone();
        for key in KEYS {
            extra.remove(key);
        }
        Self {
            spawn_delay: nbt.int("spawn_delay").unwrap_or(DEFAULT_SPAWN_DELAY),
            spawn_chance: nbt.int("spawn_chance").unwrap_or(DEFAULT_SPAWN_CHANCE),
            extra,
            ..Self::new()
        }
    }

    /// The stored compound (`WanderingTraderData.CODEC`, which leaves a value at its default
    /// out) with unknown keys preserved.
    pub fn to_nbt(&self) -> Compound {
        let mut out = self.extra.clone();
        if self.spawn_delay != DEFAULT_SPAWN_DELAY {
            out.insert("spawn_delay", self.spawn_delay);
        }
        if self.spawn_chance != DEFAULT_SPAWN_CHANCE {
            out.insert("spawn_chance", self.spawn_chance);
        }
        out
    }

    /// The stored keys the record does not own.
    pub fn extra(&self) -> &Compound {
        &self.extra
    }
}

/// The saved fields' equality: the spawner's transient stream and tick delay are not part of
/// the saved data (a reloaded record equals a fresh one with the same stored keys).
impl PartialEq for WanderingTraderData {
    fn eq(&self, other: &Self) -> bool {
        self.spawn_delay == other.spawn_delay
            && self.spawn_chance == other.spawn_chance
            && self.extra == other.extra
    }
}

impl WanderingTraderData {
    /// Reads the saved data in place (the codec shape the kind seam uses).
    pub fn load(&mut self, nbt: &Compound) {
        *self = Self::from_nbt(nbt);
    }

    /// Writes the saved data's keys into `out`.
    pub fn save(&self, out: &mut Compound) {
        for (key, tag) in self.to_nbt().iter() {
            out.insert(key, tag.clone());
        }
    }
}

impl Default for WanderingTraderData {
    fn default() -> Self {
        Self::new()
    }
}

/// The keys [`WanderingTraderData`] reads and writes.
const KEYS: [&str; 2] = ["spawn_delay", "spawn_chance"];

/// What one spawn attempt did: a trader (and its llamas) was added, the attempt counts as a
/// success without a trader (no player, as in the source), or it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpawnOutcome {
    Spawned,
    SuccessNoSpawn,
    Failed,
}

/// `WanderingTraderSpawner.tick`: the traders it spawned (0 or 1).
pub fn wandering_trader_tick(
    world: &mut dyn BlockWorld,
    players: &[PlayerFacts],
    data: &mut WanderingTraderData,
) -> i32 {
    if !world.context_ref().rules.spawn_wandering_traders {
        return 0;
    }
    if data.tick_delay - 1 > 0 {
        data.tick_delay -= 1;
        return 0;
    }
    data.tick_delay = TICK_DELAY;
    data.spawn_delay -= TICK_DELAY;
    if data.spawn_delay > 0 {
        return 0;
    }
    data.spawn_delay = DEFAULT_SPAWN_DELAY;
    let chance = data.spawn_chance;
    data.spawn_chance = (chance + SPAWN_CHANCE_INCREASE).clamp(MIN_SPAWN_CHANCE, MAX_SPAWN_CHANCE);
    if data.random.next_int(100) <= chance {
        match spawn(world, players, data) {
            SpawnOutcome::Spawned => {
                data.spawn_chance = MIN_SPAWN_CHANCE;
                return 1;
            }
            SpawnOutcome::SuccessNoSpawn => data.spawn_chance = MIN_SPAWN_CHANCE,
            SpawnOutcome::Failed => {}
        }
    }
    0
}

/// `WanderingTraderSpawner.spawn(level)`: whether the attempt counts as a success (a missing
/// player does, as in the source, so the chance resets) and whether a trader was added.
fn spawn(
    world: &mut dyn BlockWorld,
    players: &[PlayerFacts],
    data: &mut WanderingTraderData,
) -> SpawnOutcome {
    let alive: Vec<&PlayerFacts> = players.iter().filter(|player| player.alive).collect();
    if alive.is_empty() {
        return SpawnOutcome::SuccessNoSpawn;
    }
    // `ServerLevel.getRandomPlayer` picks from the LEVEL random, not the spawner's.
    let count = i32::try_from(alive.len()).unwrap_or(i32::MAX);
    let pick = world.context().random.next_int_bounded(count);
    #[allow(clippy::cast_sign_loss, reason = "nextInt(size) is 0..size")]
    let player = alive[pick as usize];
    if data.random.next_int(SPAWN_ONE_IN_X_CHANCE) != 0 {
        return SpawnOutcome::Failed;
    }
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
    let player_pos = BlockPos::new(
        player.feet.x.floor() as i32,
        player.feet.y.floor() as i32,
        player.feet.z.floor() as i32,
    );
    let reference = world
        .meeting_point_near(player_pos, SPAWN_RADIUS)
        .unwrap_or(player_pos);
    let Some(trader_type) = crate::entity::types::type_id("minecraft:wandering_trader") else {
        return SpawnOutcome::Failed;
    };
    let Some(spawn_pos) = find_spawn_position_near(
        world,
        reference,
        SPAWN_RADIUS,
        trader_type,
        &mut data.random,
    ) else {
        return SpawnOutcome::Failed;
    };
    if !has_enough_space(world.as_dyn(), spawn_pos) {
        return SpawnOutcome::Failed;
    }
    let biome = crate::environment::biome_zoom::biome_at(world.as_dyn(), spawn_pos);
    if plank_data::tags::registry_tag(
        "minecraft:worldgen/biome",
        "minecraft:without_wandering_trader_spawns",
    )
    .is_some_and(|tag| tag.contains(biome))
    {
        return SpawnOutcome::Failed;
    }
    // Paper sets the despawn timer in the spawn callback, before the spawn event.
    let spawned = spawn::spawn_with(
        world,
        trader_type,
        spawn_pos,
        SpawnReason::Natural,
        &mut |_, entity| {
            if let EntityKind::Mob(mob) = &mut entity.kind
                && let Species::WanderingTrader(trader) = &mut mob.species
            {
                trader.despawn_delay = DESPAWN_DELAY;
            }
        },
    );
    let Some(trader) = spawned else {
        return SpawnOutcome::Failed;
    };
    for _ in 0..2 {
        try_to_spawn_llama_for(world, trader, LLAMA_RADIUS, &mut data.random);
    }
    if let Some(entity) = world.context().entities.get_mut(trader)
        && let EntityKind::Mob(mob) = &mut entity.kind
    {
        if let Species::WanderingTrader(state) = &mut mob.species {
            state.wander_target = Some(reference);
        }
        mob.mob.home = Some((reference, HOME_RADIUS));
    }
    SpawnOutcome::Spawned
}

/// `tryToSpawnLlamaFor`: a trader llama near the trader, leashed to it. The llama's own kind
/// (LL) owns all its behavior; the spawner only places and leashes it.
fn try_to_spawn_llama_for(
    world: &mut dyn BlockWorld,
    trader: i32,
    radius: i32,
    random: &mut JavaRandom,
) {
    let Some(trader_pos) = world
        .context_ref()
        .entities
        .get(trader)
        .map(|entity| entity.base.block_pos())
    else {
        return;
    };
    let Some(llama_type) = crate::entity::types::type_id("minecraft:trader_llama") else {
        return;
    };
    let Some(pos) = find_spawn_position_near(world, trader_pos, radius, llama_type, random) else {
        return;
    };
    if let Some(llama) = spawn::spawn(world, llama_type, pos, SpawnReason::Natural) {
        leash::set_leashed_to(world, llama, EntityRef::Stored(trader));
    }
}

/// `findSpawnPositionNear`: ten x/z attempts (x drawn before z) around `centre`, the first
/// whose placement is valid on the column's heightmap top.
fn find_spawn_position_near(
    world: &mut dyn BlockWorld,
    centre: BlockPos,
    spread: i32,
    kind_id: i32,
    random: &mut JavaRandom,
) -> Option<BlockPos> {
    let rules = placement::placement_for(kind_id);
    for _try in 0..SPAWN_ATTEMPTS {
        // Draw order matters: the x offset is drawn before the z offset, and the
        // ground height is sampled only after both draws.
        let trial_x = centre.x + random.next_int(spread * 2) - spread;
        let trial_z = centre.z + random.next_int(spread * 2) - spread;
        let ground_y = height(world.as_dyn(), trial_x, trial_z);
        let trial = BlockPos::new(trial_x, ground_y, trial_z);
        if placement::check_position(world.as_dyn(), kind_id, rules, trial) {
            return Some(trial);
        }
    }
    None
}

/// `Level.getHeight(MOTION_BLOCKING_NO_LEAVES, x, z)`: the Y above the column's highest
/// motion-blocking non-leaf block (the minimum Y in an empty column), from the chunk's
/// heightmap (a freshly primed one while the stored ones are stale); the minimum Y when the
/// chunk is not loaded; sea level + 1 outside the horizontal world limit.
fn height(world: &dyn BlockWorld, x: i32, z: i32) -> i32 {
    if !world
        .world_border()
        .is_within_bounds(f64::from(x), f64::from(z))
    {
        return world.context_ref().environment.sea_level + 1;
    }
    let Some(chunk) = world.chunk_at(ChunkPos::new(x >> 4, z >> 4)) else {
        return world.min_y();
    };
    #[allow(clippy::cast_sign_loss)]
    let index = ((x & 15) | ((z & 15) << 4)) as usize;
    let kind = HeightmapKind::MotionBlockingNoLeaves;
    let stored = match chunk.heightmaps().get(kind) {
        Some(map) if !chunk.heightmaps_stale() => map.get(index),
        _ => chunk.primed_heightmap(kind).get(index),
    };
    chunk.min_y() + i32::try_from(stored).unwrap_or(0)
}

/// `hasEnoughSpace`: every block from `pos` to `pos + (1, 2, 1)` inclusive has an empty
/// collision shape.
fn has_enough_space(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let context = CollisionContext::empty();
    for y in pos.y..=pos.y + 2 {
        for z in pos.z..=pos.z + 1 {
            for x in pos.x..=pos.x + 1 {
                let at = BlockPos::new(x, y, z);
                let state = world.state(at);
                if !collision_shape_for(world, state, at, &context).is_empty() {
                    return false;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

    use plank_types::Vec3;

    use super::*;
    use crate::world::BlockWorld;
    use crate::world::memory::MemoryWorld;

    fn stone() -> u16 {
        plank_data::blocks::default_state("minecraft:stone").unwrap()
    }

    /// A flat stone floor wide enough for the 48-block search and the player standing on it.
    fn flat(seed: i64) -> (MemoryWorld, PlayerFacts) {
        let mut world = MemoryWorld::new();
        for x in -50..=50 {
            for z in -50..=50 {
                world.put(BlockPos::new(x, 63, z), stone());
            }
        }
        let player = PlayerFacts::standing(1, Vec3::new(0.5, 64.0, 0.5));
        world.add_player(player);
        world.seed_randoms(seed, seed + 1000, seed + 2000);
        (world, player)
    }

    fn seeded() -> WanderingTraderData {
        WanderingTraderData {
            random: JavaRandom::new(1234),
            ..WanderingTraderData::new()
        }
    }

    /// The meeting point (a bell) is the spawner's reference: the first
    /// `minecraft:meeting` POI in scan order within the radius, and none without one.
    #[test]
    fn m11e_wt_spawner_reference_is_the_meeting_point() {
        let (mut world, _player) = flat(11);
        let center = BlockPos::new(0, 64, 0);
        assert_eq!(world.meeting_point_near(center, SPAWN_RADIUS), None);
        let bell = BlockPos::new(40, 64, 0);
        world.add_poi(bell, crate::village::poi::PoiKind::Meeting);
        assert_eq!(world.meeting_point_near(center, SPAWN_RADIUS), Some(bell));
        assert_eq!(
            world.meeting_point_near(center, 8),
            None,
            "outside the radius"
        );
    }

    /// One spawner tick with the world's players copied out (the world is borrowed mutably).
    fn tick(world: &mut MemoryWorld, data: &mut WanderingTraderData) -> i32 {
        let players = world.players().to_vec();
        wandering_trader_tick(world, &players, data)
    }

    /// A seed whose spawner stream satisfies `sequence`.
    fn seed_where(sequence: impl Fn(&mut JavaRandom) -> bool) -> i64 {
        for seed in 0..10_000 {
            let mut random = JavaRandom::new(seed);
            if sequence(&mut random) {
                return seed;
            }
        }
        panic!("no seed found");
    }

    #[test]
    fn m11e_wt_spawner_counts_down_in_ticks() {
        let (mut world, _) = flat(1);
        let mut data = seeded();
        data.spawn_delay = 3 * TICK_DELAY;
        data.tick_delay = 1;
        tick(&mut world, &mut data);
        assert_eq!(data.spawn_delay, 2 * TICK_DELAY);
        // The step runs again after exactly 1200 ticks.
        for _ in 0..TICK_DELAY {
            tick(&mut world, &mut data);
        }
        assert_eq!(data.spawn_delay, TICK_DELAY);
    }

    #[test]
    fn m11e_wt_spawner_raises_and_clamps_the_chance() {
        let (mut world, _) = flat(2);
        // A draw above the old chance skips the spawn, so the raised chance stays visible.
        let seed = seed_where(|random| random.next_int(100) > 25);
        let mut data = seeded();
        data.random = JavaRandom::new(seed);
        data.spawn_delay = TICK_DELAY;
        data.tick_delay = 1;
        data.spawn_chance = 25;
        tick(&mut world, &mut data);
        assert_eq!(data.spawn_chance, 50);
        // From 70 it clamps at 75, not 95.
        let seed = seed_where(|random| random.next_int(100) > 75);
        data.random = JavaRandom::new(seed);
        data.spawn_delay = TICK_DELAY;
        data.tick_delay = 1;
        data.spawn_chance = 70;
        tick(&mut world, &mut data);
        assert_eq!(data.spawn_chance, MAX_SPAWN_CHANCE);
    }

    #[test]
    fn m11e_wt_spawner_missing_player_is_a_success() {
        let mut world = MemoryWorld::new();
        world.seed_randoms(3, 4, 5);
        let seed = seed_where(|random| random.next_int(100) <= 50);
        let mut data = seeded();
        data.random = JavaRandom::new(seed);
        data.spawn_delay = TICK_DELAY;
        data.tick_delay = 1;
        data.spawn_chance = 50;
        // No player: spawn() reports success, so the chance goes back to the minimum.
        assert_eq!(wandering_trader_tick(&mut world, &[], &mut data), 0);
        assert_eq!(data.spawn_chance, MIN_SPAWN_CHANCE);
        assert_eq!(data.spawn_delay, DEFAULT_SPAWN_DELAY);
    }

    #[test]
    fn m11e_wt_spawner_gamerule_stops_it() {
        let (mut world, _) = flat(6);
        world.context().rules.spawn_wandering_traders = false;
        let mut data = seeded();
        data.spawn_delay = TICK_DELAY;
        data.tick_delay = 1;
        let before = data.clone();
        assert_eq!(tick(&mut world, &mut data), 0);
        assert_eq!(data.spawn_delay, before.spawn_delay);
        assert_eq!(data.spawn_chance, before.spawn_chance);
        assert_eq!(data.tick_delay, before.tick_delay);
    }

    #[test]
    fn m11e_wt_spawner_spawns_a_trader_with_two_llamas() {
        let (mut world, _) = flat(7);
        // nextInt(100) (the chance) and nextInt(10) (the gate) on the spawner stream; the
        // player pick draws from the level random.
        let seed = seed_where(|random| {
            let _ = random.next_int(100);
            random.next_int(SPAWN_ONE_IN_X_CHANCE) == 0
        });
        let mut data = seeded();
        data.random = JavaRandom::new(seed);
        data.spawn_delay = TICK_DELAY;
        data.tick_delay = 1;
        data.spawn_chance = 100;
        assert_eq!(tick(&mut world, &mut data), 1);
        assert_eq!(data.spawn_chance, MIN_SPAWN_CHANCE);
        let count = |name: &str| {
            world
                .context_ref()
                .entities
                .iter()
                .filter(|entity| crate::entity::types::type_name(entity.base.type_id) == Some(name))
                .count()
        };
        assert_eq!(count("minecraft:wandering_trader"), 1);
        assert_eq!(count("minecraft:trader_llama"), 2);
        let trader = world
            .context_ref()
            .entities
            .iter()
            .find(|entity| {
                crate::entity::types::type_name(entity.base.type_id)
                    == Some("minecraft:wandering_trader")
            })
            .map(|entity| entity.base.id)
            .unwrap();
        let trader_state = match &world.context_ref().entities.get(trader).unwrap().kind {
            EntityKind::Mob(mob) => match &mob.species {
                Species::WanderingTrader(state) => state,
                _ => panic!("not a trader"),
            },
            _ => panic!("not a mob"),
        };
        assert_eq!(trader_state.despawn_delay, DESPAWN_DELAY);
        assert_eq!(trader_state.wander_target, Some(BlockPos::new(0, 64, 0)));
        let home = match &world.context_ref().entities.get(trader).unwrap().kind {
            EntityKind::Mob(mob) => mob.mob.home,
            _ => None,
        };
        assert_eq!(home, Some((BlockPos::new(0, 64, 0), HOME_RADIUS)));
    }

    #[test]
    fn m11e_wt_spawner_spawn_cancelled_leaves_nothing() {
        use std::sync::Arc;

        use crate::hooks::HookId;
        use crate::hooks::recording::{Answer, Call, RecordingHooks};

        let (mut world, _) = flat(8);
        let hooks = Arc::new(RecordingHooks::new());
        hooks.answer(HookId::EntitySpawn, Answer::Cancel);
        world.context().hooks = hooks.clone();
        let seed = seed_where(|random| {
            let _ = random.next_int(100);
            random.next_int(SPAWN_ONE_IN_X_CHANCE) == 0
        });
        let mut data = seeded();
        data.random = JavaRandom::new(seed);
        data.spawn_delay = TICK_DELAY;
        data.tick_delay = 1;
        data.spawn_chance = 100;
        assert_eq!(tick(&mut world, &mut data), 0);
        // The attempt failed: the raised chance stays.
        assert_eq!(data.spawn_chance, MAX_SPAWN_CHANCE);
        let spawned: Vec<&str> = hooks
            .calls_of(HookId::EntitySpawn)
            .iter()
            .filter_map(|call| match call {
                Call::EntitySpawn(_, event) => Some(event.entity_type),
                _ => None,
            })
            .collect();
        assert_eq!(spawned, vec!["minecraft:wandering_trader"]);
        assert!(
            world.context_ref().entities.iter().all(|entity| {
                crate::entity::types::type_name(entity.base.type_id)
                    != Some("minecraft:wandering_trader")
            }),
            "no trader was added"
        );
    }

    #[test]
    fn m11e_wt_spawner_unloaded_chunks_fail() {
        use plank_types::ChunkPos;

        let (mut world, _) = flat(9);
        for x in -4..=3 {
            for z in -4..=3 {
                world.unload(ChunkPos::new(x, z));
            }
        }
        let seed = seed_where(|random| {
            let _ = random.next_int(100);
            random.next_int(SPAWN_ONE_IN_X_CHANCE) == 0
        });
        let mut data = seeded();
        data.random = JavaRandom::new(seed);
        data.spawn_delay = TICK_DELAY;
        data.tick_delay = 1;
        data.spawn_chance = 100;
        assert_eq!(tick(&mut world, &mut data), 0);
        assert_eq!(data.spawn_chance, MAX_SPAWN_CHANCE, "the attempt failed");
        assert!(world.context_ref().entities.iter().all(|entity| {
            !matches!(
                crate::entity::types::type_name(entity.base.type_id),
                Some("minecraft:wandering_trader" | "minecraft:trader_llama")
            )
        }));
    }

    #[test]
    fn m11e_wt_spawner_matches_the_oracle_seed_search() {
        use std::fmt::Write as _;

        use crate::loot::random::{LegacyRandom, RandomSource};

        // The oracle's setup (SpawnerGolden, fixture e3): a flat world, one player, the
        // saved data at 1200/25, a tick delay of 1, the spawner random seeded with the
        // attempt's seed and the level random with seed ^ 0x00C0_FFEE. The meeting POI only
        // moves the spawn position; the draws are the same.
        let (mut world, _) = flat(11);
        for x in -60..=60 {
            for z in -60..=60 {
                world.put(BlockPos::new(x, 63, z), stone());
            }
        }
        let trader_count = |world: &MemoryWorld| {
            world
                .context_ref()
                .entities
                .iter()
                .filter(|entity| {
                    crate::entity::types::type_name(entity.base.type_id)
                        == Some("minecraft:wandering_trader")
                })
                .count()
        };
        let fresh = |seed: i64| {
            let mut data = WanderingTraderData::new();
            data.spawn_delay = 1200;
            data.spawn_chance = 25;
            data.tick_delay = 1;
            data.random = JavaRandom::new(seed);
            data
        };
        let mut trace = String::new();
        let mut found = -1;
        for seed in 0..400 {
            let before = trader_count(&world);
            world.context().random = LegacyRandom::new(seed ^ 0x00C0_FFEE);
            let mut data = fresh(seed);
            tick(&mut world, &mut data);
            let spawned = trader_count(&world) > before;
            let _ = write!(trace, "{seed}:{} ", i32::from(spawned));
            if spawned {
                found = seed;
                break;
            }
        }
        assert_eq!(found, 10, "trace {trace}");
        assert_eq!(
            trace, "0:0 1:0 2:0 3:0 4:0 5:0 6:0 7:0 8:0 9:0 10:1 ",
            "the seed search"
        );
        // The replay: the same seed again, then the two randoms' next long.
        world.context().random = LegacyRandom::new(found ^ 0x00C0_FFEE);
        let mut data = fresh(found);
        tick(&mut world, &mut data);
        assert_eq!((data.spawn_delay, data.spawn_chance), (24000, 25));
        assert_eq!(
            format!("{:x}", data.random.next_long().cast_unsigned()),
            "d19d77cb5b54ed4c"
        );
        assert_eq!(
            format!("{:x}", world.context().random.next_long().cast_unsigned()),
            "b6d0f49dd5ddf946"
        );
    }

    #[test]
    fn m11e_wt_spawner_saved_data_keeps_unknown_keys() {
        let mut nbt = Compound::new();
        nbt.insert("spawn_delay", 600);
        nbt.insert("spawn_chance", 50);
        nbt.insert("unknown", plank_nbt::Tag::Byte(2));
        let data = WanderingTraderData::from_nbt(&nbt);
        assert_eq!((data.spawn_delay, data.spawn_chance), (600, 50));
        assert_eq!(data.to_nbt().get("unknown"), nbt.get("unknown"));
        assert_eq!(data.to_nbt().get("spawn_delay"), nbt.get("spawn_delay"));
    }
}
