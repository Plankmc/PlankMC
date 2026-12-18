//! Jigsaw tests: pool data decoding, and starts against the structure oracle
//! (`dev-notes/oracle/data/structure-starts-<seed>.txt`, lines `ST`, `PH`, `PC`).

use std::fmt::Write as _;

use plank_nbt::Tag;
use plank_types::ChunkPos;

use crate::pipeline::OverworldGenerator;
use crate::structure::nbt::{canonical_hash, canonical_snbt, piece_tag, start_tag};
use crate::structure::{StructureEnv, StructureStart};

/// The jigsaw structures layer 7 generates.
const JIGSAW_IDS: [&str; 9] = [
    "minecraft:village_plains",
    "minecraft:village_desert",
    "minecraft:village_savanna",
    "minecraft:village_snowy",
    "minecraft:village_taiga",
    "minecraft:pillager_outpost",
    "minecraft:ancient_city",
    "minecraft:trail_ruins",
    "minecraft:trial_chambers",
];

fn is_jigsaw(id: &str) -> bool {
    JIGSAW_IDS.contains(&id) || id.starts_with("minecraft:abandoned_camp_")
}

fn start(env: &StructureEnv<'_>, id: &str, x: i32, z: i32) -> StructureStart {
    let structure = env.registry.structure(id).unwrap();
    structure.generate(env, ChunkPos::new(x, z), 0)
}

/// The oracle's `ST` line of a valid start.
fn start_line(id: &str, start: &StructureStart) -> String {
    let bbox = start.bbox().unwrap().to_array();
    let hash = canonical_hash(&Tag::Compound(start_tag(start))).cast_signed();
    format!(
        "ST {id} {} {} {} {} {} {} {} {} {} {hash}",
        start.chunk.x,
        start.chunk.z,
        start.pieces.len(),
        bbox[0],
        bbox[1],
        bbox[2],
        bbox[3],
        bbox[4],
        bbox[5],
    )
}

/// The oracle's `PH` lines of a start.
fn piece_lines(id: &str, start: &StructureStart) -> Vec<String> {
    start
        .pieces
        .iter()
        .enumerate()
        .map(|(i, piece)| {
            let tag = piece_tag(piece.as_ref());
            let bb = canonical_snbt(tag.get("BB").unwrap());
            let hash = canonical_hash(&Tag::Compound(tag)).cast_signed();
            format!(
                "PH {id} {} {} {i} minecraft:jigsaw {bb} {hash}",
                start.chunk.x, start.chunk.z
            )
        })
        .collect()
}

