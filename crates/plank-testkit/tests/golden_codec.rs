//! Golden parity at the packet level (M3 design §7, GP1 and GP6).
//!
//! * **GP1.** Paper's flat chunk (0,0), decoded by the Anvil codec and encoded with
//!   `plank_app::game::encode_chunk`, gives the same packet bytes as the chunk
//!   `FlatGenerator::classic()` generates at (0,0).
//! * **GP6.** The light masks of Paper's nether and end chunks (0,0) follow r5 §4.3:
//!   nether `blockMask{1..8} emptyBlock{0,9}` and no sky; end `sky{4,5} emptySky{0..3}
//!   emptyBlock{0..5}`.
//!
//! The codec's domain-level equivalents live in `crates/plank-anvil/tests/codec_golden.rs`.

use std::path::Path;

use plank_anvil::codec::{CodecContext, decode_chunk};
use plank_app::game::encode_chunk;
use plank_data::dimension::{DimensionType, dimension_type};
use plank_ports::{ChunkGenerator, ChunkLoadResult};
use plank_protocol::Encode;
use plank_protocol::packets::play::LevelChunkWithLight;
use plank_protocol::types::BitSet;
use plank_testkit::{fixtures, world_scan};
use plank_types::ChunkPos;
use plank_world::Chunk;
use plank_worldgen::FlatGenerator;

fn dimension(id: &str) -> &'static DimensionType {
    dimension_type(id).unwrap_or_else(|| panic!("unknown dimension {id}"))
}

/// Decodes the chunk fixture `chunks/<name>` (slot (0,0)) with the Anvil codec.
fn decode_fixture(name: &str, dimension: &'static DimensionType) -> Chunk {
    let raw = fixtures::read(&format!("chunks/{name}"))
        .unwrap_or_else(|e| panic!("cannot read fixture {name}: {e:#}"));
    let world_scan::RecordBody::Nbt(root) = world_scan::decode_record(&raw) else {
        panic!("fixture {name} is not a readable NBT record");
    };
    let ctx = CodecContext {
        dimension,
        source: Path::new("r.0.0.mca"),
    };
    match decode_chunk(root, ChunkPos::new(0, 0), &ctx) {
        ChunkLoadResult::Loaded(chunk) => *chunk,
        other => panic!("expected {name} to load, got {other:?}"),
    }
}

fn packet(chunk: &Chunk) -> LevelChunkWithLight {
    encode_chunk(chunk).unwrap_or_else(|e| panic!("cannot encode chunk: {e}"))
}

fn bytes(packet: &LevelChunkWithLight) -> Vec<u8> {
    let mut out = Vec::new();
    packet
        .encode(&mut out)
        .unwrap_or_else(|e| panic!("cannot write packet: {e}"));
    out
}

/// The set bits of `mask` below `limit`.
fn bits(mask: &BitSet, limit: usize) -> Vec<usize> {
    (0..limit).filter(|&i| mask.get(i)).collect()
}

#[test]
fn gp1_paper_flat_chunk_encodes_like_the_generated_one() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let overworld = dimension("minecraft:overworld");
    let paper = packet(&decode_fixture("flat.full.0.0", overworld));
    let generated = packet(&FlatGenerator::classic().generate(ChunkPos::new(0, 0), overworld));
    assert_eq!(paper, generated);
    assert_eq!(bytes(&paper), bytes(&generated));
}

#[test]
fn gp6_light_masks_match_paper() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let nether = packet(&decode_fixture(
        "nether.full.0.0",
        dimension("minecraft:the_nether"),
    ));
    let light = &nether.light;
    assert_eq!(bits(&light.block_mask, 64), (1..=8).collect::<Vec<_>>());
    assert_eq!(bits(&light.empty_block_mask, 64), [0, 9]);
    assert!(light.sky_mask.is_empty() && light.empty_sky_mask.is_empty());
    assert!(light.sky_light.is_empty());
    assert_eq!(light.block_light.len(), 8);

    let end = packet(&decode_fixture(
        "end.full.0.0",
        dimension("minecraft:the_end"),
    ));
    let light = &end.light;
    assert_eq!(bits(&light.sky_mask, 64), [4, 5]);
    assert_eq!(bits(&light.empty_sky_mask, 64), (0..=3).collect::<Vec<_>>());
    assert!(light.block_mask.is_empty());
    assert_eq!(
        bits(&light.empty_block_mask, 64),
        (0..=5).collect::<Vec<_>>()
    );
    assert_eq!(light.sky_light.len(), 2);
}
