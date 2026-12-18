//! Prints the decoration trace of overworld (or, with `DIM=nether|end`, nether or end) chunks in the format of the official-jar oracle,
//! for diffing feature by feature.
//!
//! Usage: `decoration_trace <seed> [<case>@]<chunk_x,chunk_z>...` — for each case the terrain of the
//! 5×5 chunks around it (`R` lines), every placed feature of the 3×3 decorations (`T` lines:
//! label, feature, accepted writes, write hash), the decorated centre (`C`: block hash and the
//! six heightmaps), its post-processing marks and ticks (`P`) and block entities (`E`).
//! `DUMP=<case>:<feature>` also lists that feature's writes (`W`). `U` names the feature
//! types that are not implemented yet. `FILTER=a|b` places only the placed features whose
//! id contains one of the `|`-separated parts (the oracle's `-Dfilter=` takes the same text).
//!
//! `SUMMARY=1` prints only the whole-chunk lines our probe prints with `-Dsummary=true`: `X`
//! (`ChunkSummary`), `XT` (terrain blocks and marks), `XN` (the block counts `COUNT=a,b` asks
//! for), `XE` (block entities, with `ENTITIES=1`), `XK` (ticks in order, with `TICKS=1`), `XB`
//! (each layer's states, run-length coded, with `BLOCKS=1`) and the `T` lines with
//! `FEATURES=1` (the neighbourhood hash after each feature too, with `FULLHASH=1`). A case can be `biome:<path>:<y>`: the chunk
//! of the closest such biome (`XL`), found like the probe finds it.

