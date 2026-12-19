//! Scheduled ticks in chunk NBT (`block_ticks`, `fluid_ticks`; M7 design D9, M9 design D3)
//! through the chunk codec, against the golden fixtures.
//!
//! * Paper's tick lists load into the chunk's tick containers as pending lists, typed by
//!   numeric registry ids, and save back unchanged (compared tick by tick).
//! * Ticks vanilla would not load (unknown ids, positions in other chunks, non-compound
//!   elements) are gone after a load; priorities are clamped like `TickPriority.byValue`; a
//!   tick whose id has no name is left out when saving.
//! * Saving writes each container's pack: pending ticks as loaded, then queued ticks by
//!   sub-tick with `t = trigger − game time`.

// Helpers outside `#[test]` functions fail loudly, like the tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;

use plank_anvil::codec::ticks::{self, SavedTick, TickKind};
use plank_anvil::codec::{CodecContext, decode_chunk, encode_chunk};
use plank_data::dimension::{DimensionType, dimension_type};
use plank_nbt::{Compound, Tag};
use plank_ports::ChunkLoadResult;
use plank_types::{BlockPos, ChunkPos};
use plank_world::{Chunk, ScheduledTick};

fn dimension(name: &str) -> &'static DimensionType {
    plank_mojang::testing::install_registries().expect("official server jar");
    dimension_type(name).unwrap()
}

fn ctx(dimension: &'static DimensionType) -> CodecContext<'static> {
    CodecContext {
        dimension,
        source: Path::new("fixture"),
    }
}

fn overworld() -> CodecContext<'static> {
    ctx(dimension("minecraft:overworld"))
}

fn fixture_root(name: &str) -> Compound {
    let bytes = common::read_fixture(&format!("chunks/{name}")).unwrap();
    common::record_nbt(&bytes).unwrap()
}

fn loaded(result: ChunkLoadResult) -> Chunk {
    match result {
        ChunkLoadResult::Loaded(chunk) => *chunk,
        other => panic!("expected a FULL chunk, got {other:?}"),
    }
}

/// The flat fixture's chunk (0, 0) with the given tick lists.
fn flat_with(block_ticks: Vec<Tag>, fluid_ticks: Vec<Tag>) -> Chunk {
    let mut root = fixture_root("flat.full.0.0");
    root.insert("block_ticks", Tag::List(block_ticks));
    root.insert("fluid_ticks", Tag::List(fluid_ticks));
    loaded(decode_chunk(root, ChunkPos::new(0, 0), &overworld()))
}

fn tick(id: &str, pos: [i32; 3], t: i32, p: i32) -> Tag {
    Tag::Compound(
        Compound::new()
            .with("i", id)
            .with("x", pos[0])
            .with("y", pos[1])
            .with("z", pos[2])
            .with("t", t)
            .with("p", p),
    )
}

fn block(name: &str) -> u32 {
    TickKind::Block.id_of(name).unwrap()
}

fn fluid(name: &str) -> u32 {
    TickKind::Fluid.id_of(name).unwrap()
}

fn saved(kind: u32, pos: [i32; 3], delay: i32, priority: i32) -> SavedTick {
    SavedTick {
        kind,
        pos: BlockPos::new(pos[0], pos[1], pos[2]),
        delay,
        priority,
        flowing: false,
    }
}

fn queued(kind: u32, pos: [i32; 3], trigger: i64, priority: i32, order: i64) -> ScheduledTick {
    ScheduledTick {
        kind,
        pos: BlockPos::new(pos[0], pos[1], pos[2]),
        trigger_tick: trigger,
        priority,
        sub_tick_order: order,
        flowing: false,
    }
}

#[test]
fn paper_tick_lists_round_trip() {
    let mut seen = 0;
    for (fixture, dim, pos) in [
        (
            "nether.full.0.0",
            "minecraft:the_nether",
            ChunkPos::new(0, 0),
        ),
        (
            "terrain.full.0.-8",
            "minecraft:overworld",
            ChunkPos::new(0, -8),
        ),
        (
            "terrain.full.2.1",
            "minecraft:overworld",
            ChunkPos::new(2, 1),
        ),
        ("flat.full.0.0", "minecraft:overworld", ChunkPos::new(0, 0)),
    ] {
        let root = fixture_root(fixture);
        let context = ctx(dimension(dim));
        let chunk = loaded(decode_chunk(root.clone(), pos, &context));
        let encoded = encode_chunk(&chunk, 0, &context).unwrap();
        for kind in [TickKind::Block, TickKind::Fluid] {
            let stored = root.list(kind.key()).unwrap_or_default();
            let before = ticks::read(root.get(kind.key()), pos, kind);
            // Paper only saves ticks vanilla loads again.
            assert_eq!(before.len(), stored.len(), "{fixture} {}", kind.key());
            // They are the chunk's pending ticks, nothing queued.
            let list = match kind {
                TickKind::Block => &chunk.scheduled_ticks().blocks,
                TickKind::Fluid => &chunk.scheduled_ticks().fluids,
            };
            assert_eq!(list.loaded(), before.as_slice(), "{fixture} {}", kind.key());
            assert!(list.peek().is_none());
            let after = ticks::read(encoded.get(kind.key()), pos, kind);
            assert_eq!(after, before, "{fixture} {}", kind.key());
            seen += before.len();
        }
    }
    assert!(seen > 0, "the fixtures hold scheduled ticks");
}

