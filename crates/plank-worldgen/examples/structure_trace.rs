//! Prints structure traces in the format of the structure oracle (`STRUCTURES.md` in the
//! oracle notes), for diffing with its `compare.py`.
//!
//! Usage: `structure_trace [--version 26.3|26.4] [--dim overworld|nether|end] [--preset amplified|large_biomes|
//! single_biome] [--flat classic|nether|end|features] [--no-structures] <mode> <seed> ...`
//! (`--dim` picks the level's generator, `--preset` the overworld level type, `--flat` a flat
//! level of the oracle's flat cases (`starts`, `scan` and `blocks` only); `--no-structures`
//! turns structures off, for the plain decoration goldens), then:
//! - `structure_trace blocks <seed> [<case>@]<chunk_x,chunk_z>...`: the decoration trace of
//!   each case with structures on. Like `decoration_trace` (`R`, `T`, `C`, `P`, `E` lines),
//!   plus a `G` line per structure that wrote blocks in a decorated chunk and the centre
//!   chunk's `K` (its `structures` compound) and `N` (its saved entities: count and hash)
//!   lines.
//!   `DUMP=<case>:<id>` lists the writes of that feature or structure (`W`).
//! - `starts <seed> <id>@<chunk_x,chunk_z>[@dump]...`: an `ST` line per listed start (and `PH`
//!   lines per piece with `@dump`), computed before any placement.
//! - `beard <seed> <n>@<id>@<chunk_x,chunk_z>...`: the `BCASE`, `BD` and `BV` lines of beard
//!   case `n`.
//! - `scan <seed> <radius> [<chunk_x,chunk_z>...]`: the oracle's `starts` scan: an `ST` line
//!   per valid start at every chunk within `radius` (and each listed chunk) with a placement
//!   hit, then `SUM` lines.
//! - `biomes <seed> <chunk_x,chunk_z>...`: the noise biome of every quart cell of each chunk
//!   (`BC <seed> <qx> <qy> <qz> <biome>`, the oracle's `BiomeGolden -Dcelldump` lines).
//! - `column <seed> <x> <z>`: the terrain-status block states of one column (`B x y z state`).

#![allow(clippy::print_stdout, clippy::too_many_lines, clippy::expect_used)]

use std::collections::{BTreeMap, HashSet};

use plank_data::dimension::DimensionType;
use plank_nbt::Tag;
use plank_ports::{FlatLayerSpec, FlatSettings};
use plank_types::ChunkPos;
use plank_world::{Chunk, HeightmapKind};
use plank_worldgen::FlatGenerator;
use plank_worldgen::biome::BiomeSource;
use plank_worldgen::feature::level::{ProtoChunk, Trace, mix};
use plank_worldgen::flat::FlatWorld;
use plank_worldgen::pipeline::{
    GeneratorSpec, NoiseChunkGenerator, PipelineError, chunk_block_hash, heightmap_hash,
};
use plank_worldgen::structure::nbt::{canonical_hash, canonical_snbt, piece_tag, start_tag};
use plank_worldgen::structure::{StartCache, StructureEnv};
use rustc_hash::FxHashMap;

/// What the `starts`, `scan` and `blocks` modes read: a noise or a decorated flat level.
trait Source {
    fn dimension(&self) -> &'static DimensionType;
    fn structure_env(&self) -> StructureEnv<'_>;
    fn structure_starts(&self) -> &StartCache;
    fn terrain_chunk(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk;
    fn decorate_around(
        &self,
        center: ChunkPos,
        dimension: &'static DimensionType,
        trace: Option<&mut Trace>,
        case: &str,
    ) -> FxHashMap<ChunkPos, ProtoChunk>;
    fn structures_tag(&self, chunk: ChunkPos) -> plank_nbt::Compound;
}

macro_rules! source {
    ($type:ty) => {
        impl Source for $type {
            fn dimension(&self) -> &'static DimensionType {
                <$type>::dimension(self)
            }
            fn structure_env(&self) -> StructureEnv<'_> {
                <$type>::structure_env(self)
            }
            fn structure_starts(&self) -> &StartCache {
                <$type>::structure_starts(self)
            }
            fn terrain_chunk(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
                <$type>::terrain_chunk(self, pos, dimension)
            }
            fn decorate_around(
                &self,
                center: ChunkPos,
                dimension: &'static DimensionType,
                trace: Option<&mut Trace>,
                case: &str,
            ) -> FxHashMap<ChunkPos, ProtoChunk> {
                <$type>::decorate_around(self, center, dimension, trace, case, None)
            }
            fn structures_tag(&self, chunk: ChunkPos) -> plank_nbt::Compound {
                <$type>::structures_tag(self, chunk)
            }
        }
    };
}