#[test]
fn every_jigsaw_pool_decodes() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let source = plank_data::worldgen::current_tables().template_pools;
    let mut failures = Vec::new();
    for (id, _) in source {
        if let Err(error) = super::pool::try_pool(id) {
            failures.push(format!("{id}: {error}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// One oracle `ST` line per jigsaw structure kind, seed 0
/// (`dev-notes/oracle/data/structure-starts-0.txt`): piece count, box and start hash.
const ORACLE_SEED_0: [&str; 10] = [
    "ST minecraft:village_plains -117 -120 123 -1963 36 -1964 -1811 119 -1829 6230837554795625698",
    "ST minecraft:village_desert 104 -168 64 1610 50 -2722 1710 98 -2633 -5892854001403502237",
    "ST minecraft:village_savanna 34 -66 92 507 50 -1132 633 93 -960 -5018721924042319994",
    "ST minecraft:village_snowy 210 -45 234 3293 54 -765 3430 159 -627 6212854898592534674",
    "ST minecraft:village_taiga 1 186 115 -57 50 2888 111 96 3063 -4539546183701334459",
    "ST minecraft:pillager_outpost 36 103 11 533 58 1620 604 111 1691 -6938183001222212952",
    "ST minecraft:ancient_city 50 79 90 682 -64 1146 921 -10 1388 -7862716837727098146",
    "ST minecraft:trail_ruins 38 -27 18 586 33 -455 659 76 -408 -8943607763695783745",
    "ST minecraft:trial_chambers -95 -126 220 -1613 -63 -2075 -1488 9 -1931 3822116415504094099",
    "ST minecraft:abandoned_camp_forest -53 -108 2 -865 53 -1748 -826 84 -1715 9063942287323773874",
];

#[test]
fn starts_match_the_oracle() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let generator = OverworldGenerator::new(0).unwrap();
    let env = generator.structure_env();
    for line in ORACLE_SEED_0 {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let (x, z) = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
        let start = start(&env, parts[1], x, z);
        assert!(start.is_valid(), "{line}");
        assert_eq!(start_line(parts[1], &start), line);
    }
}

/// Compares every jigsaw `ST` line of an oracle starts file (`ORACLE_STARTS`, seed
/// `ORACLE_SEED`) with Plank's start in that chunk; with `ORACLE_PIECES` set, also the `PH`
/// lines, printing the first differing piece per start.
#[test]
#[ignore = "needs oracle files"]
#[allow(clippy::print_stdout, reason = "a report for oracle sweeps")]
fn compare_with_oracle_starts() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let seed: i64 = std::env::var("ORACLE_SEED").map_or(0, |s| s.parse().unwrap());
    let only = std::env::var("ORACLE_ONLY").ok();
    let text = std::fs::read_to_string(std::env::var("ORACLE_STARTS").unwrap()).unwrap();
    let generator = OverworldGenerator::new(seed).unwrap();
    let env = generator.structure_env();
    let mut per_type: std::collections::BTreeMap<String, (usize, usize)> =
        std::collections::BTreeMap::new();
    let mut report = String::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.first() != Some(&"ST") || !is_jigsaw(parts[1]) {
            continue;
        }
        let id = parts[1];
        if only.as_deref().is_some_and(|only| !id.contains(only)) {
            continue;
        }
        let (x, z): (i32, i32) = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
        let start = start(&env, id, x, z);
        let ours = if start.is_valid() {
            start_line(id, &start)
        } else {
            "invalid".to_owned()
        };
        let entry = per_type.entry(id.to_owned()).or_default();
        entry.0 += 1;
        if ours == line {
            entry.1 += 1;
            continue;
        }
        writeln!(report, "oracle: {line}\nplank:  {ours}").unwrap();
        if start.is_valid() {
            let prefix = format!("PH {id} {x} {z} ");
            let oracle_pieces: Vec<&str> =
                text.lines().filter(|l| l.starts_with(&prefix)).collect();
            let ours = piece_lines(id, &start);
            if let Some(i) = (0..oracle_pieces.len().max(ours.len()))
                .find(|&i| oracle_pieces.get(i).copied() != ours.get(i).map(String::as_str))
            {
                writeln!(
                    report,
                    "  first piece diff {i}:\n  oracle {:?}\n  plank  {:?}",
                    oracle_pieces.get(i),
                    ours.get(i)
                )
                .unwrap();
                let pc = format!("PC {id} {x} {z} {i} ");
                if let Some(oracle_pc) = text.lines().find(|l| l.starts_with(&pc)) {
                    let tag = piece_tag(start.pieces[i].as_ref());
                    writeln!(
                        report,
                        "  oracle {oracle_pc}\n  plank  {pc}{}",
                        canonical_snbt(&Tag::Compound(tag))
                    )
                    .unwrap();
                }
            }
        }
    }
    let mut total = (0, 0);
    for (id, (count, matched)) in &per_type {
        writeln!(report, "{id}: {matched}/{count}").unwrap();
        total.0 += count;
        total.1 += matched;
    }
    writeln!(report, "total: {}/{}", total.1, total.0).unwrap();
    println!("{report}");
    assert_eq!(total.0, total.1);
}

/// Compares the structure writes of an oracle blocks file (`ORACLE_BLOCKS`, seed
/// `ORACLE_SEED`): for every case whose start is a jigsaw structure (or the cases listed in
/// `ORACLE_CASES`, comma separated), the 3×3 decoration with structures on gives one `G`
/// line per structure that wrote blocks in a chunk, and the centre chunk a `C` line.
#[test]
#[ignore = "needs oracle files"]
#[allow(
    clippy::print_stdout,
    clippy::too_many_lines,
    reason = "a report for oracle sweeps"
)]
fn compare_with_oracle_blocks() {
    use crate::feature::level::Trace;
    use crate::pipeline::{chunk_block_hash, heightmap_hash};
    use plank_world::HeightmapKind;

    let seed: i64 = std::env::var("ORACLE_SEED").map_or(0, |s| s.parse().unwrap());
    let text = std::fs::read_to_string(std::env::var("ORACLE_BLOCKS").unwrap()).unwrap();
    let wanted: Option<Vec<String>> = std::env::var("ORACLE_CASES")
        .ok()
        .map(|cases| cases.split(',').map(str::to_owned).collect());
    let generator = OverworldGenerator::new(seed).unwrap().with_structures(true);
    let env = generator.structure_env();
    let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
    let mut report = String::new();
    let mut failures = 0;
    for line in text.lines().filter(|line| line.starts_with("CASE ")) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let case = parts[1];
        let (x, z): (i32, i32) = (parts[3].parse().unwrap(), parts[4].parse().unwrap());
        let oracle_g: Vec<&str> = text
            .lines()
            .filter(|l| l.starts_with(&format!("G {case} ")))
            .collect();
        let selected = match &wanted {
            Some(cases) => cases.iter().any(|c| c == case),
            None => oracle_g
                .iter()
                .any(|l| l.split_whitespace().nth(4).is_some_and(is_jigsaw)),
        };
        if !selected {
            continue;
        }
        let mut trace = Trace::default();
        trace.dump = std::env::var("ORACLE_DUMP").ok();
        let chunks =
            generator.decorate_around(ChunkPos::new(x, z), dimension, Some(&mut trace), case, None);
        if let Ok(path) = std::env::var("ORACLE_DUMP_OUT") {
            let lines: Vec<String> = trace
                .dumped
                .iter()
                .map(|(x, y, z, state)| format!("W {x} {y} {z} {state}"))
                .collect();
            std::fs::write(
                format!("{path}-{case}.txt"),
                lines.join(
                    "
",
                ),
            )
            .unwrap();
        }
        let ours: Vec<String> = trace
            .entries
            .iter()
            .filter(|(_, feature, writes, _)| {
                *writes > 0 && env.registry.structure(feature).is_some()
            })
            .map(|(label, feature, writes, hash)| format!("G {label} {feature} {writes} {hash}"))
            .collect();
        for expected in &oracle_g {
            let status = if ours.iter().any(|l| l == expected) {
                "ok  "
            } else {
                failures += 1;
                "DIFF"
            };
            let key: Vec<&str> = expected.split_whitespace().take(5).collect();
            let key = key.join(" ");
            let mine = ours
                .iter()
                .find(|l| l.starts_with(&format!("{key} ")))
                .map_or("-", String::as_str);
            writeln!(report, "{status} oracle {expected}\n     plank  {mine}").unwrap();
        }
        for extra in ours.iter().filter(|l| {
            let key: Vec<&str> = l.split_whitespace().take(5).collect();
            let key = key.join(" ");
            !oracle_g.iter().any(|o| o.starts_with(&format!("{key} ")))
        }) {
            failures += 1;
            writeln!(report, "EXTRA plank {extra}").unwrap();
        }
        if let Some(proto) = chunks.get(&ChunkPos::new(x, z)) {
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
            let ours_c = format!(
                "C {case} {x} {z} {} {}",
                chunk_block_hash(chunk),
                heights.join(" ")
            );
            let oracle_c = text
                .lines()
                .find(|l| l.starts_with(&format!("C {case} ")))
                .unwrap_or("-");
            let status = if ours_c == oracle_c { "ok  " } else { "DIFF" };
            writeln!(report, "{status} oracle {oracle_c}\n     plank  {ours_c}").unwrap();
        }
    }
    println!("{report}");
    assert_eq!(failures, 0);
}
