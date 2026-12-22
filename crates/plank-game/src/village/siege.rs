//! The village siege (M11e SP): `VillageSiege`'s state machine, setup and zombie spawns.
//!
//! The siege ticks only after dark while enemies may spawn (`!isBrightOutside &&
//! spawnEnemies`). The overworld's day clock is at the `roll_village_siege` marker (18000 of
//! the 24000-tick day) every tick, and each such tick draws `nextInt(10)`: zero sets
//! [`SiegeState::Tonight`], anything else [`SiegeState::Done`] (the draw always happens).
//! While tonight, a setup pass picks a non-spectator player in a village (the biome must not
//! be in `#minecraft:without_zombie_sieges`), draws up to ten angles (`nextFloat` each,
//! `floor(cos × 32)` and `floor(sin × 32)` from the player's block position), and keeps the
//! first whose spawn search finds a position. A `nextSpawnTime` countdown then spawns one
//! zombie every third tonight tick, up to 20; the spawn position search tries ten times
//! (`nextInt(16) - 8` on each axis, the world-surface height, a village check and the
//! monster spawn rules) and the zombie is finalized at the origin (its position before the
//! snap), yawed from the level random and added.
//!
//! Brightness and the day marker come from the level's `Environment`
//! (`sky_darken`, `day_time`): the same values the application refreshes from its clocks and
//! attributes each tick. The state is not saved, as in the source.

use plank_types::{BlockPos, Vec3};
use plank_world::HeightmapKind;

use crate::entity::EntityKind;
use crate::entity::mob::{kinds::zombie, spawn};
use crate::entity::types::type_id;
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::difficulty::DifficultyInstance;

/// The overworld day clock's period, in ticks (`minecraft:day`'s `period_ticks`).
pub const DAY_PERIOD: i64 = 24000;
/// `ClockTimeMarkers.ROLL_VILLAGE_SIEGE`: the marker's tick in the day.
pub const ROLL_VILLAGE_SIEGE: i64 = 18000;

/// `VillageSiege.State`: what tonight's siege is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SiegeState {
    /// A siege may activate tonight (the source's enum value; the field starts done).
    CanActivate,
    /// A siege was selected and is setting up or spawning.
    Tonight,
    /// No siege tonight.
    #[default]
    Done,
}

impl SiegeState {
    /// The source's enum name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::CanActivate => "SIEGE_CAN_ACTIVATE",
            Self::Tonight => "SIEGE_TONIGHT",
            Self::Done => "SIEGE_DONE",
        }
    }
}

/// The one-in-ten chance of a siege at the clock marker.
pub const SIEGE_CHANCE: i32 = 10;
/// Zombies a setup siege spawns.
pub const ZOMBIES_TO_SPAWN: i32 = 20;
/// Ticks between two zombie spawns.
pub const SPAWN_INTERVAL: i32 = 2;
/// How many angles a setup tries from the player.
pub const SETUP_ATTEMPTS: i32 = 10;
/// How many positions each angle's spawn search tries.
pub const SPAWN_ATTEMPTS: i32 = 10;
/// The distance of the spawn centre from the player.
pub const SPAWN_DISTANCE: f32 = 32.0;
/// The x/z spread around the centre of each spawn attempt (`nextInt(16) - 8`).
pub const SPAWN_SPREAD: i32 = 8;

/// The siege's per-level state (the application's spawner owns it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Siege {
    /// Tonight's state.
    pub state: SiegeState,
    /// Whether the setup pass ran.
    pub has_setup: bool,
    /// Zombies left to spawn.
    pub zombies_to_spawn: i32,
    /// Ticks to the next spawn.
    pub next_spawn_time: i32,
    /// The spawn centre.
    pub spawn: BlockPos,
}

/// `Level.isBrightOutside()`: a dimension with a day cycle whose sky darkening is under 4.
fn is_bright_outside(world: &dyn BlockWorld) -> bool {
    let environment = world.context_ref().environment;
    let fixed_time = matches!(
        environment.dimension,
        "minecraft:the_nether" | "minecraft:the_end"
    );
    !fixed_time && environment.sky_darken < 4
}

/// `ClockTimeMarker.occursAt`: the day time modulo the clock's period is the marker.
fn at_roll_marker(day_time: i64) -> bool {
    day_time.rem_euclid(DAY_PERIOD) == ROLL_VILLAGE_SIEGE
}

