//! Mob tick benchmark (M11a, the plan's performance target; rows in `docs/benchmarks.md`).
//!
//! ```sh
//! cargo run --release -p plank-game --example mobs_bench
//! ```
//!
//! A [`MemoryWorld`] with a 200 × 200 stone floor at y 63, scattered two-block stone pillars
//! (about 4 % of the columns), and creative players on a 40-block grid (25 of them), so every
//! mob stays inside Paper's activation range and within 32 blocks of a player (no inactive
//! ticks, no `noActionTime` stall: the worst case for the AI). Creative players are never
//! targets, so nothing fights.
//!
//! Scenarios, each on a fresh world with seeded randoms:
//!
//! * `empty`: the floor and the players only (the cost of the rest of the tick);
//! * `wander_2000`: 2,000 wandering mobs, the six reference species in turn (cow, chicken,
//!   zombie, skeleton, husk, armadillo), running their own goals and brains;
//! * `wander_2000_path_200`: the same plus 200 zombies that always path: whenever a pather's
//!   navigation is done it is sent (`Navigator::move_to_pos`) to a random point 12 to 24
//!   blocks away; a failed search waits 20 ticks before the next one. Those path searches run
//!   inside the timed region;
//! * `villagers_200_near` and `villagers_200_outside`: 200 adult villagers on the same floor,
//!   with the player grid (all in range) and with one player 100 blocks beyond the floor's
//!   edge (all outside the activation range, where they still tick their brains).
//!
//! Each scenario runs 100 untimed warm-up ticks, then 400 timed ticks of
//! [`MemoryWorld::step`] (the whole tick: scheduled and random ticks, block events, the entity
//! phase, block entities). It prints the mean, median, 90th percentile and maximum milliseconds
//! per tick, the number of mob records at the end, and for the pathing scenario the share of the
//! time spent issuing paths. One thread: the entity phase runs on the level's thread.

#![allow(
    clippy::print_stdout,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::unwrap_used,
    clippy::expect_used,
    missing_docs
)]

use std::time::{Duration, Instant};

use plank_game::entity::EntityKind;
use plank_game::entity::ai::Navigator;
use plank_game::entity::mob::MobCtx;
use plank_game::entity::players::NoPlayers;
use plank_game::world::memory::MemoryWorld;
use plank_game::world::{BlockWorld, PlayerFacts};
use plank_types::{BlockPos, GameMode, Vec3};

/// Floor size in blocks (x and z from 0).
const SIZE: i32 = 200;
/// The floor's y; mobs stand at `FLOOR_Y + 1`.
const FLOOR_Y: i32 = 63;
/// Player grid spacing (keeps every point within 32 blocks of a player).
const PLAYER_GRID: i32 = 40;
const WANDERERS: usize = 2_000;
const PATHERS: usize = 200;
const WARMUP_TICKS: usize = 100;
const TIMED_TICKS: usize = 400;
/// Ticks a pather waits after a failed path search.
const RETRY_AFTER_FAILURE: u32 = 20;
/// The first player entity id (well above the ids the allocator hands to mobs).
const FIRST_PLAYER_ID: i32 = 1_000_000;

const SPECIES: [&str; 6] = [
    "minecraft:cow",
    "minecraft:chicken",
    "minecraft:zombie",
    "minecraft:skeleton",
    "minecraft:husk",
    "minecraft:armadillo",
];

/// A small deterministic generator (xorshift64*), independent of the game's randoms.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `0..n`.
    fn below(&mut self, n: u32) -> u32 {
        (((self.next() >> 32) * u64::from(n)) >> 32) as u32
    }

    /// Uniform in `[0, 1)`.
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(name).expect("block state")
}

