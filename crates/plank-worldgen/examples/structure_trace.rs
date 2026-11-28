//! Prints structure traces in the format of the structure oracle (`STRUCTURES.md` in the
//! oracle notes), for diffing with its `compare.py`.
//!
//! Usage:
//! - `structure_trace blocks <seed> [<case>@]<chunk_x,chunk_z>...`: the decoration trace of
//!   each case with structures on. Like `decoration_trace` (`R`, `T`, `C`, `P`, `E` lines),
//!   plus a `G` line per structure that wrote blocks in a decorated chunk and the centre
//!   chunk's `K` (its `structures` compound) and `N` (its entities: none are stored yet) lines.
//!   `DUMP=<case>:<id>` lists the writes of that feature or structure (`W`).
//! - `starts <seed> <id>@<chunk_x,chunk_z>[@dump]...`: an `ST` line per listed start (and `PH`
//!   lines per piece with `@dump`), computed before any placement.
//! - `beard <seed> <n>@<id>@<chunk_x,chunk_z>...`: the `BCASE`, `BD` and `BV` lines of beard
//!   case `n`.

#![allow(clippy::print_stdout, clippy::too_many_lines, clippy::expect_used)]

use std::collections::HashSet;

use plank_data::dimension::dimension_type;
use plank_nbt::Tag;
use plank_types::ChunkPos;
use plank_world::HeightmapKind;
use plank_worldgen::feature::level::{Trace, mix};
use plank_worldgen::pipeline::{OverworldGenerator, chunk_block_hash, heightmap_hash};
use plank_worldgen::structure::nbt::{canonical_hash, canonical_snbt, piece_tag, start_tag};

fn parse_chunk(text: &str) -> Option<ChunkPos> {
    let (x, z) = text.split_once(',')?;
    Some(ChunkPos::new(x.parse().ok()?, z.parse().ok()?))
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_default();
    let seed: i64 = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or_default();
    let generator = match OverworldGenerator::new(seed) {
        Ok(generator) => generator.with_structures(true),
        Err(error) => {
            println!("FAIL generator {error}");
            return;
        }
    };
    let rest: Vec<String> = args.collect();
    match mode.as_str() {
        "starts" => starts(&generator, &rest),
        "beard" => beard(&generator, &rest),
        "blocks" => blocks(&generator, seed, &rest),
        _ => println!("FAIL unknown mode {mode}"),
    }
}

fn starts(generator: &OverworldGenerator, args: &[String]) {
    let env = generator.structure_env();
    let cache = generator.structure_starts();
    for arg in args {
        let mut parts = arg.split('@');
        let (Some(id), Some(chunk)) = (parts.next(), parts.next().and_then(parse_chunk)) else {
            continue;
        };
        let dump = parts.next() == Some("dump");
        let Some(structure) = env.registry.structure(id) else {
            println!("FAIL unknown structure {id}");
            continue;
        };
        let Some(shared) = cache.start(&env, chunk, structure.index) else {
            println!("NOSTART {id} {} {}", chunk.x, chunk.z);
            continue;
        };
        let start = shared.lock().expect("start lock");
        let Some(bbox) = start.bbox() else {
            continue;
        };
        let hash = canonical_hash(&Tag::Compound(start_tag(&start))).cast_signed();
        println!(
            "ST {id} {} {} {} {} {} {} {} {} {} {hash}",
            chunk.x,
            chunk.z,
            start.pieces.len(),
            bbox.min_x,
            bbox.min_y,
            bbox.min_z,
            bbox.max_x,
            bbox.max_y,
            bbox.max_z
        );
        if dump {
            for (index, piece) in start.pieces.iter().enumerate() {
                let tag = piece_tag(piece.as_ref());
                let bb = Tag::IntArray(piece.bbox().to_array().to_vec());
                println!(
                    "PH {id} {} {} {index} {} {} {}",
                    chunk.x,
                    chunk.z,
                    piece.header().kind,
                    canonical_snbt(&bb),
                    canonical_hash(&Tag::Compound(tag)).cast_signed()
                );
            }
        }
    }
}

fn beard(generator: &OverworldGenerator, args: &[String]) {
    for arg in args {
        let mut parts = arg.split('@');
        let (Some(n), Some(id), Some(center)) = (
            parts.next(),
            parts.next(),
            parts.next().and_then(parse_chunk),
        ) else {
            continue;
        };
        println!("BCASE {n} {id} {} {}", center.x, center.z);
        for dz in -1..=1 {
            for dx in -1..=1 {
                let (bx, bz) = (center.x + dx, center.z + dz);
                let beard = generator.beardifier(ChunkPos::new(bx, bz));
                if beard.is_empty() {
                    println!("BD {n} {bx} {bz} empty");
                    continue;
                }
                let mut hash = 0xcbf2_9ce4_8422_2325u64;
                let mut nonzero = Vec::new();
                let mut y = -63;
                while y < 320 {
                    for oz in [1, 5, 9, 13] {
                        for ox in [1, 5, 9, 13] {
                            let (x, z) = (bx * 16 + ox, bz * 16 + oz);
                            let value = beard.sample(x, y, z);
                            hash = (hash ^ u64::from(value.to_bits()))
                                .wrapping_mul(0x0000_0100_0000_01b3);
                            if value != 0.0 {
                                nonzero.push((x, y, z, value.to_bits()));
                            }
                        }
                    }
                    y += 6;
                }
                println!(
                    "BD {n} {bx} {bz} points=1024 nonzero={} {}",
                    nonzero.len(),
                    hash.cast_signed()
                );
                for (x, y, z, bits) in nonzero.iter().step_by(40) {
                    println!("BV {n} {x} {y} {z} {bits:08x}");
                }
            }
        }
    }
}

