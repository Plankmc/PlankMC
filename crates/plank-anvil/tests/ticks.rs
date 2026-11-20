//! Scheduled ticks in chunk NBT (`block_ticks`, `fluid_ticks`; M7 design D9) through the chunk
//! codec, against the golden fixtures.
//!
//! * Paper's tick lists load and save back unchanged (compared tick by tick).
//! * Ticks vanilla would not load (unknown ids, positions in other chunks, non-compound
//!   elements) are gone after a load; priorities are clamped like `TickPriority.byValue`.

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
use plank_world::Chunk;

fn dimension(name: &str) -> &'static DimensionType {
    dimension_type(name).unwrap()
}

fn ctx(dimension: &'static DimensionType) -> CodecContext<'static> {
    CodecContext {
        dimension,
        source: Path::new("fixture"),
    }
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

/// The ticks of a list as a comparable vector (compound key order is Paper's hash order).
fn as_ticks(tag: Option<&Tag>, pos: ChunkPos, kind: TickKind) -> Vec<SavedTick> {
    ticks::read(tag, pos, kind)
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
            let before = as_ticks(root.get(kind.key()), pos, kind);
            // Paper only saves ticks vanilla loads again.
            assert_eq!(before.len(), stored.len(), "{fixture} {}", kind.key());
            let after = as_ticks(encoded.get(kind.key()), pos, kind);
            assert_eq!(after, before, "{fixture} {}", kind.key());
            seen += before.len();
        }
    }
    assert!(seen > 0, "the fixtures hold scheduled ticks");
}

#[test]
fn ticks_vanilla_would_drop_are_dropped() {
    let pos = ChunkPos::new(0, 0);
    let mut root = fixture_root("flat.full.0.0");
    root.insert(
        "block_ticks",
        Tag::List(vec![
            tick("minecraft:sand", [3, -60, 4], 2, 0),
            tick("minecraft:no_such_block", [3, -60, 5], 2, 0),
            tick("minecraft:sand", [16, -60, 4], 2, 0),
            tick("gravel", [3, -59, 4], 1, -7),
            Tag::String("junk".into()),
        ]),
    );
    root.insert(
        "fluid_ticks",
        Tag::List(vec![
            tick("minecraft:water", [0, -60, 0], 5, 0),
            tick("minecraft:stone", [0, -60, 1], 5, 0),
        ]),
    );
    let context = ctx(dimension("minecraft:overworld"));
    let chunk = loaded(decode_chunk(root, pos, &context));
    assert!(!chunk.is_unsaved());
    let encoded = encode_chunk(&chunk, 0, &context).unwrap();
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
}

#[test]
fn missing_lists_are_written_empty() {
    let pos = ChunkPos::new(0, 0);
    let mut root = fixture_root("flat.full.0.0");
    root.remove("block_ticks");
    root.remove("fluid_ticks");
    let context = ctx(dimension("minecraft:overworld"));
    let encoded = encode_chunk(&loaded(decode_chunk(root, pos, &context)), 0, &context).unwrap();
    assert_eq!(encoded.get("block_ticks"), Some(&Tag::List(Vec::new())));
    assert_eq!(encoded.get("fluid_ticks"), Some(&Tag::List(Vec::new())));
}

#[test]
fn scheduled_ticks_merge_after_the_loaded_ones() {
    let at = |x: i32, id: &str| SavedTick {
        id: TickKind::Block.id_of(id).unwrap(),
        pos: BlockPos::new(x, 64, 0),
        delay: 1,
        priority: 0,
    };
    let loaded = vec![at(1, "minecraft:sand")];
    let merged = ticks::merge(
        loaded,
        [
            at(1, "minecraft:sand"),
            at(2, "minecraft:sand"),
            at(1, "minecraft:water"),
        ],
    );
    assert_eq!(
        merged,
        [
            at(1, "minecraft:sand"),
            at(2, "minecraft:sand"),
            at(1, "minecraft:water")
        ]
    );
    let written = ticks::write(&merged, TickKind::Block);
    assert_eq!(
        ticks::read(Some(&written), ChunkPos::new(0, 0), TickKind::Block),
        merged
    );
}