/// The floor, the pillars and the players; returns the world and the pillar columns. With
/// `outside` the grid gives way to one player beyond the floor's edge.
fn build_world(rng: &mut Rng, outside: bool) -> (MemoryWorld, Vec<bool>) {
    let mut world = MemoryWorld::new();
    world.seed_randoms(1, 2, 3);
    let stone = state("minecraft:stone");
    let mut pillar = vec![false; (SIZE * SIZE) as usize];
    for x in 0..SIZE {
        for z in 0..SIZE {
            world.put(BlockPos::new(x, FLOOR_Y, z), stone);
            let border = x < 2 || z < 2 || x >= SIZE - 2 || z >= SIZE - 2;
            if !border && rng.below(100) < 4 {
                pillar[(x * SIZE + z) as usize] = true;
                world.put(BlockPos::new(x, FLOOR_Y + 1, z), stone);
                world.put(BlockPos::new(x, FLOOR_Y + 2, z), stone);
            }
        }
    }
    let mut id = FIRST_PLAYER_ID;
    if outside {
        let feet = Vec3::new(-99.5, f64::from(FLOOR_Y + 1), 100.5);
        let mut facts = PlayerFacts::standing(id, feet);
        facts.game_mode = GameMode::Creative;
        world.add_player(facts);
    }
    let mut x = if outside { SIZE } else { PLAYER_GRID / 2 };
    while x < SIZE {
        let mut z = PLAYER_GRID / 2;
        while z < SIZE {
            let feet = Vec3::new(
                f64::from(x) + 0.5,
                f64::from(FLOOR_Y + 1),
                f64::from(z) + 0.5,
            );
            let mut facts = PlayerFacts::standing(id, feet);
            facts.game_mode = GameMode::Creative;
            world.add_player(facts);
            id += 1;
            z += PLAYER_GRID;
        }
        x += PLAYER_GRID;
    }
    (world, pillar)
}

/// A random free column inside the floor (not a pillar), as a mob's feet position.
fn free_spot(rng: &mut Rng, pillar: &[bool]) -> Vec3 {
    loop {
        let x = 2 + rng.below((SIZE - 4) as u32) as i32;
        let z = 2 + rng.below((SIZE - 4) as u32) as i32;
        if !pillar[(x * SIZE + z) as usize] {
            return Vec3::new(
                f64::from(x) + 0.5,
                f64::from(FLOOR_Y + 1),
                f64::from(z) + 0.5,
            );
        }
    }
}

fn count_mobs(world: &mut MemoryWorld) -> usize {
    world
        .context()
        .entities
        .iter()
        .filter(|entity| matches!(entity.kind, EntityKind::Mob(_)))
        .count()
}

/// One pather's driver state.
struct Pather {
    id: i32,
    wait: u32,
}

#[derive(Default)]
struct PathStats {
    issued: u64,
    failed: u64,
    time: Duration,
}

/// Sends every pather whose navigation is done to a new random point (see the module docs).
fn drive_pathers(
    world: &mut MemoryWorld,
    pathers: &mut [Pather],
    rng: &mut Rng,
    stats: &mut PathStats,
) {
    for pather in pathers.iter_mut() {
        if pather.wait > 0 {
            pather.wait -= 1;
            continue;
        }
        let id = pather.id;
        let (pos, mut ai) = {
            let Some(entity) = world.context().entities.get_mut(id) else {
                continue;
            };
            let pos = entity.base.pos;
            let EntityKind::Mob(mob) = &mut entity.kind else {
                continue;
            };
            let Some(ai) = mob.ai.take() else {
                continue;
            };
            (pos, ai)
        };
        if ai.navigation.is_done() {
            let angle = rng.unit() * std::f64::consts::TAU;
            let dist = 12.0 + rng.unit() * 12.0;
            let tx = (pos.x + angle.cos() * dist).clamp(2.5, f64::from(SIZE) - 2.5);
            let tz = (pos.z + angle.sin() * dist).clamp(2.5, f64::from(SIZE) - 2.5);
            let mut players = NoPlayers;
            let mut cx = MobCtx {
                world: &mut *world,
                players: &mut players,
                id,
            };
            stats.issued += 1;
            if !Navigator::move_to_pos(
                &mut ai.navigation,
                &mut cx,
                tx,
                f64::from(FLOOR_Y + 1),
                tz,
                1.0,
            ) {
                stats.failed += 1;
                pather.wait = RETRY_AFTER_FAILURE;
            }
        }
        if let Some(entity) = world.context().entities.get_mut(id)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            mob.ai = Some(ai);
        }
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index]
}

