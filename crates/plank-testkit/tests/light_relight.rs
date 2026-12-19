//! M8 light parity on committed fixtures (design W4-H).
//!
//! * `relight_fixture_chunks_byte_identical`: Paper's FULL chunks, relit from scratch by
//!   Plank's engine with their whole neighbourhood lit, give exactly the light Paper saved
//!   (states and levels, compared in saved form). Only fixtures whose neighbourhood is known
//!   can be interior chunks: the flat ones (the reference world and the compression copies)
//!   and the block-entity probe pair, whose neighbours are untouched classic flat terrain
//!   (regenerated here). The noise, nether and end fixtures are single chunks of worlds whose
//!   neighbours are not committed, so their light cannot be reproduced.
//! * `write_trusted_round_trip`: light computed by Plank and marked trusted (`[light]
//!   write-trusted`) is written in Starlight form, read back as trusted with the same light,
//!   and the load-time treatment of the lighting step changes nothing.

use std::collections::HashMap;
use std::path::Path;

use plank_anvil::codec::{CodecContext, decode_chunk, encode_chunk};
use plank_app::game::light::light_in_order;
use plank_data::dimension::{DimensionType, dimension_type};
use plank_nbt::Tag;
use plank_ports::{ChunkGenerator, ChunkLoadResult};
use plank_testkit::{fixtures, world_scan};
use plank_types::ChunkPos;
use plank_world::light::LightEngine;
use plank_world::{Chunk, ChunkLight, LightNibble, LightOrigin};
use plank_worldgen::FlatGenerator;

fn overworld() -> &'static DimensionType {
    dimension_type("minecraft:overworld").unwrap_or_else(|| panic!("no overworld"))
}

fn ctx() -> CodecContext<'static> {
    CodecContext {
        dimension: overworld(),
        source: Path::new("r.0.0.mca"),
    }
}

/// Decodes the chunk fixture `chunks/<name>` stored in the slot of `pos`.
fn decode_fixture(name: &str, pos: ChunkPos) -> Chunk {
    let raw = fixtures::read(&format!("chunks/{name}"))
        .unwrap_or_else(|e| panic!("cannot read fixture {name}: {e:#}"));
    let world_scan::RecordBody::Nbt(root) = world_scan::decode_record(&raw) else {
        panic!("fixture {name} is not a readable NBT record");
    };
    match decode_chunk(root, pos, &ctx()) {
        ChunkLoadResult::Loaded(chunk) => *chunk,
        other => panic!("expected {name} to load, got {other:?}"),
    }
}

/// A nibble as Starlight saves it (`getSaveState`): an all-zero `Init` is saved as state 1
/// (read back `Uninit`), an all-zero `Hidden` is not saved.
fn saved_form(nibble: &LightNibble) -> (u8, Option<Vec<u8>>) {
    match nibble {
        LightNibble::Null => (0, None),
        LightNibble::Uninit => (1, None),
        LightNibble::Init(layer) if layer.is_zero() => (1, None),
        LightNibble::Init(layer) => (2, Some(layer.bytes().into_owned())),
        LightNibble::Hidden(layer) if layer.is_zero() => (0, None),
        LightNibble::Hidden(layer) => (3, Some(layer.bytes().into_owned())),
    }
}

/// Differences between two chunks' light in saved form, as readable lines.
fn light_differences(expected: &ChunkLight, actual: &ChunkLight) -> Vec<String> {
    let mut out = Vec::new();
    for (kind, a, b) in [
        ("sky", expected.sky(), actual.sky()),
        ("block", expected.block(), actual.block()),
    ] {
        assert_eq!(a.len(), b.len(), "{kind} section count");
        for (index, (x, y)) in a.iter().zip(b).enumerate() {
            let (sx, ax) = saved_form(x);
            let (sy, ay) = saved_form(y);
            if sx != sy {
                out.push(format!(
                    "{kind} {index}: state {sx} expected, {sy} computed"
                ));
            } else if ax != ay {
                let first = ax
                    .iter()
                    .flatten()
                    .zip(ay.iter().flatten())
                    .position(|(p, q)| p != q)
                    .unwrap_or_default();
                out.push(format!("{kind} {index}: levels differ from byte {first}"));
            }
        }
    }
    out
}