source!(NoiseChunkGenerator);
source!(FlatWorld);

/// The flat settings and dimension of the oracle's flat case `name`.
fn flat_case(name: &str) -> (FlatSettings, &'static str) {
    let layers = |layers: &[(&str, u32)]| {
        layers
            .iter()
            .map(|(block, height)| FlatLayerSpec::new(*block, *height))
            .collect()
    };
    let all_dimensions = |block: &str, biome: &str| FlatSettings {
        layers: layers(&[("minecraft:bedrock", 1), (block, 3)]),
        biome: biome.to_owned(),
        features: false,
        lakes: false,
        structure_overrides: None,
        generate_structures: true,
    };
    match name {
        "nether" => (
            all_dimensions("minecraft:basalt", "minecraft:basalt_deltas"),
            "minecraft:the_nether",
        ),
        "end" => (
            all_dimensions("minecraft:end_stone", "minecraft:the_end"),
            "minecraft:the_end",
        ),
        "features" => (
            FlatSettings {
                layers: layers(&[
                    ("minecraft:bedrock", 1),
                    ("minecraft:stone", 125),
                    ("minecraft:dirt", 3),
                    ("minecraft:grass_block", 1),
                    ("minecraft:short_grass", 1),
                ]),
                features: true,
                lakes: true,
                structure_overrides: Some(Vec::new()),
                generate_structures: true,
                ..FlatSettings::classic()
            },
            "minecraft:overworld",
        ),
        _ => (
            FlatSettings {
                generate_structures: true,
                ..FlatSettings::classic()
            },
            "minecraft:overworld",
        ),
    }
}

fn parse_chunk(text: &str) -> Option<ChunkPos> {
    let (x, z) = text.split_once(',')?;
    Some(ChunkPos::new(x.parse().ok()?, z.parse().ok()?))
}

