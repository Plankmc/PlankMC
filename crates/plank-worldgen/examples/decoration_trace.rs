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

#![allow(clippy::print_stdout, clippy::too_many_lines, clippy::expect_used)]

use plank_types::ChunkPos;
use plank_world::HeightmapKind;
use plank_worldgen::feature::level::{Trace, mix};
use plank_worldgen::pipeline::{
    GeneratorSpec, NoiseChunkGenerator, chunk_block_hash, heightmap_hash,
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
                    line.push_str(&format!("{state}:{}", state_name(state)));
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
                total.0 += u64::try_from(*writes).unwrap_or(0);
                total.1 = mix(
                    mix(
                        mix(total.1, i32::try_from(*writes).unwrap_or(i32::MAX)),
                        *hash as i32,
                    ),
                    ((*hash as u64) >> 32) as i32,
                );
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

/// `minecraft:block[k=v,...]`, the oracle's `BlockState.toString` shape without spaces.
fn state_name(state: u16) -> String {
    let Some(block) = plank_data::blocks::block_of_state(state) else {
        return format!("?{state}");
    };
    let mut text = block.name.to_owned();
    if let Some(values) = plank_data::blocks::property_values(state) {
        if !values.is_empty() {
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
    }
    text
}