#![allow(clippy::print_stdout, clippy::too_many_lines, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use plank_types::{BlockPos, ChunkPos, Identifier};
use plank_world::HeightmapKind;
use plank_worldgen::feature::level::{Trace, mix};
use plank_worldgen::pipeline::{
    ChunkSummary, GeneratorSpec, NoiseChunkGenerator, block_entity_lines, chunk_block_hash,
    heightmap_hash, marks_hash,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut first = 0;
    let mut version = plank_data::GameVersion::default();
    if let Some(parsed) = args
        .first()
        .and_then(|value| plank_data::GameVersion::parse(value))
    {
        version = parsed;
        first += 1;
    }
    plank_data::game_data::install(version);
    plank_mojang::testing::install_templates().expect("official server jar");
    let agg = args.get(first).map(String::as_str) == Some("agg");
    if agg {
        first += 1;
    }
    let sections = args.get(first).map(String::as_str) == Some("sections");
    if sections {
        first += 1;
    }
    let layer: Option<(i32, i32)> = args.get(first).and_then(|arg| {
        let rest = arg.strip_prefix("layer:")?;
        let (section, layer) = rest.split_once(':')?;
        Some((section.parse().ok()?, layer.parse().ok()?))
    });
    if layer.is_some() {
        first += 1;
    }
    let seed: i64 = args
        .get(first)
        .and_then(|value| value.parse().ok())
        .unwrap_or_default();
    first += 1;
    let dump = std::env::var("DUMP").ok();
    let spec = match std::env::var("DIM").as_deref() {
        Ok("nether") => GeneratorSpec::nether(),
        Ok("end") => GeneratorSpec::end(),
        _ => GeneratorSpec::overworld(),
    };
    let generator = match spec.and_then(|spec| NoiseChunkGenerator::new(seed, spec)) {
        Ok(generator) => generator,
        Err(error) => {
            println!("FAIL generator {error}");
            return;
        }
    };
    let dimension = generator.dimension();
    if std::env::var("SORTED").is_ok() {
        for (step, ids) in generator.decorator().step_ids().iter().enumerate() {
            for (index, id) in ids.iter().enumerate() {
                println!("S {step} {index} {id}");
            }
        }
    }
    if let Ok(target) = std::env::var("TERRAIN_POST")
        && let Some((x, z)) = target.split_once(',')
        && let (Ok(x), Ok(z)) = (x.parse::<i32>(), z.parse::<i32>())
    {
        let chunk = generator.terrain_chunk(ChunkPos::new(x, z), dimension);
        for (section, list) in chunk.post_processing().sections().iter().enumerate() {
            let section_y = chunk.min_section_y() + i32::try_from(section).unwrap_or(0);
            for packed in list {
                println!(
                    "TQ {} {} {}",
                    x * 16 + i32::from(*packed & 15),
                    section_y * 16 + i32::from((*packed >> 4) & 15),
                    z * 16 + i32::from((*packed >> 8) & 15)
                );
            }
        }
    }
    if let Ok(target) = std::env::var("TERRAIN_DUMP")
        && let Some((x, z)) = target.split_once(',')
        && let (Ok(x), Ok(z)) = (x.parse::<i32>(), z.parse::<i32>())
    {
        let chunk = generator.terrain_chunk(ChunkPos::new(x, z), dimension);
        let top = chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0);
        for y in chunk.min_y()..top {
            for lz in 0..16 {
                for lx in 0..16 {
                    println!(
                        "B {} {y} {} {}",
                        x * 16 + i32::try_from(lx).unwrap_or(0),
                        z * 16 + i32::try_from(lz).unwrap_or(0),
                        chunk.block(lx, y, lz)
                    );
                }
            }
        }
    }
    for (position, arg) in args[first..].iter().enumerate() {
        let located = locate(&generator, arg);
        let arg = located.as_ref().unwrap_or(arg);
        if std::env::var("SUMMARY").is_ok() {
            summary(&generator, seed, arg);
            continue;
        }
        let (case, arg) = match arg.split_once('@') {
            Some((case, rest)) => (case.parse().unwrap_or(position), rest.to_owned()),
            None => (position, arg.clone()),
        };
        let Some((x, z)) = arg.split_once(',') else {
            continue;
        };
        let (Ok(x), Ok(z)) = (x.parse::<i32>(), z.parse::<i32>()) else {
            continue;
        };
        println!("CASE {case} {seed} {x} {z}");
        let center = ChunkPos::new(x, z);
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
                if sections && pos == center {
                    for (index, section) in chunk.sections().iter().enumerate() {
                        let section_y = chunk.min_section_y() + i32::try_from(index).unwrap_or(0);
                        let mut line = format!("RS {} {} {section_y}", center.x, center.z);
                        for ly in 0..16 {
                            let mut hash = 0xcbf2_9ce4_8422_2325u64;
                            for lz in 0..16 {
                                for lx in 0..16 {
                                    let state = section.block(lx, ly, lz);
                                    hash = mix(hash, i32::from(state));
                                }
                            }
                            line.push(' ');
                            line.push_str(&hash.cast_signed().to_string());
                        }
                        println!("{line}");
                    }
                }
            }
        }
        let mut trace = Trace::default();
        trace.full_hash = std::env::var("FULLHASH").is_ok();
        trace.dump = dump.as_ref().and_then(|dump| {
            dump.split(';').find_map(|entry| {
                let (dump_case, feature) = entry.split_once(':')?;
                (dump_case == case.to_string()).then(|| feature.to_owned())
            })
        });
        let filter_text = std::env::var("FILTER").unwrap_or_default();
        let keep = |id: &str| filter_text.split('|').any(|part| id.contains(part));
        let filter: Option<&dyn Fn(&str) -> bool> = if filter_text.is_empty() {
            None
        } else {
            Some(&keep)
        };
        let chunks = generator.decorate_around(
            center,
            dimension,
            Some(&mut trace),
            &case.to_string(),
            filter,
        );
        if let (Some((section_y, layer_y)), Some(proto)) = (layer, chunks.get(&center)) {
            let section = &proto.chunk.sections()
                [usize::try_from(section_y - proto.chunk.min_section_y()).unwrap_or(0)];
            let mut line = format!("LD {} {} {section_y} {layer_y}", center.x, center.z);
            for lz in 0..16 {
                for lx in 0..16 {
                    let state = section.block(lx, usize::try_from(layer_y).unwrap_or(0), lz);
                    line.push(' ');
                    let _ = write!(line, "{state}:{}", state_name(state));
                }
            }
            println!("{line}");
        }
        if sections {
            if let Some(proto) = chunks.get(&center) {
                for (index, section) in proto.chunk.sections().iter().enumerate() {
                    let section_y = proto.chunk.min_section_y() + i32::try_from(index).unwrap_or(0);
                    let mut line = format!("RD {} {} {section_y}", center.x, center.z);
                    for ly in 0..16 {
                        let mut hash = 0xcbf2_9ce4_8422_2325u64;
                        for lz in 0..16 {
                            for lx in 0..16 {
                                hash = mix(hash, i32::from(section.block(lx, ly, lz)));
                            }
                        }
                        line.push(' ');
                        line.push_str(&hash.cast_signed().to_string());
                    }
                    println!("{line}");
                }
            }
        } else if agg {
            let mut totals: std::collections::BTreeMap<&str, (u64, u64)> =
                std::collections::BTreeMap::new();
            for (_, feature, writes, hash) in &trace.entries {
                let total = totals
                    .entry(feature.as_str())
                    .or_insert((0, 0xcbf2_9ce4_8422_2325));
                total.0 += u64::from(*writes);
                // The oracle mixes the hash as two Java ints, low half first.
                let writes = i32::try_from(*writes).unwrap_or(i32::MAX);
                for value in [writes, half(*hash, 0), half(*hash, 32)] {
                    total.1 = mix(total.1, value);
                }
            }
            for (feature, (writes, hash)) in totals {
                if writes > 0 {
                    println!("F {feature} {writes} {}", hash.cast_signed());
                }
            }
        } else {
            for (index, (label, feature, writes, hash)) in trace.entries.iter().enumerate() {
                match trace.region_hashes.get(index) {
                    Some(region) => println!("T {label} {feature} {writes} {hash} {region}"),
                    None => println!("T {label} {feature} {writes} {hash}"),
                }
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
        if std::env::var("CENTER_DUMP")
            .is_ok_and(|cases| cases.split(',').any(|entry| entry == case.to_string()))
        {
            let top = chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0);
            for y in chunk.min_y()..top {
                for lz in 0..16 {
                    for lx in 0..16 {
                        println!(
                            "D {case} {} {y} {} {}",
                            x * 16 + i32::try_from(lx).unwrap_or(0),
                            z * 16 + i32::try_from(lz).unwrap_or(0),
                            chunk.block(lx, y, lz)
                        );
                    }
                }
            }
        }
        let mut post = 0xcbf2_9ce4_8422_2325u64;
        let mut count = 0;
        let post_list = std::env::var("POSTLIST")
            .is_ok_and(|cases| cases.split(',').any(|entry| entry == case.to_string()));
        for (section, list) in chunk.post_processing().sections().iter().enumerate() {
            for packed in list {
                if post_list {
                    let section_y = chunk.min_section_y() + i32::try_from(section).unwrap_or(0);
                    println!(
                        "Q {case} {} {} {}",
                        x * 16 + i32::from(*packed & 15),
                        section_y * 16 + i32::from((*packed >> 4) & 15),
                        z * 16 + i32::from((*packed >> 8) & 15)
                    );
                }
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
    }
}

/// Resolves a `biome:<path>:<y>` case to its chunk, printing where the biome is.
fn locate(generator: &NoiseChunkGenerator, arg: &str) -> Option<String> {
    let (path, y) = arg.strip_prefix("biome:")?.split_once(':')?;
    let biome = Identifier::parse(&format!("minecraft:{path}")).ok()?;
    let origin = BlockPos::new(0, y.parse().ok()?, 0);
    let (at, _) = generator.locate_biome(&[biome], origin, 6400, 32, 64)?;
    let chunk = format!("{},{}", at.x >> 4, at.z >> 4);
    println!("XL {path} {} {} {} {chunk}", at.x, at.y, at.z);
    Some(chunk)
}

/// The whole-chunk lines of one case (`SUMMARY`).
fn summary(generator: &NoiseChunkGenerator, seed: i64, arg: &str) {
    let Some((Ok(x), Ok(z))) = arg
        .split_once(',')
        .map(|(x, z)| (x.parse::<i32>(), z.parse::<i32>()))
    else {
        println!("FAIL no {arg}");
        return;
    };
    let center = ChunkPos::new(x, z);
    let terrain = generator.terrain_chunk(center, generator.dimension());
    let wanted = |name: &str| std::env::var(name).is_ok();
    let mut trace = Trace::default();
    trace.full_hash = wanted("FULLHASH");
    let recorder = wanted("FEATURES").then_some(&mut trace);
    let chunks = generator.decorate_around(center, generator.dimension(), recorder, "0", None);
    for (index, (label, feature, writes, hash)) in trace.entries.iter().enumerate() {
        let region = trace.region_hashes.get(index);
        let region = region.map_or_else(String::new, |hash| format!(" {hash}"));
        println!("T {label} {feature} {writes} {hash}{region}");
    }
    let Some(proto) = chunks.get(&center) else {
        return;
    };
    // The official summary hashes the noise biomes, which a 26.4 chunk no longer stores.
    let summary = if proto.chunk.has_block_biomes() {
        let dimension = generator.dimension();
        let noise = |x, y, z| generator.stored_noise_biome(x, y, z, dimension);
        ChunkSummary::of_with_noise(proto, &noise)
    } else {
        ChunkSummary::of(proto)
    };
    println!("X {seed} {x} {z} {summary}");
    let (marks, hash) = marks_hash(&terrain);
    println!("XT {x} {z} {} {marks} {hash}", chunk_block_hash(&terrain));
    if wanted("TICKS") {
        for (list, ticks) in [("fluid", &proto.fluid_ticks), ("block", &proto.block_ticks)] {
            let names = plank_data::registry::static_registry(&format!("minecraft:{list}"));
            for tick in ticks {
                let name = names
                    .and_then(|names| names.entry(tick.kind))
                    .unwrap_or("?");
                let at = tick.pos;
                println!("XK {list} {} {} {} {name} {}", at.x, at.y, at.z, tick.delay);
            }
        }
    }
    if wanted("BLOCKS") {
        print_layers(&proto.chunk);
    }
    if wanted("ENTITIES") {
        for line in block_entity_lines(&proto.chunk) {
            println!("XE {line}");
        }
    }
    let Ok(names) = std::env::var("COUNT") else {
        return;
    };
    let mut counts = BTreeMap::new();
    let chunk = &proto.chunk;
    for y in chunk.min_y()..chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0) {
        for at in 0..256 {
            if let Some(block) =
                plank_data::blocks::block_of_state(chunk.block(at % 16, y, at / 16))
            {
                *counts.entry(block.name).or_insert(0) += 1;
            }
        }
    }
    let mut line = format!("XN {x} {z}");
    for name in names.split(',') {
        let count = counts.get(format!("minecraft:{name}").as_str());
        let _ = write!(line, " {name}={}", count.unwrap_or(&0));
    }
    println!("{line}");
}