/// `VillageSiege.tick`: the zombies it spawned (0 or 1).
pub fn siege_tick(world: &mut dyn BlockWorld, spawn_enemies: bool, siege: &mut Siege) -> i32 {
    if is_bright_outside(world.as_dyn()) || !spawn_enemies {
        siege.state = SiegeState::Done;
        siege.has_setup = false;
        return 0;
    }
    // `isAtTimeMarker(defaultClock, ROLL_VILLAGE_SIEGE)`: the roll always draws.
    if at_roll_marker(world.context_ref().environment.day_time) {
        siege.state = if world.context().random.next_int_bounded(SIEGE_CHANCE) == 0 {
            SiegeState::Tonight
        } else {
            SiegeState::Done
        };
    }
    if siege.state == SiegeState::Done {
        return 0;
    }
    if !siege.has_setup {
        if !try_to_setup_siege(world, siege) {
            return 0;
        }
        siege.has_setup = true;
    }
    if siege.next_spawn_time > 0 {
        siege.next_spawn_time -= 1;
        return 0;
    }
    siege.next_spawn_time = SPAWN_INTERVAL;
    if siege.zombies_to_spawn <= 0 {
        siege.state = SiegeState::Done;
        return 0;
    }
    siege.zombies_to_spawn -= 1;
    i32::from(try_spawn(world, siege))
}

/// Tries the setup angles from a village centre, recording each attempt's spawn centre.
fn try_setup_angles(world: &mut dyn BlockWorld, siege: &mut Siege, village_centre: BlockPos) {
    for _try in 0..SETUP_ATTEMPTS {
        // One angle draw per attempt, taken before both of its offsets.
        let angle = world.context().random.next_float() * std::f32::consts::TAU;
        // `Mth.cos`/`Mth.sin` are the sine table, then `Mth.floor` of the float product.
        let eastward = floor_f32(crate::util::mth::cos(angle) * SPAWN_DISTANCE);
        let southward = floor_f32(crate::util::mth::sin(angle) * SPAWN_DISTANCE);
        siege.spawn = BlockPos::new(
            village_centre.x + eastward,
            village_centre.y,
            village_centre.z + southward,
        );
        if find_random_spawn_pos(world, siege.spawn).is_some() {
            siege.next_spawn_time = 0;
            siege.zombies_to_spawn = ZOMBIES_TO_SPAWN;
            break;
        }
    }
}

/// `VillageSiege.tryToSetupSiege`: the first player in a village whose spawn search finds a
/// position starts tonight's siege; true once an eligible player was found (even when all
/// ten angles fail, as in the source), false when there is none.
fn try_to_setup_siege(world: &mut dyn BlockWorld, siege: &mut Siege) -> bool {
    for player in world.players().to_vec() {
        if player.spectator {
            continue;
        }
        let at = player_block(&player);
        // The biome is only consulted for a player standing in a village.
        if !is_village(world, at) {
            continue;
        }
        if biome_in_tag(world, at, "minecraft:without_zombie_sieges") {
            continue;
        }
        try_setup_angles(world, siege, at);
        // The first eligible player ends the search, even when every angle failed.
        return true;
    }
    false
}

/// `Mth.floor(float)`: the floor as an int.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a coordinate inside the world"
)]
fn floor_f32(value: f32) -> i32 {
    value.floor() as i32
}

/// `VillageSiege.trySpawn`: one zombie at a found position, finalized before its snap.
fn try_spawn(world: &mut dyn BlockWorld, siege: &Siege) -> bool {
    let Some(pos) = find_random_spawn_pos(world, siege.spawn) else {
        return false;
    };
    let Some(zombie_type) = type_id("minecraft:zombie") else {
        return false;
    };
    // `new Zombie(level)`: the constructor draws from the entity random, at the origin.
    let mut entity = spawn::create(world, zombie_type, Vec3::ZERO);
    // `level.getCurrentDifficultyAt(zombie.blockPosition())`: before the snap, the origin.
    let difficulty = DifficultyInstance::at(world.as_dyn(), BlockPos::new(0, 0, 0));
    spawn::finalize_with(
        world,
        &mut entity,
        SpawnReason::VillageInvasion,
        &mut spawn::SpawnGroupData::default(),
        difficulty,
    );
    let yaw = world.context().random.next_float() * 360.0;
    // `snapTo(spawnPos.x, spawnPos.y, spawnPos.z, yaw, 0.0F)`, the bottom centre.
    entity.base.pos = pos;
    entity.base.old_pos = pos;
    entity.base.yaw = yaw;
    entity.base.old_yaw = yaw;
    entity.base.pitch = 0.0;
    entity.base.old_pitch = 0.0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = yaw;
        mob.mob.body.body_yaw = yaw;
    }
    spawn::add_mob(world, entity, SpawnReason::VillageInvasion).is_some()
}

