//! Random ticks and the precipitation trigger over the entity-ticking chunks (M9 design D10,
//! D11; Paper's per-section model, TK §1.6.2, §1.7).
//!
//! Per entity-ticking chunk, in list order ([`super::level::random_ticks`]), with
//! `s = random_tick_speed`:
//!
//! 1. the precipitation trigger: `s` draws of `next_int(48)` from the context's
//!    [`SimpleRandom`]; each 0 picks a column with the level's [`PositionLcg`]
//!    (`getBlockRandomPos(minX, 0, minZ, 15)`) and calls [`precipitation::tick_column`];
//! 2. when `s > 0`, per section bottom to top that lists at least one randomly ticking
//!    position (checked once, before its draws): `s` draws of `next_int() & 4095`; an index
//!    below the list's current length ticks the position at that index through
//!    [`BlockBehaviour::random_tick`](crate::blocks::BlockBehaviour::random_tick), with the
//!    state read at that moment and the same [`SimpleRandom`]. There is no separate fluid
//!    random tick (Paper's MC-224294 fix: lava gets one random tick per hit).
//!
//! Each listed position is hit with probability 1/4096 per draw, so a ticking block gets
//! `s / 4096` random ticks per game tick, as in vanilla.

use plank_types::{BlockPos, ChunkPos};
use plank_world::Section;

use super::BlockWorld;
use super::precipitation;
use super::random::{PositionLcg, SimpleRandom};

/// The random-tick draw keeps the low 12 bits: an index into a 16 × 16 × 16 section.
const SECTION_INDEX_MASK: i32 = 4095;

/// Random ticks of one entity-ticking chunk with the context's randoms and
/// `random_tick_speed` (the precipitation trigger first).
pub fn tick_chunk(world: &mut dyn BlockWorld, chunk: ChunkPos) {
    let speed = world.context_ref().rules.random_tick_speed;
    let context = world.context();
    // Taken out for the chunk: the hooks receive it as an argument.
    let mut random = std::mem::take(&mut context.tick_random);
    let mut lcg = context.position_lcg;
    tick_chunk_with(world, chunk, speed, &mut random, &mut lcg);
    let context = world.context();
    context.tick_random = random;
    context.position_lcg = lcg;
}

/// [`tick_chunk`] with explicit randoms and speed. A chunk that is not loaded draws nothing.
pub fn tick_chunk_with(
    world: &mut dyn BlockWorld,
    chunk: ChunkPos,
    speed: i32,
    random: &mut SimpleRandom,
    lcg: &mut PositionLcg,
) {
    let Some((sections, min_section_y)) = world
        .chunk_at(chunk)
        .map(|c| (c.sections().len(), c.min_section_y()))
    else {
        return;
    };
    let (min_x, min_z) = (chunk.min_block_x(), chunk.min_block_z());
    for _ in 0..speed.max(0) {
        if random.next_int_bounded(48) == 0 {
            let column = lcg.block_random_pos(min_x, 0, min_z, 15);
            precipitation::tick_column(world, column.x, column.z);
        }
    }
    if speed <= 0 {
        return;
    }
    // An empty section consumes no draws: tick_section returns before its first draw. Skip
    // such sections by finding the next section with a random-tick list under one chunk
    // borrow; a tick can add a position to any section, so the scan restarts above the
    // section that was just ticked.
    let mut next = 0;
    loop {
        let Some((index, section_y)) = world.chunk_at(chunk).and_then(|c| {
            (min_section_y..)
                .take(sections)
                .enumerate()
                .skip(next)
                .find(|&(index, _)| c.sections()[index].is_randomly_ticking())
        }) else {
            return;
        };
        tick_section(world, chunk, index, section_y, speed, random);
        next = index + 1;
    }
}