fn blocks(generator: &OverworldGenerator, seed: i64, args: &[String]) {
    let dimension = dimension_type("minecraft:overworld").expect("overworld dimension");
    let dump = std::env::var("DUMP").ok();
    let structure_ids: HashSet<&str> = generator
        .structure_registry()
        .structures()
        .iter()
        .map(|structure| structure.id.as_str())
        .collect();
    for (position, arg) in args.iter().enumerate() {
        let (case, text) = match arg.split_once('@') {
            Some((case, rest)) => (case.parse().unwrap_or(position), rest),
            None => (position, arg.as_str()),
        };
        let Some(center) = parse_chunk(text) else {
            continue;
        };
        let (x, z) = (center.x, center.z);
        println!("CASE {case} {seed} {x} {z}");
        for dz in -2..=2 {
            for dx in -2..=2 {
                let pos = ChunkPos::new(x + dx, z + dz);
                let chunk = generator.terrain_chunk(pos, dimension);
                println!(
                    "R {case} {} {} {} {} {}",
                    pos.x,
                    pos.z,
                    chunk_block_hash(&chunk),
                    heightmap_hash(&chunk, HeightmapKind::OceanFloorWg),
                    heightmap_hash(&chunk, HeightmapKind::WorldSurfaceWg)
                );
            }
        }
        let mut trace = Trace::default();
        trace.dump = dump.as_ref().and_then(|dump| {
            dump.split(';').find_map(|entry| {
                let (dump_case, feature) = entry.split_once(':')?;
                (dump_case == case.to_string()).then(|| feature.to_owned())
            })
        });
        let chunks =
            generator.decorate_around(center, dimension, Some(&mut trace), &case.to_string(), None);
        for (label, feature, writes, hash) in &trace.entries {
            if structure_ids.contains(feature.as_str()) {
                if *writes > 0 {
                    println!("G {label} {feature} {writes} {hash}");
                }
            } else {
                println!("T {label} {feature} {writes} {hash}");
            }
        }
        for (x, y, z, state) in &trace.dumped {
            println!("W {x} {y} {z} {state}");
        }
        if !trace.unsupported.is_empty() {
            let kinds: Vec<_> = trace.unsupported.iter().copied().collect();
            println!("U {case} {}", kinds.join(" "));
        }
        let Some(proto) = chunks.get(&center) else {
            continue;
        };
        let chunk = &proto.chunk;
        let heights: Vec<String> = [
            HeightmapKind::WorldSurfaceWg,
            HeightmapKind::WorldSurface,
            HeightmapKind::OceanFloorWg,
            HeightmapKind::OceanFloor,
            HeightmapKind::MotionBlocking,
            HeightmapKind::MotionBlockingNoLeaves,
        ]
        .iter()
        .map(|kind| heightmap_hash(chunk, *kind).to_string())
        .collect();
        println!(
            "C {case} {x} {z} {} {}",
            chunk_block_hash(chunk),
            heights.join(" ")
        );
        let mut post = 0xcbf2_9ce4_8422_2325u64;
        let mut count = 0;
        for (section, list) in chunk.post_processing().sections().iter().enumerate() {
            for packed in list {
                post = mix(
                    mix(post, i32::try_from(section).unwrap_or(0)),
                    i32::from((*packed).cast_signed()),
                );
                count += 1;
            }
        }
        println!(
            "P {case} {count} {} fluid_ticks={} block_ticks={}",
            post.cast_signed(),
            proto.fluid_ticks.len(),
            proto.block_ticks.len()
        );
        for (pos, entity) in chunk.block_entities().live() {
            println!("E {case} {pos:?} {:?}", entity.nbt);
        }
        let mut structures = generator.structures_tag(center);
        // The oracle sorts each reference list by packed position.
        if let Some(references) = structures.compound_mut("References") {
            references.retain(|_, tag| {
                if let Tag::LongArray(values) = tag {
                    values.sort_unstable();
                }
                true
            });
        }
        let count_of = |key: &str| structures.compound(key).map_or(0, plank_nbt::Compound::len);
        println!(
            "K {case} {} {} {}",
            count_of("starts"),
            count_of("References"),
            canonical_hash(&Tag::Compound(structures.clone())).cast_signed()
        );
        println!("N {case} 0 {}", 0xcbf2_9ce4_8422_2325u64.cast_signed());
    }
}