/// `VillageSiege.findRandomSpawnPos`: ten attempts around `centre` (each draws x before
/// z, then takes the world-surface height) until one lands in a village and passes the
/// monster spawn rules.
fn find_random_spawn_pos(world: &mut dyn BlockWorld, centre: BlockPos) -> Option<Vec3> {
    let zombie_type = type_id("minecraft:zombie")?;
    for _try in 0..SPAWN_ATTEMPTS {
        let random = &mut world.context().random;
        // Draw order matters: x first, then z, and the height only after both.
        let trial_x = centre.x + random.next_int_bounded(16) - SPAWN_SPREAD;
        let trial_z = centre.z + random.next_int_bounded(16) - SPAWN_SPREAD;
        let ground_y = height(world.as_dyn(), trial_x, trial_z);
        let trial = BlockPos::new(trial_x, ground_y, trial_z);
        // The village test comes first and short-circuits the spawn rules.
        if !is_village(world, trial) {
            continue;
        }
        if zombie::check_monster_spawn_rules(world, zombie_type, trial) {
            return Some(Vec3::new(
                f64::from(trial.x) + 0.5,
                f64::from(trial.y),
                f64::from(trial.z) + 0.5,
            ));
        }
    }
    None
}

/// `ServerLevel.isVillage(pos)`: a village point within one section.
fn is_village(world: &mut dyn BlockWorld, pos: BlockPos) -> bool {
    world
        .poi_manager()
        .is_some_and(|poi| poi.is_close_to_village(pos, 1))
}

/// Whether the biome at `pos` is in the registry tag `tag`.
fn biome_in_tag(world: &dyn BlockWorld, pos: BlockPos, tag: &str) -> bool {
    let biome = crate::environment::biome_zoom::biome_at(world.as_dyn(), pos);
    plank_data::tags::registry_tag("minecraft:worldgen/biome", tag)
        .is_some_and(|tag| tag.contains(biome))
}

/// The player's `blockPosition`.
fn player_block(player: &crate::world::PlayerFacts) -> BlockPos {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor of the coordinate"
    )]
    BlockPos::new(
        player.feet.x.floor() as i32,
        player.feet.y.floor() as i32,
        player.feet.z.floor() as i32,
    )
}