/// The draws of one section (Moonrise's `optimiseRandomTick` body).
fn tick_section(
    world: &mut dyn BlockWorld,
    chunk: ChunkPos,
    index: usize,
    section_y: i32,
    speed: i32,
    random: &mut SimpleRandom,
) {
    let mut draws = speed;
    let mut first = true;
    while draws > 0 {
        // Draw until a hit while the list is borrowed; only a tick writes blocks, so the list
        // read again after each tick is the live one.
        let hit = {
            let Some(section) = world.chunk_at(chunk).and_then(|c| c.sections().get(index)) else {
                return;
            };
            let list = ticking_list(section);
            if first && list.is_empty() {
                return;
            }
            first = false;
            let mut hit = None;
            while draws > 0 {
                draws -= 1;
                // Masked to 0..4096.
                #[allow(clippy::cast_sign_loss)]
                let draw = (random.next_int() & SECTION_INDEX_MASK) as usize;
                if let Some(&location) = list.get(draw) {
                    hit = Some(location);
                    break;
                }
            }
            hit
        };
        let Some(location) = hit else {
            return;
        };
        let location = i32::from(location);
        let pos = BlockPos::new(
            chunk.min_block_x() + (location & 15),
            (section_y << 4) + ((location >> 8) & 15),
            chunk.min_block_z() + ((location >> 4) & 15),
        );
        let state = world.state(pos);
        world.behaviour().random_tick(world, state, pos, random);
    }
}

/// The section's list of randomly ticking positions (D10), as section indices
/// `(y << 8) | (z << 4) | x`, in list order: kept by [`Section`] in Paper's order (appended on a
/// write that makes a position tick, swap-removed on the opposite, rebuilt in index order when
/// the section is built from containers).
fn ticking_list(section: &Section) -> &[u16] {
    section.random_ticks()
}

