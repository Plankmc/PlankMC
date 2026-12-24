//! What the 26.4 mode does with the chunks of an upgraded 26.3 world that were not full.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test setup fails loudly

use std::fs;
use std::path::Path;

use plank_anvil::codec::{CodecContext, decode_chunk};
use plank_anvil::upgrade::{survey_world, upgrade_world};
use plank_anvil::{RegionCompression, inspect};
use plank_data::GameVersion;
use plank_data::dimension::dimension_type;
use plank_nbt::{Compound, Tag};
use plank_ports::{ChunkLoadResult, PendingUpgrade};
use plank_types::ChunkPos;

fn chunk(x: i32, status: &str) -> Compound {
    Compound::new()
        .with("DataVersion", 5023i32)
        .with("xPos", x)
        .with("zPos", 0i32)
        .with("Status", status)
        .with("sections", Tag::List(Vec::new()))
}

#[test]
fn only_chunks_no_play_can_have_written_are_generated_anew() {
    plank_data::game_data::install(GameVersion::V26_4);
    plank_mojang::testing::install_registries().expect("official server jar");
    let temp = tempfile::tempdir().unwrap();
    let world = temp.path().join("world");
    let region = world.join("region");
    fs::create_dir_all(&region).unwrap();
    let chunks = [
        chunk(0, "minecraft:terrain"),
        chunk(1, "minecraft:features").with("UpgradeData", Compound::new()),
        chunk(2, "minecraft:terrain").with(
            "below_zero_retrogen",
            Compound::new().with("target_status", "minecraft:terrain"),
        ),
        chunk(3, "minecraft:light"),
        chunk(4, "minecraft:spawn"),
        chunk(5, "minecraft:empty"),
        chunk(6, "minecraft:full"),
    ];
    for (x, root) in (0..).zip(&chunks) {
        inspect::write_raw_chunk_nbt(&region, ChunkPos::new(x, 0), RegionCompression::Zlib, root)
            .unwrap();
    }
    let survey = survey_world(&world).unwrap();
    assert_eq!(survey.unfinished_chunks, 2, "x 0 and 5");

    upgrade_world(&world, GameVersion::V26_3, GameVersion::V26_4).unwrap();
    assert_eq!(survey_world(&world).unwrap().unfinished_chunks, 2);
    let ctx = CodecContext {
        dimension: dimension_type("minecraft:overworld").unwrap(),
        source: Path::new("upgraded"),
    };
    let load = |x: i32| {
        let pos = ChunkPos::new(x, 0);
        let root = inspect::read_chunk_nbt(&region, pos).unwrap().unwrap();
        decode_chunk(root, pos, &ctx)
    };
    assert!(matches!(load(0), ChunkLoadResult::NotFull(_)));
    assert!(matches!(
        load(1),
        ChunkLoadResult::PendingUpgrade(PendingUpgrade::UpgradeData)
    ));
    assert!(matches!(
        load(2),
        ChunkLoadResult::PendingUpgrade(PendingUpgrade::Retrogen)
    ));
    for (x, pass) in [(3, true), (4, false), (6, false)] {
        let ChunkLoadResult::Loaded(chunk) = load(x) else {
            panic!("chunk {x} is read from its blocks");
        };
        assert_eq!(chunk.creature_pass_pending(), pass, "chunk {x}");
    }
    assert!(matches!(load(5), ChunkLoadResult::NotFull(_)));
}