fn run(name: &str, wanderers: usize, pathers: usize) {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (mut world, pillar) = build_world(&mut rng, false);
    for i in 0..wanderers {
        let pos = free_spot(&mut rng, &pillar);
        world.add_mob(SPECIES[i % SPECIES.len()], pos);
    }
    let mut drivers: Vec<Pather> = (0..pathers)
        .map(|_| {
            let pos = free_spot(&mut rng, &pillar);
            Pather {
                id: world.add_mob("minecraft:zombie", pos),
                wait: 0,
            }
        })
        .collect();
    let mut stats = PathStats::default();
    for _ in 0..WARMUP_TICKS {
        drive_pathers(&mut world, &mut drivers, &mut rng, &mut stats);
        world.step(1);
    }
    let mut stats = PathStats::default();
    let mut ticks = Vec::with_capacity(TIMED_TICKS);
    for _ in 0..TIMED_TICKS {
        let start = Instant::now();
        drive_pathers(&mut world, &mut drivers, &mut rng, &mut stats);
        let driven = start.elapsed();
        world.step(1);
        let total = start.elapsed();
        stats.time += driven;
        ticks.push(total.as_secs_f64() * 1000.0);
    }
    let mean = ticks.iter().sum::<f64>() / ticks.len() as f64;
    let mut sorted = ticks.clone();
    sorted.sort_by(f64::total_cmp);
    let mobs = count_mobs(&mut world);
    println!(
        "{name}: mean {mean:.2} ms/tick, median {:.2}, p90 {:.2}, max {:.2} ({TIMED_TICKS} ticks, {mobs} mobs at the end)",
        percentile(&sorted, 0.5),
        percentile(&sorted, 0.9),
        sorted[sorted.len() - 1],
    );
    if pathers > 0 {
        let share = stats.time.as_secs_f64() * 1000.0 / TIMED_TICKS as f64;
        println!(
            "  path searches: {} issued, {} failed, {:.2} ms/tick issuing them (inside the mean)",
            stats.issued, stats.failed, share
        );
    }
}

/// 200 villagers past their first 200 ticks. The warm-up is 200 ticks, so that the first
/// inactive wake-ups are over before the timing starts.
fn run_villagers(name: &str, outside: bool) {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (mut world, pillar) = build_world(&mut rng, outside);
    for _ in 0..200 {
        let pos = free_spot(&mut rng, &pillar);
        let id = world.add_mob("minecraft:villager", pos);
        if let Some(entity) = world.context().entities.get_mut(id) {
            entity.base.tick_count = 1000;
            entity.base.on_ground = true;
        }
    }
    for _ in 0..2 * WARMUP_TICKS {
        world.step(1);
    }
    let mut ticks: Vec<f64> = (0..TIMED_TICKS)
        .map(|_| {
            let start = Instant::now();
            world.step(1);
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    let mean = ticks.iter().sum::<f64>() / ticks.len() as f64;
    ticks.sort_by(f64::total_cmp);
    println!(
        "{name}: mean {mean:.2} ms/tick, median {:.2}, p90 {:.2}, max {:.2} ({TIMED_TICKS} ticks, {} mobs at the end)",
        percentile(&ticks, 0.5),
        percentile(&ticks, 0.9),
        ticks[ticks.len() - 1],
        count_mobs(&mut world),
    );
}

fn main() {
    // The in-memory worlds and the mob tick read dimension types and synchronized
    // registries from the official server jars.
    plank_mojang::testing::install_registries().expect("official server jar");
    run("empty", 0, 0);
    run_villagers("villagers_200_near", false);
    run_villagers("villagers_200_outside", true);
    run("wander_2000", WANDERERS, 0);
    run("wander_2000_path_200", WANDERERS, PATHERS);
}