/// The 32 bits of `hash` from bit `shift` on, as a Java `int`.
fn half(hash: i64, shift: u32) -> i32 {
    let bits = (hash.cast_unsigned() >> shift) & u64::from(u32::MAX);
    u32::try_from(bits).unwrap_or(0).cast_signed()
}

/// Every layer's states, run-length coded (`XB y state*count ...`), Z then X.
fn print_layers(chunk: &plank_world::Chunk) {
    for y in chunk.min_y()..chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0) {
        let states: Vec<u16> = (0..256)
            .map(|at| chunk.block(at % 16, y, at / 16))
            .collect();
        let mut line = format!("XB {y}");
        for run in states.chunk_by(|a, b| a == b) {
            let _ = write!(line, " {}*{}", run[0], run.len());
        }
        println!("{line}");
    }
}

/// `minecraft:block[k=v,...]`, the oracle's `BlockState.toString` shape without spaces.
fn state_name(state: u16) -> String {
    let Some(block) = plank_data::blocks::block_of_state(state) else {
        return format!("?{state}");
    };
    let mut text = block.name.to_owned();
    if let Some(values) = block.property_values(state)
        && !values.is_empty()
    {
        text.push('[');
        for (index, (name, value)) in values.iter().enumerate() {
            if index > 0 {
                text.push(',');
            }
            text.push_str(name);
            text.push('=');
            text.push_str(value);
        }
        text.push(']');
    }
    text
}