/// Lights `targets` (fixture chunks, light reset) together with classic flat terrain at every
/// other position within two chunks of a target, nearest to the targets first; returns every
/// chunk.
fn relight_in_flat_world(targets: Vec<Chunk>) -> HashMap<ChunkPos, Chunk> {
    let dimension = overworld();
    let generator = FlatGenerator::classic().unlit();
    let target_positions: Vec<ChunkPos> = targets.iter().map(Chunk::pos).collect();
    let mut chunks = HashMap::new();
    for mut chunk in targets {
        chunk.put_light(ChunkLight::null(dimension.section_count() + 2));
        chunks.insert(chunk.pos(), chunk);
    }
    for target in &target_positions {
        for dz in -2..=2 {
            for dx in -2..=2 {
                let pos = ChunkPos::new(target.x + dx, target.z + dz);
                chunks
                    .entry(pos)
                    .or_insert_with(|| generator.generate(pos, dimension));
            }
        }
    }
    let distance = |pos: &ChunkPos| {
        target_positions
            .iter()
            .map(|t| (pos.x - t.x).abs().max((pos.z - t.z).abs()))
            .min()
            .unwrap_or(0)
    };
    let mut order: Vec<ChunkPos> = chunks.keys().copied().collect();
    order.sort_by_key(|pos| (distance(pos), pos.x, pos.z));
    let mut engine = LightEngine::new();
    light_in_order(&mut engine, &mut chunks, dimension, &order);
    chunks
}

#[test]
fn relight_fixture_chunks_byte_identical() {
    plank_mojang::testing::install_registries().expect("official server jar");
    // (fixtures relit together, at their slots)
    // (`compression/lz4.full.0.0` holds the same flat chunk; the independent record reader
    // does not read LZ4.)
    let groups: [&[(&str, ChunkPos)]; 6] = [
        &[("flat.full.0.0", ChunkPos::new(0, 0))],
        &[("flat.full.0.-2", ChunkPos::new(0, -2))],
        &[("compression/gzip.full.0.0", ChunkPos::new(0, 0))],
        &[("compression/zlib.full.0.0", ChunkPos::new(0, 0))],
        &[("compression/none.full.0.0", ChunkPos::new(0, 0))],
        &[
            ("probe_be.full.0.0", ChunkPos::new(0, 0)),
            ("probe_be.full.1.0", ChunkPos::new(1, 0)),
        ],
    ];
    let mut failures = Vec::new();
    for group in groups {
        let paper: Vec<(&str, Chunk)> = group
            .iter()
            .map(|(name, pos)| (*name, decode_fixture(name, *pos)))
            .collect();
        for (name, chunk) in &paper {
            assert_eq!(
                chunk.light().origin(),
                LightOrigin::Trusted,
                "{name}: Paper's light is trusted"
            );
        }
        let relit = relight_in_flat_world(paper.iter().map(|(_, c)| c.clone()).collect());
        for (name, chunk) in &paper {
            let differences = light_differences(chunk.light(), relit[&chunk.pos()].light());
            if !differences.is_empty() {
                failures.push(format!("{name}: {differences:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn write_trusted_round_trip() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let dimension = overworld();
    // The probe pair relit by Plank: light sources and partial blocks near a chunk border.
    let mut world = relight_in_flat_world(vec![
        decode_fixture("probe_be.full.0.0", ChunkPos::new(0, 0)),
        decode_fixture("probe_be.full.1.0", ChunkPos::new(1, 0)),
    ]);
    let pos = ChunkPos::new(0, 0);
    let mut chunk = world[&pos].clone();
    let computed = chunk.light().clone();

    // Default (write-trusted off): computed light is written so that Paper relights, and comes
    // back unlit.
    let root = encode_chunk(&chunk, 7, &ctx()).unwrap_or_else(|e| panic!("encode: {e}"));
    assert!(!root.contains_key("isLightOn"));
    let ChunkLoadResult::Loaded(reloaded) = decode_chunk(root, pos, &ctx()) else {
        panic!("reloads");
    };
    assert!(reloaded.light().sky().iter().all(LightNibble::is_null));
    assert!(reloaded.light().block().iter().all(LightNibble::is_null));

    // write-trusted: the lighting step marks the light trusted; it is written in Starlight
    // form (`isLightOn:0b`, never `1b`) and trusted on reload.
    let light = chunk.take_light();
    chunk.put_light(light.with_origin(LightOrigin::Trusted));
    let root = encode_chunk(&chunk, 7, &ctx()).unwrap_or_else(|e| panic!("encode: {e}"));
    assert_eq!(root.get("isLightOn"), Some(&Tag::Byte(0)));
    assert_eq!(root.int("starlight.light_version"), Some(10));
    let ChunkLoadResult::Loaded(reloaded) = decode_chunk(root, pos, &ctx()) else {
        panic!("reloads");
    };
    assert_eq!(reloaded.light().origin(), LightOrigin::Trusted);
    assert_eq!(
        light_differences(&computed, reloaded.light()),
        [] as [String; 0]
    );

    // The load-time treatment of the lighting step (emptiness maps, the 3×3×3 set, edge checks
    // against its lit neighbours) finds nothing to change.
    world.insert(pos, *reloaded);
    let mut engine = LightEngine::new();
    light_in_order(&mut engine, &mut world, dimension, &[pos]);
    assert_eq!(world[&pos].light().origin(), LightOrigin::Trusted);
    assert_eq!(
        light_differences(&computed, world[&pos].light()),
        [] as [String; 0]
    );
}