#[test]
fn ticks_round_trip_numeric_ids() {
    let chunk = flat_with(
        vec![
            tick("minecraft:sand", [3, -60, 4], 2, 0),
            tick("repeater", [5, -60, 4], -1, -1),
            tick("minecraft:oak_leaves", [6, -59, 4], 1, 0),
        ],
        vec![
            tick("minecraft:water", [0, -60, 0], 5, 0),
            tick("minecraft:flowing_water", [0, -60, 1], 5, 0),
            tick("minecraft:flowing_lava", [1, -60, 1], 30, 0),
        ],
    );
    let lists = chunk.scheduled_ticks();
    // In memory the types are canonical registry ids: `minecraft:block` for block ticks and
    // `minecraft:fluid` for fluid ticks (26.3's flowing names fold into water/lava).
    let block_ids: Vec<u32> = lists.blocks.loaded().iter().map(|t| t.kind).collect();
    assert_eq!(
        block_ids,
        [
            block("minecraft:sand"),
            block("minecraft:repeater"),
            block("minecraft:oak_leaves")
        ]
    );
    let sand_state = plank_data::blocks::default_state("minecraft:sand").unwrap();
    let sand_index = plank_data::blocks::block_index(sand_state).unwrap();
    assert_eq!(block_ids[0], u32::try_from(sand_index).unwrap());
    let water = fluid("minecraft:water");
    let lava = fluid("minecraft:lava");
    assert_eq!(fluid("minecraft:flowing_water"), water);
    assert_eq!(fluid("minecraft:flowing_lava"), lava);
    let fluid_ids: Vec<u32> = lists.fluids.loaded().iter().map(|t| t.kind).collect();
    assert_eq!(fluid_ids, [water, water, lava]);
    assert!(lists.fluids.has(BlockPos::new(0, -60, 0), water));
    assert!(lists.fluids.has(BlockPos::new(0, -60, 1), water));

    // Back to names, in order, unchanged.
    let encoded = encode_chunk(&chunk, 1234, &overworld()).unwrap();
    assert_eq!(
        encoded.get("block_ticks"),
        Some(&Tag::List(vec![
            tick("minecraft:sand", [3, -60, 4], 2, 0),
            tick("minecraft:repeater", [5, -60, 4], -1, -1),
            tick("minecraft:oak_leaves", [6, -59, 4], 1, 0),
        ]))
    );
    assert_eq!(
        encoded.get("fluid_ticks"),
        Some(&Tag::List(vec![
            tick("minecraft:water", [0, -60, 0], 5, 0),
            tick("minecraft:flowing_water", [0, -60, 1], 5, 0),
            tick("minecraft:flowing_lava", [1, -60, 1], 30, 0),
        ]))
    );
    // And loading the saved chunk gives the same containers.
    let again = loaded(decode_chunk(encoded, ChunkPos::new(0, 0), &overworld()));
    assert_eq!(again.scheduled_ticks(), chunk.scheduled_ticks());
}

#[test]
fn unknown_tick_ids_dropped() {
    let pos = ChunkPos::new(0, 0);
    let mut chunk = flat_with(
        vec![
            tick("minecraft:sand", [3, -60, 4], 2, 0),
            tick("minecraft:no_such_block", [3, -60, 5], 2, 0),
            tick("Minecraft:Sand", [3, -60, 6], 2, 0),
            tick("minecraft:sand", [16, -60, 4], 2, 0),
            tick("gravel", [3, -59, 4], 1, -7),
            Tag::String("junk".into()),
        ],
        vec![
            tick("minecraft:water", [0, -60, 0], 5, 0),
            tick("minecraft:stone", [0, -60, 1], 5, 0),
            tick("minecraft:no_such_fluid", [0, -60, 2], 5, 0),
        ],
    );
    assert!(!chunk.is_unsaved());
    assert_eq!(chunk.scheduled_ticks().blocks.len(), 2);
    assert_eq!(chunk.scheduled_ticks().fluids.len(), 1);
    // Ids the registries cannot name (only possible in memory) are left out when saving.
    let ticks = chunk.scheduled_ticks_mut();
    ticks
        .blocks
        .schedule(queued(u32::MAX, [1, -60, 1], 10, 0, 0));
    ticks
        .fluids
        .schedule(queued(u32::MAX, [1, -60, 1], 10, 0, 1));
    assert_eq!(chunk.scheduled_ticks().blocks.len(), 3);
    let encoded = encode_chunk(&chunk, 0, &overworld()).unwrap();
    assert_eq!(
        encoded.get("block_ticks"),
        Some(&Tag::List(vec![
            tick("minecraft:sand", [3, -60, 4], 2, 0),
            tick("minecraft:gravel", [3, -59, 4], 1, -3),
        ]))
    );
    assert_eq!(
        encoded.get("fluid_ticks"),
        Some(&Tag::List(vec![tick("minecraft:water", [0, -60, 0], 5, 0)]))
    );
    assert_eq!(
        ticks::read(encoded.get("block_ticks"), pos, TickKind::Block).len(),
        2
    );
}