/// `Level.getHeight(WORLD_SURFACE, x, z)`: the Y above the column's highest non-air block,
/// from the chunk's heightmap (a freshly primed one while the stored ones are stale); the
/// minimum Y when the chunk is not loaded; sea level + 1 outside the horizontal world limit.
pub(crate) fn height(world: &dyn BlockWorld, x: i32, z: i32) -> i32 {
    if !world
        .world_border()
        .is_within_bounds(f64::from(x), f64::from(z))
    {
        return world.context_ref().environment.sea_level + 1;
    }
    let Some(chunk) = world.chunk_at(plank_types::ChunkPos::new(x >> 4, z >> 4)) else {
        return world.min_y();
    };
    #[allow(clippy::cast_sign_loss)]
    let index = ((x & 15) | ((z & 15) << 4)) as usize;
    let kind = HeightmapKind::WorldSurface;
    let stored = match chunk.heightmaps().get(kind) {
        Some(map) if !chunk.heightmaps_stale() => map.get(index),
        _ => chunk.primed_heightmap(kind).get(index),
    };
    chunk.min_y() + i32::try_from(stored).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::float_cmp,
        clippy::cast_possible_truncation,
        reason = "test data"
    )]

    use std::fmt::Write as _;
    use std::sync::Arc;

    use plank_types::Vec3;

    use super::*;
    use crate::hooks::HookId;
    use crate::hooks::recording::{Answer, Call, RecordingHooks};
    use crate::loot::random::LegacyRandom;
    use crate::village::poi::PoiKind;
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryWorld;

    fn stone() -> u16 {
        plank_data::blocks::default_state("minecraft:stone").unwrap()
    }

    /// A stone floor at y 63 under the origin area, one player at the origin and seeded
    /// randoms.
    fn flat(seed: i64) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        for x in -40..=40 {
            for z in -40..=40 {
                world.put(BlockPos::new(x, 63, z), stone());
            }
        }
        world.add_player(PlayerFacts::standing(1, Vec3::new(0.5, 64.0, 0.5)));
        world.seed_randoms(seed, seed + 1000, seed + 2000);
        world
    }

    /// Adds an occupied meeting point.
    fn bell(world: &mut MemoryWorld, pos: BlockPos) {
        world.poi_mut().add(pos, PoiKind::Meeting);
        assert!(
            world
                .poi_mut()
                .take(|kind| kind == PoiKind::Meeting, |_, _| true, pos, 2, 0)
                .is_some()
        );
    }

    /// The oracle's village: a 5×5 grid of occupied meeting points, 16 blocks apart.
    fn village(world: &mut MemoryWorld) {
        for dx in (-32..=32).step_by(16) {
            for dz in (-32..=32).step_by(16) {
                bell(world, BlockPos::new(8 + dx, 64, 8 + dz));
            }
        }
    }

    /// A night level: dark sky, the day clock off the roll marker unless `marker`.
    fn night(world: &mut MemoryWorld, marker: bool) {
        let environment = &mut world.context().environment;
        environment.sky_darken = 11;
        environment.day_time = if marker { ROLL_VILLAGE_SIEGE } else { 20000 };
        environment.difficulty = 2;
    }

    fn zombie_ids(world: &MemoryWorld) -> Vec<i32> {
        let zombie = type_id("minecraft:zombie").unwrap();
        world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| entity.base.type_id == zombie)
            .map(|entity| entity.base.id)
            .collect()
    }

    #[test]
    fn m11e_sp_siege_midnight_roll_always_draws() {
        let mut world = flat(1);
        village(&mut world);
        night(&mut world, true);
        // A seed whose roll is not zero still consumes the draw.
        let seed = (1000..2000)
            .find(|&seed| LegacyRandom::new(seed).next_int_bounded(SIEGE_CHANCE) != 0)
            .unwrap();
        world.context().random = LegacyRandom::new(seed);
        let mut siege = Siege::default();
        siege_tick(&mut world, true, &mut siege);
        assert_eq!(siege.state, SiegeState::Done);
        let mut replay = LegacyRandom::new(seed);
        let _ = replay.next_int_bounded(SIEGE_CHANCE);
        assert_eq!(world.context().random.next_int(), replay.next_int());
    }

    #[test]
    fn m11e_sp_siege_midnight_roll_can_start_tonight() {
        let mut world = flat(2);
        village(&mut world);
        night(&mut world, true);
        let seed = (1000..2000)
            .find(|&seed| LegacyRandom::new(seed).next_int_bounded(SIEGE_CHANCE) == 0)
            .unwrap();
        world.context().random = LegacyRandom::new(seed);
        let mut siege = Siege::default();
        siege_tick(&mut world, true, &mut siege);
        assert_eq!(siege.state, SiegeState::Tonight);
        assert!(siege.has_setup);
        assert_eq!(siege.zombies_to_spawn, ZOMBIES_TO_SPAWN - 1);
        assert_eq!(siege.next_spawn_time, SPAWN_INTERVAL);
    }

    #[test]
    fn m11e_sp_siege_day_control_draws_nothing() {
        let mut world = flat(3);
        village(&mut world);
        world.context().environment.sky_darken = 0;
        world.context().environment.day_time = 6000;
        world.context().random = LegacyRandom::new(0);
        let mut siege = Siege::default();
        assert_eq!(siege_tick(&mut world, true, &mut siege), 0);
        assert_eq!(siege.state, SiegeState::Done);
        // The oracle's `S siege_day` line: the fresh LegacyRandom(0)'s first nextLong.
        assert_eq!(
            format!("{:x}", world.context().random.next_long().cast_unsigned()),
            "bb20b45fd4d95138"
        );
    }

    #[test]
    fn m11e_sp_siege_setup_sets_the_center_and_spawns() {
        let mut world = flat(4);
        village(&mut world);
        night(&mut world, false);
        world.context().random = LegacyRandom::new(1234);
        // Pre-set tonight so the roll is skipped (the clock is not at the marker).
        let mut siege = Siege {
            state: SiegeState::Tonight,
            ..Siege::default()
        };
        siege_tick(&mut world, true, &mut siege);
        assert!(siege.has_setup);
        assert_eq!(siege.spawn.y, 64, "the center keeps the player's Y");
        assert!(siege.spawn.x.abs() <= 32 && siege.spawn.z.abs() <= 32);
        assert_eq!(siege.next_spawn_time, SPAWN_INTERVAL);
        assert_eq!(siege.zombies_to_spawn, ZOMBIES_TO_SPAWN - 1);
    }

    #[test]
    fn m11e_sp_siege_no_village_returns_before_setup() {
        let mut world = flat(5);
        night(&mut world, false);
        world.context().random = LegacyRandom::new(55);
        let mut siege = Siege {
            state: SiegeState::Tonight,
            ..Siege::default()
        };
        assert_eq!(siege_tick(&mut world, true, &mut siege), 0);
        assert!(!siege.has_setup);
        assert_eq!(siege.zombies_to_spawn, 0);
        // No eligible player: no draw at all (no angles, no spawn search).
        assert_eq!(
            world.context().random.next_int(),
            LegacyRandom::new(55).next_int()
        );
    }

    #[test]
    fn m11e_sp_siege_biome_without_sieges_blocks_setup() {
        let mut world = flat(6);
        village(&mut world);
        night(&mut world, false);
        let tagged = plank_data::tags::registry_tag(
            "minecraft:worldgen/biome",
            "minecraft:without_zombie_sieges",
        )
        .unwrap()
        .ids[0];
        world.fill_biome(tagged);
        world.context().random = LegacyRandom::new(66);
        let mut siege = Siege {
            state: SiegeState::Tonight,
            ..Siege::default()
        };
        assert_eq!(siege_tick(&mut world, true, &mut siege), 0);
        assert!(!siege.has_setup);
        assert_eq!(
            world.context().random.next_int(),
            LegacyRandom::new(66).next_int()
        );
    }

    #[test]
    fn m11e_sp_siege_skips_a_spectator_player() {
        let mut world = flat(9);
        village(&mut world);
        let mut players = world.players().to_vec();
        players[0].spectator = true;
        world.set_players(players);
        night(&mut world, false);
        world.context().random = LegacyRandom::new(99);
        let mut siege = Siege {
            state: SiegeState::Tonight,
            ..Siege::default()
        };
        assert_eq!(siege_tick(&mut world, true, &mut siege), 0);
        assert!(!siege.has_setup, "a spectator never starts the setup");
        assert_eq!(
            world.context().random.next_int(),
            LegacyRandom::new(99).next_int(),
            "no angle or spawn-search draw is made for a spectator"
        );
    }

    #[test]
    fn m11e_sp_siege_spawns_one_zombie_per_third_tonight_tick() {
        let mut world = flat(7);
        village(&mut world);
        night(&mut world, false);
        world.context().random = LegacyRandom::new(77);
        let mut siege = Siege {
            state: SiegeState::Tonight,
            has_setup: true,
            zombies_to_spawn: 3,
            next_spawn_time: 0,
            spawn: BlockPos::new(0, 64, 0),
        };
        siege_tick(&mut world, true, &mut siege);
        assert_eq!((siege.zombies_to_spawn, siege.next_spawn_time), (2, 2));
        siege_tick(&mut world, true, &mut siege);
        assert_eq!((siege.zombies_to_spawn, siege.next_spawn_time), (2, 1));
        siege_tick(&mut world, true, &mut siege);
        assert_eq!((siege.zombies_to_spawn, siege.next_spawn_time), (2, 0));
        siege_tick(&mut world, true, &mut siege);
        assert_eq!((siege.zombies_to_spawn, siege.next_spawn_time), (1, 2));
        assert_eq!(zombie_ids(&world).len(), 2, "two spawns happened");
    }

    #[test]
    fn m11e_sp_siege_spawn_cancelled_keeps_the_attempt() {
        let mut world = flat(8);
        village(&mut world);
        night(&mut world, false);
        let hooks = Arc::new(RecordingHooks::new());
        hooks.answer(HookId::EntitySpawn, Answer::Cancel);
        world.context().hooks = hooks.clone();
        world.context().random = LegacyRandom::new(88);
        let mut siege = Siege {
            state: SiegeState::Tonight,
            has_setup: true,
            zombies_to_spawn: 3,
            next_spawn_time: 0,
            spawn: BlockPos::new(0, 64, 0),
        };
        assert_eq!(siege_tick(&mut world, true, &mut siege), 0);
        assert_eq!(siege.zombies_to_spawn, 2, "the attempt counts");
        assert!(zombie_ids(&world).is_empty());
        let calls = hooks.calls_of(HookId::EntitySpawn);
        assert!(!calls.is_empty());
        match calls[0] {
            Call::EntitySpawn(_, event) => {
                assert_eq!(event.entity_type, "minecraft:zombie");
                assert_eq!(event.reason, SpawnReason::VillageInvasion);
            }
            ref other => panic!("unexpected {other:?}"),
        }
    }

    // --- the oracle -------------------------------------------------------------------------

    /// The oracle fixture (`SpawnerGolden`, fixture `e3_spawner`) as a `MemoryWorld`: the real
    /// flat terrain stands at fixture y -124 (absolute -60, solid at -61), the player and the
    /// 5×5 occupied meeting points at their relative positions plus the origin 64, and the
    /// level random at `seed`.
    fn oracle_world(seed: i64) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        for x in 20..=120 {
            for z in 20..=120 {
                world.put(BlockPos::new(x, -61, z), stone());
            }
        }
        world.add_player(PlayerFacts::standing(1, Vec3::new(72.5, -60.0, 72.5)));
        for dx in (-32..=32).step_by(16) {
            for dz in (-32..=32).step_by(16) {
                bell(&mut world, BlockPos::new(72 + dx, -60, 72 + dz));
            }
        }
        let environment = &mut world.context().environment;
        environment.sky_darken = 11;
        environment.day_time = ROLL_VILLAGE_SIEGE;
        environment.difficulty = 2;
        world.seed_randoms(0, seed, 0);
        world
    }

    #[test]
    fn m11e_sp_siege_matches_the_oracle() {
        let mut world = oracle_world(0);
        let mut siege = Siege::default();
        let mut trace = String::new();
        let mut zombie_count = 0usize;
        for t in 0..400 {
            siege_tick(&mut world, true, &mut siege);
            let zombies = zombie_ids(&world).len();
            if t % 20 == 0 || zombies > 0 {
                if t % 20 == 0 {
                    let _ = write!(trace, "{t}:state{}:z{zombies} ", siege.state.name());
                }
                zombie_count = zombies;
            }
            if zombie_count >= 4 {
                break;
            }
        }
        // `S siege seed=0 ticks=400 night=true bright=false state=SIEGE_TONIGHT
        // zombiesToSpawn=16 nextSpawnTime=2 spawn=87,-60,44 lr=b4375bdc374915c4
        // trace=0:stateSIEGE_TONIGHT:z1 20:stateSIEGE_DONE:z1 40:stateSIEGE_DONE:z1
        // 60:stateSIEGE_DONE:z2 80:stateSIEGE_DONE:z3 100:stateSIEGE_DONE:z3 `
        assert_eq!(siege.state, SiegeState::Tonight);
        assert_eq!(siege.zombies_to_spawn, 16);
        assert_eq!(siege.next_spawn_time, 2);
        assert_eq!(siege.spawn, BlockPos::new(87, -60, 44));
        assert_eq!(
            format!("{:x}", world.context().random.next_long().cast_unsigned()),
            "b4375bdc374915c4"
        );
        assert_eq!(
            trace,
            "0:stateSIEGE_TONIGHT:z1 20:stateSIEGE_DONE:z1 40:stateSIEGE_DONE:z1 \
             60:stateSIEGE_DONE:z2 80:stateSIEGE_DONE:z3 100:stateSIEGE_DONE:z3 "
        );
        // `Z siege pos=...` in oracle order (creation order), relative to the origin 64:
        // 24,-124,-13 / 20,-124,-19 / 28,-124,-21 / 17,-124,-28, with yaw, baby and health.
        let rows: Vec<(BlockPos, f32, bool, f32)> = zombie_ids(&world)
            .into_iter()
            .map(|id| {
                let entity = world.context_ref().entities.get(id).unwrap();
                let EntityKind::Mob(mob) = &entity.kind else {
                    panic!("not a mob")
                };
                (
                    entity.base.block_pos(),
                    entity.base.yaw,
                    mob.is_baby(),
                    mob.living.health,
                )
            })
            .collect();
        assert_eq!(
            rows.iter().map(|row| row.0).collect::<Vec<_>>(),
            [
                BlockPos::new(88, -60, 51),
                BlockPos::new(84, -60, 45),
                BlockPos::new(92, -60, 43),
                BlockPos::new(81, -60, 36),
            ]
        );
        assert_eq!(
            rows.iter()
                .map(|row| format!("{:x}", row.1.to_bits()))
                .collect::<Vec<_>>(),
            ["3eff9600", "4399cec4", "432e1f0b", "4346e41e"]
        );
        assert_eq!(
            rows.iter().map(|row| row.2).collect::<Vec<_>>(),
            [false, false, true, false]
        );
        assert!(rows.iter().all(|row| row.3 == 20.0));
    }
}