/// The generator spec of a level (`nether`, `end`, else the overworld) and level type.
fn spec(dim: &str, preset: &str) -> Result<GeneratorSpec, PipelineError> {
    let source = |source: Result<BiomeSource, _>| {
        source.map_err(|error: plank_worldgen::biome::BiomeSourceError| {
            PipelineError(error.to_string())
        })
    };
    match (dim, preset) {
        ("nether", _) => GeneratorSpec::nether(),
        ("end", _) => GeneratorSpec::end(),
        (_, "amplified") => GeneratorSpec::new(
            "minecraft:amplified",
            source(BiomeSource::multi_noise("minecraft:overworld"))?,
            "minecraft:overworld",
        ),
        (_, "large_biomes") => GeneratorSpec::new(
            "minecraft:large_biomes",
            source(BiomeSource::multi_noise("minecraft:overworld"))?,
            "minecraft:overworld",
        ),
        (_, "single_biome" | "single_biome_surface") => GeneratorSpec::new(
            "minecraft:overworld",
            source(BiomeSource::fixed("minecraft:plains"))?,
            "minecraft:overworld",
        ),
        _ => GeneratorSpec::overworld(),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(index) = args.iter().position(|arg| arg == "--version") {
        let version = args.get(index + 1).cloned().unwrap_or_default();
        let version = match version.as_str() {
            "26.4" => plank_data::GameVersion::V26_4,
            _ => plank_data::GameVersion::V26_3,
        };
        let rest: Vec<String> = args
            .iter()
            .enumerate()
            .filter(|(position, _)| *position != index && *position != index + 1)
            .map(|(_, arg)| arg.clone())
            .collect();
        plank_data::game_data::with_version(version, || run(rest));
        return;
    }
    run(args);
}

fn run(args: Vec<String>) {
    // Every path below reads dimension types or the synchronized biome registry from
    // the official server jars (the flat and no-structures paths included).
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut args = args.into_iter().peekable();
    let (mut dim, mut preset, mut structures) = (String::new(), String::new(), true);
    let mut snbt = false;
    let mut brief = false;
    let mut layers: Option<(i32, i32)> = None;
    let mut flat = None;
    while let Some(flag) = args.next_if(|arg| arg.starts_with("--")) {
        match flag.as_str() {
            "--dim" => dim = args.next().unwrap_or_default(),
            "--preset" => preset = args.next().unwrap_or_default(),
            "--flat" => flat = args.next(),
            "--no-structures" => structures = false,
            "--snbt" => snbt = true,
            "--brief" => brief = true,
            "--layers" => {
                let text = args.next().unwrap_or_default();
                let mut parts = text.split(',').map(|value| value.parse().unwrap_or(0));
                let from = parts.next().unwrap_or(0);
                layers = Some((from, parts.next().unwrap_or(from)));
            }
            _ => println!("FAIL unknown flag {flag}"),
        }
    }
    let mode = args.next().unwrap_or_default();
    let seed: i64 = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or_default();
    if let Some(name) = flat {
        let (settings, dimension) = flat_case(&name);
        let dimension =
            plank_data::dimension::dimension_type(dimension).expect("flat case dimension");
        let generator = match FlatGenerator::from_settings(&settings, dimension, seed) {
            Ok((generator, _)) => generator,
            Err(error) => {
                println!("FAIL flat generator {error}");
                return;
            }
        };
        let Some(world) = generator.world() else {
            println!("NODECORATION {name}");
            return;
        };
        let rest: Vec<String> = args.collect();
        match mode.as_str() {
            "starts" => starts(world, &rest),
            "scan" => scan(world, &rest, brief),
            "blocks" => blocks(world, seed, &rest, snbt, brief, layers),
            _ => println!("FAIL unknown flat mode {mode}"),
        }
        return;
    }
    if structures {
        plank_mojang::testing::install_templates().expect("official server jar templates");
    }
    let generator = match spec(&dim, &preset).and_then(|spec| NoiseChunkGenerator::new(seed, spec))
    {
        Ok(generator) => generator.with_structures(structures),
        Err(error) => {
            println!("FAIL generator {error}");
            return;
        }
    };
    let rest: Vec<String> = args.collect();
    match mode.as_str() {
        "starts" => starts(&generator, &rest),
        "scan" => scan(&generator, &rest, brief),
        "hunt" => hunt(&generator, &rest),
        "beard" => beard(&generator, &rest),
        "blocks" => blocks(&generator, seed, &rest, snbt, brief, layers),
        "biomes" => biomes(&generator, seed, &rest),
        "column" => column(&generator, &rest),
        _ => println!("FAIL unknown mode {mode}"),
    }
}

/// The terrain-status states of the column at `x`, `z`.
fn column(generator: &NoiseChunkGenerator, args: &[String]) {
    let (Some(x), Some(z)) = (
        args.first().and_then(|value| value.parse::<i32>().ok()),
        args.get(1).and_then(|value| value.parse::<i32>().ok()),
    ) else {
        return;
    };
    let chunk = generator.terrain_chunk(ChunkPos::new(x >> 4, z >> 4), generator.dimension());
    let top = chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0);
    let (lx, lz) = (
        usize::try_from(x & 15).unwrap_or(0),
        usize::try_from(z & 15).unwrap_or(0),
    );
    for y in chunk.min_y()..top {
        println!("B {x} {y} {z} {}", chunk.block(lx, y, lz));
    }
}

/// The noise biome of every quart cell of the listed chunks.
fn biomes(generator: &NoiseChunkGenerator, seed: i64, args: &[String]) {
    let registry = plank_data::registry::synced_registry("minecraft:worldgen/biome");
    let dimension = generator.dimension();
    let (bottom, top) = (
        dimension.min_y >> 2,
        (dimension.min_y + dimension.height) >> 2,
    );
    for chunk in args.iter().filter_map(|text| parse_chunk(text)) {
        for qy in bottom..top {
            for qz in chunk.z * 4..chunk.z * 4 + 4 {
                for qx in chunk.x * 4..chunk.x * 4 + 4 {
                    let id = generator.noise_biome(qx, qy, qz);
                    let name = registry.and_then(|r| r.entry(id)).unwrap_or("?");
                    println!("BC {seed} {qx} {qy} {qz} {name}");
                }
            }
        }
    }
}