/// The loop before the section scan, kept as the tests' oracle: visits every section in
/// order and lets [`tick_section`] return before the draws of an empty one.
#[cfg(test)]
fn tick_chunk_with_old(
    world: &mut dyn BlockWorld,
    chunk: ChunkPos,
    speed: i32,
    random: &mut SimpleRandom,
    lcg: &mut PositionLcg,
) {
    let Some((sections, min_section_y)) = world
        .chunk_at(chunk)
        .map(|c| (c.sections().len(), c.min_section_y()))
    else {
        return;
    };
    let (min_x, min_z) = (chunk.min_block_x(), chunk.min_block_z());
    for _ in 0..speed.max(0) {
        if random.next_int_bounded(48) == 0 {
            let column = lcg.block_random_pos(min_x, 0, min_z, 15);
            precipitation::tick_column(world, column.x, column.z);
        }
    }
    if speed <= 0 {
        return;
    }
    for (index, section_y) in (min_section_y..).take(sections).enumerate() {
        tick_section(world, chunk, index, section_y, speed, random);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use plank_data::blocks::default_state;

    use super::*;
    use crate::world::level;
    use crate::world::memory::MemoryWorld;
    use crate::world::memory::script::{Call, Scripted};

    fn wheat() -> u16 {
        let wheat = default_state("minecraft:wheat").unwrap();
        assert!(plank_data::physics::state(wheat).unwrap().random_ticks);
        wheat
    }

    fn stone() -> u16 {
        let stone = default_state("minecraft:stone").unwrap();
        assert!(!plank_data::physics::state(stone).unwrap().random_ticks);
        stone
    }

    /// The block at index `i` of the section whose lowest block Y is `y`.
    fn at_index(i: u16, y: i32) -> BlockPos {
        let i = i32::from(i);
        BlockPos::new(i & 15, y + (i >> 8), (i >> 4) & 15)
    }

    fn random_ticks(calls: Vec<Call>) -> Vec<BlockPos> {
        calls
            .into_iter()
            .filter_map(|call| match call {
                Call::RandomTick(pos) => Some(pos),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn random_draws_per_section() {
        let scripted = Scripted::leak(|_, _| false);
        let mut world = MemoryWorld::with_behaviour(scripted);
        let chunk = ChunkPos::new(0, 0);
        // Randomly ticking blocks in two sections, a non-ticking one in a third.
        world.put(BlockPos::new(3, 5, 7), wheat());
        world.put(BlockPos::new(9, 70, 1), wheat());
        world.put(BlockPos::new(0, 100, 0), stone());
        world.context().rules.random_tick_speed = 5;
        world.context().tick_random = SimpleRandom::new(77);
        tick_chunk(&mut world, chunk);
        // Five precipitation draws, then five per section with a listed position.
        let mut expected = SimpleRandom::new(77);
        for _ in 0..5 {
            expected.next_int_bounded(48);
        }
        for _ in 0..10 {
            expected.next_int();
        }
        assert_eq!(world.context_ref().tick_random, expected);

        // Speed 0 draws nothing; neither does a chunk that is not loaded.
        world.context().rules.random_tick_speed = 0;
        tick_chunk(&mut world, chunk);
        world.context().rules.random_tick_speed = 5;
        tick_chunk(&mut world, ChunkPos::new(40, 40));
        world.unload(ChunkPos::new(-1, 0));
        tick_chunk(&mut world, ChunkPos::new(-1, 0));
        assert_eq!(world.context_ref().tick_random, expected);
    }

    #[test]
    fn empty_sections_consume_no_draws() {
        // A section with no randomly ticking position returns before its `speed` draws (the
        // reason a crop field costs Plank far less than a server that draws for every section).
        let scripted = Scripted::leak(|_, _| false);
        let mut world = MemoryWorld::with_behaviour(scripted);
        let chunk = ChunkPos::new(0, 0);
        world.put(BlockPos::new(0, 0, 0), stone());
        world.context().rules.random_tick_speed = 4096;
        world.context().tick_random = SimpleRandom::new(12);
        let mut expected = SimpleRandom::new(12);
        for _ in 0..4096 {
            expected.next_int_bounded(48);
        }
        tick_chunk(&mut world, chunk);
        assert_eq!(world.context_ref().tick_random, expected);
        assert!(random_ticks(scripted.take()).is_empty());
    }

    #[test]
    fn index_past_len_no_tick() {
        let scripted = Scripted::leak(|_, _| false);
        let mut world = MemoryWorld::with_behaviour(scripted);
        // The lower half of the section at Y 64..80 ticks: list indices 0..2048, in order.
        for i in 0..2048 {
            world.put(at_index(i, 64), wheat());
        }
        world.put(at_index(3000, 64), stone());
        let speed = 64;
        world.context().rules.random_tick_speed = speed;
        world.context().tick_random = SimpleRandom::new(2024);
        tick_chunk(&mut world, ChunkPos::new(0, 0));

        let mut expected = SimpleRandom::new(2024);
        for _ in 0..speed {
            expected.next_int_bounded(48);
        }
        let hits: Vec<BlockPos> = (0..speed)
            .map(|_| expected.next_int() & SECTION_INDEX_MASK)
            .filter(|&draw| draw < 2048)
            .map(|draw| at_index(u16::try_from(draw).unwrap(), 64))
            .collect();
        assert!(!hits.is_empty() && hits.len() < 64, "{}", hits.len());
        assert_eq!(random_ticks(scripted.take()), hits);
        assert_eq!(world.context_ref().tick_random, expected);
    }

    #[test]
    fn random_tick_rate_speed_over_4096() {
        let scripted = Scripted::leak(|_, _| false);
        let mut world = MemoryWorld::with_behaviour(scripted);
        let chunk = ChunkPos::new(2, -3);
        // One section: Y -32..-16.
        let base = BlockPos::new(chunk.min_block_x(), -30, chunk.min_block_z());
        let blocks: Vec<BlockPos> = (0..8)
            .map(|i| BlockPos::new(base.x + i * 2, base.y + i, base.z + 15 - i))
            .collect();
        for &pos in &blocks {
            world.put(pos, wheat());
        }
        // 2 500 ticks at speed 1 600: 4 × 10^6 draws per block, the statistics of 10^6
        // ticks at speed 4.
        let (ticks, speed) = (2_500_u32, 1_600_i32);
        world.context().rules.random_tick_speed = speed;
        world.context().tick_random = SimpleRandom::new(99);
        for _ in 0..ticks {
            level::random_ticks(&mut world, &[chunk]);
        }
        let mut counts: HashMap<BlockPos, u32> = HashMap::new();
        for pos in random_ticks(scripted.take()) {
            *counts.entry(pos).or_default() += 1;
        }
        let draws = f64::from(ticks) * f64::from(speed);
        let p = 1.0 / 4096.0;
        let mean = draws * p;
        let sigma = (draws * p * (1.0 - p)).sqrt();
        assert_eq!(counts.len(), blocks.len());
        for pos in blocks {
            let count = f64::from(counts[&pos]);
            assert!(
                (count - mean).abs() < 5.0 * sigma,
                "{pos}: {count} random ticks, expected {mean} ± {sigma}"
            );
        }
    }

    #[test]
    fn precipitation_trigger_draw_count() {
        let mut world = MemoryWorld::new();
        let chunk = ChunkPos::new(-2, 5);
        world.put(
            BlockPos::new(chunk.min_block_x(), 64, chunk.min_block_z()),
            stone(),
        );
        let speed = 7;
        // A seed whose seven draws hit at least once.
        let (seed, hits) = (0..1_000)
            .map(|seed| {
                let mut random = SimpleRandom::new(seed);
                let hits = (0..speed)
                    .filter(|_| random.next_int_bounded(48) == 0)
                    .count();
                (seed, hits)
            })
            .find(|&(_, hits)| hits > 0)
            .unwrap();
        world.context().rules.random_tick_speed = speed;
        world.context().tick_random = SimpleRandom::new(seed);
        world.context().position_lcg = PositionLcg::new(123);
        tick_chunk(&mut world, chunk);

        // `speed` draws (no section lists a position), one column per hit.
        let mut expected = SimpleRandom::new(seed);
        for _ in 0..speed {
            expected.next_int_bounded(48);
        }
        let mut lcg = PositionLcg::new(123);
        for _ in 0..hits {
            lcg.next_value();
        }
        assert_eq!(world.context_ref().tick_random, expected);
        assert_eq!(world.context_ref().position_lcg, lcg);

        // A negative speed draws nothing.
        world.context().rules.random_tick_speed = -4;
        tick_chunk(&mut world, chunk);
        assert_eq!(world.context_ref().tick_random, expected);
        assert_eq!(world.context_ref().position_lcg, lcg);
    }

    /// The section scan against the old visit-every-section loop, with random sections and
    /// block writes from the random ticks themselves: same ticks, same draw count, same
    /// lists at the end.
    #[test]
    fn section_scan_matches_the_old_visit_order() {
        use std::sync::{Arc, Mutex};

        use crate::world::flags::UpdateFlags;

        let (wheat, stone) = (wheat(), stone());
        for seed in 0..24u64 {
            // The same content for both runs: wheat (randomly ticking) and stone in several
            // sections of the chunk.
            let mut placements = Vec::new();
            let mut r = SimpleRandom::new(i64::try_from(seed).unwrap());
            for _ in 0..20 {
                let (x, y, z) = (
                    r.next_int() & 0x0f,
                    (r.next_int() & 0x7f) - 32,
                    r.next_int() & 0x0f,
                );
                let state = if r.next_int() & 1 == 0 { wheat } else { stone };
                placements.push((BlockPos::new(x, y, z), state));
            }
            let run = |tick: fn(
                &mut dyn BlockWorld,
                ChunkPos,
                i32,
                &mut SimpleRandom,
                &mut PositionLcg,
            )| {
                let writes = Arc::new(Mutex::new(0u32));
                let counter = Arc::clone(&writes);
                let scripted = Scripted::leak(move |world, call| {
                    if let Call::RandomTick(pos) = call {
                        let mut n = counter.lock().unwrap();
                        *n += 1;
                        // Writes that add and remove list entries, also in other sections.
                        let target = match *n % 4 {
                            0 => pos,
                            1 => BlockPos::new(pos.x, pos.y + 16, pos.z),
                            2 => BlockPos::new(pos.x, pos.y - 16, pos.z),
                            _ => BlockPos::new((pos.x + 5) & 15, pos.y + 33, pos.z),
                        };
                        let state = if *n & 1 == 0 { stone } else { wheat };
                        drop(n);
                        world.set_block_default(target, state, UpdateFlags::EMPTY);
                    }
                    false
                });
                let mut world = MemoryWorld::with_behaviour(scripted);
                for &(pos, state) in &placements {
                    world.put(pos, state);
                }
                let mut random = SimpleRandom::new(i64::try_from(seed).unwrap() * 7 + 1);
                let mut lcg = PositionLcg::new(i32::try_from(seed).unwrap() + 3);
                tick(&mut world, ChunkPos::new(0, 0), 6, &mut random, &mut lcg);
                let lists: Vec<Vec<u16>> = world
                    .chunk_at(ChunkPos::new(0, 0))
                    .unwrap()
                    .sections()
                    .iter()
                    .map(|section| section.random_ticks().to_vec())
                    .collect();
                (scripted.take(), random, lcg, lists)
            };
            assert_eq!(
                run(tick_chunk_with_old),
                run(tick_chunk_with),
                "seed {seed}"
            );
        }
    }
}