#[test]
fn missing_lists_are_written_empty() {
    let pos = ChunkPos::new(0, 0);
    let mut root = fixture_root("flat.full.0.0");
    root.remove("block_ticks");
    root.remove("fluid_ticks");
    let context = overworld();
    let chunk = loaded(decode_chunk(root, pos, &context));
    assert!(chunk.scheduled_ticks().is_empty());
    let encoded = encode_chunk(&chunk, 0, &context).unwrap();
    assert_eq!(encoded.get("block_ticks"), Some(&Tag::List(Vec::new())));
    assert_eq!(encoded.get("fluid_ticks"), Some(&Tag::List(Vec::new())));
}

#[test]
fn scheduled_ticks_follow_the_pending_ones() {
    let mut chunk = flat_with(
        vec![
            tick("minecraft:sand", [1, -60, 0], 5, 0),
            tick("minecraft:sand", [1, -60, 0], 7, 0),
        ],
        Vec::new(),
    );
    let sand = block("minecraft:sand");
    let gravel = block("minecraft:gravel");
    let blocks = &mut chunk.scheduled_ticks_mut().blocks;
    // A pending key blocks a new tick of the same type; another type is taken.
    assert!(!blocks.schedule(queued(sand, [1, -60, 0], 105, 0, 3)));
    assert!(blocks.schedule(queued(gravel, [1, -60, 0], 105, 0, 4)));
    assert!(blocks.schedule(queued(sand, [2, -60, 0], 99, 0, 2)));
    // Saved at game time 100: both duplicates as loaded, then the queue by sub-tick.
    let encoded = encode_chunk(&chunk, 100, &overworld()).unwrap();
    assert_eq!(
        ticks::read(
            encoded.get("block_ticks"),
            ChunkPos::new(0, 0),
            TickKind::Block
        ),
        [
            saved(sand, [1, -60, 0], 5, 0),
            saved(sand, [1, -60, 0], 7, 0),
            saved(sand, [2, -60, 0], -1, 0),
            saved(gravel, [1, -60, 0], 5, 0),
        ]
    );
}

#[test]
fn unpacked_ticks_save_from_the_queue() {
    // Spike S8's chunk F: pending ticks with t −1, −2, −2, 0, 1, 2 (priorities −1 for the
    // repeaters), unpacked when the chunk starts block ticking at game time 300.
    let repeater = block("minecraft:repeater");
    let farmland = block("minecraft:farmland");
    let pending = [
        (repeater, [3, -60, 3], -1, -1),
        (farmland, [9, -61, 3], -2, 0),
        (farmland, [6, -61, 3], -2, 0),
        (farmland, [6, -61, 6], 0, 0),
        (farmland, [9, -61, 6], 1, 0),
        (repeater, [3, -60, 6], 2, -1),
    ];
    let mut chunk = flat_with(
        pending
            .iter()
            .map(|&(id, pos, t, p)| {
                let name = TickKind::Block.name_of(id).unwrap();
                tick(name, pos, t, p)
            })
            .collect(),
        vec![tick("minecraft:water", [12, -60, 12], 2, 0)],
    );
    chunk.scheduled_ticks_mut().unpack(300);
    let ticks = chunk.scheduled_ticks();
    assert!(ticks.blocks.loaded().is_empty());
    // Every unpacked tick with t <= 0 is due at 300; the first to run is the most overdue.
    let head = ticks.blocks.peek().unwrap();
    assert_eq!((head.trigger_tick, head.sub_tick_order), (298, -5));
    assert_eq!(ticks.fluids.peek().map(|t| t.trigger_tick), Some(302));

    // Run the ticks due at 301 (game time 301 is the first block-tick phase after the unpack).
    let blocks = &mut chunk.scheduled_ticks_mut().blocks;
    let mut ran = Vec::new();
    while blocks.peek().is_some_and(|t| t.trigger_tick <= 301) {
        ran.push(blocks.poll().unwrap().pos.x);
    }
    assert_eq!(ran, [9, 6, 3, 6, 9]);
    // Saved at 301: only R2 is left, `t = 302 − 301`.
    let encoded = encode_chunk(&chunk, 301, &overworld()).unwrap();
    assert_eq!(
        encoded.get("block_ticks"),
        Some(&Tag::List(vec![tick(
            "minecraft:repeater",
            [3, -60, 6],
            1,
            -1
        )]))
    );
    assert_eq!(
        encoded.get("fluid_ticks"),
        Some(&Tag::List(vec![tick(
            "minecraft:water",
            [12, -60, 12],
            1,
            0
        )]))
    );
}