/// The oracle's `starts` scan without the piece dumps.
/// A block state as `name[key=value,...]`, properties in name order: the probe's `NY` form.
fn state_text(state: u16) -> String {
    let Some(block) = plank_data::blocks::block_of_state(state) else {
        return format!("unknown:{state}");
    };
    let mut text = block.name.to_owned();
    if let Some(properties) = block.property_values(state)
        && !properties.is_empty()
    {
        text.push('[');
        for (index, (name, value)) in properties.iter().enumerate() {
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

/// One `NY <y> name[key=value]*count ...` line per layer (Z then X), like the probe's dump.
fn dump_layers(chunk: &plank_world::Chunk, from: i32, to: i32) {
    let top = chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0) - 1;
    for y in from.max(chunk.min_y())..=to.min(top) {
        let mut row = format!("NY {y}");
        let mut last: Option<String> = None;
        let mut run = 0;
        for index in 0..=256usize {
            let text = (index < 256).then(|| {
                let (x, z) = (index % 16, index / 16);
                state_text(chunk.block(x, y, z))
            });
            if text != last && run > 0 {
                row.push(' ');
                row.push_str(last.as_deref().unwrap_or("?"));
                row.push('*');
                row.push_str(&run.to_string());
                run = 0;
            }
            last = text;
            run += 1;
        }
        println!("{row}");
    }
}

fn scan(generator: &dyn Source, args: &[String], brief: bool) {
    let radius: i32 = args
        .first()
        .and_then(|value| value.parse().ok())
        .unwrap_or_default();
    let env = generator.structure_env();
    let cache = generator.structure_starts();
    let placement = cache.placement(env);
    let sets: Vec<usize> = cache.possible_sets(&env).to_vec();
    let mut chunks = Vec::new();
    for z in -radius..=radius {
        for x in -radius..=radius {
            chunks.push(ChunkPos::new(x, z));
        }
    }
    for chunk in args.iter().skip(1).filter_map(|text| parse_chunk(text)) {
        if chunk.x.abs() > radius || chunk.z.abs() > radius {
            chunks.push(chunk);
        }
    }
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut first: BTreeMap<String, ChunkPos> = BTreeMap::new();
    for chunk in chunks {
        let hit = sets.iter().any(|&set| {
            env.registry
                .sets()
                .get(set)
                .is_some_and(|set| placement.is_structure_chunk(set, chunk.x, chunk.z))
        });
        if !hit {
            continue;
        }
        let starts = cache.starts(&env, chunk);
        let mut lines = BTreeMap::new();
        for shared in &starts.starts {
            let start = shared.lock().expect("start lock");
            let (Some(structure), Some(bbox)) = (start.structure.as_ref(), start.bbox()) else {
                continue;
            };
            let hash = canonical_hash(&Tag::Compound(start_tag(&start))).cast_signed();
            lines.insert(
                structure.id.clone(),
                format!(
                    "ST {} {} {} {} {} {} {} {} {} {} {hash}",
                    structure.id,
                    chunk.x,
                    chunk.z,
                    start.pieces.len(),
                    bbox.min_x,
                    bbox.min_y,
                    bbox.min_z,
                    bbox.max_x,
                    bbox.max_y,
                    bbox.max_z
                ),
            );
        }
        for (id, line) in lines {
            if !brief {
                println!("{line}");
            }
            *counts.entry(id.clone()).or_default() += 1;
            first.entry(id).or_insert(chunk);
        }
    }
    for (id, chunk) in &first {
        println!("FIRST {id} {} {}", chunk.x, chunk.z);
    }
    for (id, count) in counts {
        println!("SUM {id} {count}");
    }
}

/// `hunt <radius> <structure id>...`: the first start of each id inside the square, by
/// walking the placement of its set (no scan of every other structure).
fn hunt(generator: &dyn Source, args: &[String]) {
    let radius: i32 = args
        .first()
        .and_then(|value| value.parse().ok())
        .unwrap_or_default();
    let env = generator.structure_env();
    let cache = generator.structure_starts();
    let placement = cache.placement(env);
    for id in &args[1..] {
        let Some(structure) = env.registry.structure(id) else {
            println!("FAIL unknown structure {id}");
            continue;
        };
        let mut found = false;
        for &set_index in cache.possible_sets(&env) {
            let set = &env.registry.sets()[set_index];
            if !set
                .structures
                .iter()
                .any(|entry| entry.structure.id == structure.id)
            {
                continue;
            }
            'search: for z in -radius..=radius {
                for x in -radius..=radius {
                    if !placement.is_structure_chunk(set, x, z) {
                        continue;
                    }
                    if let Some(shared) = cache.start(&env, ChunkPos::new(x, z), structure.index) {
                        let start = shared.lock().expect("start lock");
                        if let Some(bbox) = start.bbox() {
                            println!(
                                "HUNT {id} {x} {z} {} {} {} {} {} {} {}",
                                start.pieces.len(),
                                bbox.min_x,
                                bbox.min_y,
                                bbox.min_z,
                                bbox.max_x,
                                bbox.max_y,
                                bbox.max_z
                            );
                            found = true;
                            break 'search;
                        }
                    }
                }
            }
            if found {
                break;
            }
        }
        if !found {
            println!("FAIL no start for {id} in {radius}");
        }
    }
}

fn starts(generator: &dyn Source, args: &[String]) {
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

fn beard(generator: &NoiseChunkGenerator, args: &[String]) {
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
        let dimension = generator.dimension();
        let top = dimension.min_y + dimension.height;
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
                let mut y = dimension.min_y + 1;
                while y < top {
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

fn blocks(
    generator: &dyn Source,
    seed: i64,
    args: &[String],
    snbt: bool,
    brief: bool,
    layers: Option<(i32, i32)>,
) {
    let dimension = generator.dimension();
    let dump = std::env::var("DUMP").ok();
    let env = generator.structure_env();
    let structure_ids: HashSet<&str> = env
        .registry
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
                if !brief {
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
        }
        let mut trace = Trace::default();
        trace.dump = dump.as_ref().and_then(|dump| {
            dump.split(';').find_map(|entry| {
                let (dump_case, feature) = entry.split_once(':')?;
                (dump_case == case.to_string()).then(|| feature.to_owned())
            })
        });
        let chunks =
            generator.decorate_around(center, dimension, Some(&mut trace), &case.to_string());
        for (label, feature, writes, hash) in &trace.entries {
            if brief {
                continue;
            }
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
        if let Some((from, to)) = layers {
            dump_layers(chunk, from, to);
        }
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
        // `TICKS=1`: every scheduled tick of the centre (the oracle's `-Dticklist` `TK` lines,
        // with registry ids in place of names).
        if std::env::var_os("TICKS").is_some() {
            for (kind, ticks) in [("block", &proto.block_ticks), ("fluid", &proto.fluid_ticks)] {
                for tick in ticks {
                    println!(
                        "TK {case} {kind} {} {} {} {} {}",
                        tick.pos.x, tick.pos.y, tick.pos.z, tick.kind, tick.delay
                    );
                }
            }
        }
        // The oracle's `E` lines: world position and the saved tag with sorted keys (floats
        // aside, the canonical text is vanilla's), sorted.
        let mut block_entities: Vec<String> = chunk
            .block_entities()
            .live()
            .iter()
            .map(|(pos, entity)| {
                let mut nbt = entity.nbt.clone();
                // Vanilla does not save the items of a container that still has a loot table.
                if nbt.contains_key("LootTable") && nbt.get("Items") == Some(&Tag::List(Vec::new()))
                {
                    nbt.remove("Items");
                }
                format!(
                    "E {case} {} {} {} {}",
                    x * 16 + i32::from(pos.x),
                    pos.y,
                    z * 16 + i32::from(pos.z),
                    canonical_snbt(&Tag::Compound(nbt))
                )
            })
            .collect();
        block_entities.sort();
        if !brief {
            for line in block_entities {
                println!("{line}");
            }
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
        // `--snbt`: the canonical text of the structures compound, for a field diff.
        if snbt {
            println!(
                "KD {case} {}",
                canonical_snbt(&Tag::Compound(structures.clone()))
            );
        }
        let (count, hash) = entity_hash(&proto.entities);
        println!("N {case} {count} {hash}");
        // `ENTITIES=1`: the centre's entities (the oracle's `-DentityDump` `NE` lines).
        if std::env::var_os("ENTITIES").is_some() {
            let mut lines: Vec<String> = proto
                .entities
                .iter()
                .map(|entity| {
                    let mut entity = entity.clone();
                    entity.remove("UUID");
                    canonical_snbt(&Tag::Compound(entity))
                })
                .collect();
            lines.sort();
            for line in lines {
                println!("NE {case} {line}");
            }
        }
    }
}

/// The oracle's `N` recipe: FNV-1a over the sorted canonical SNBT lines (`UUID` stripped).
fn entity_hash(entities: &[plank_nbt::Compound]) -> (usize, i64) {
    let mut lines: Vec<String> = entities
        .iter()
        .map(|entity| {
            let mut entity = entity.clone();
            entity.remove("UUID");
            canonical_snbt(&Tag::Compound(entity))
        })
        .collect();
    lines.sort();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in lines.join("\n").bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    (lines.len(), hash.cast_signed())
}
