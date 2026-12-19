//! Finds chunks where rarely writing placed features write blocks, to choose decoration cases
//! for the official-jar oracle.
//!
//! Usage: `feature_scan <seed> <radius> <target>...` where each target is
//! `<biome>[,<biome>...]@<quart_y>=<feature>[|<feature>...]`. The scan walks 3×3 windows of
//! chunks within `radius` chunks of the origin (four threads, one row of windows at a time);
//! a window whose chunk centres sample one of a target's biomes at that quart height is
//! decorated with only the target's placed features, and every centre-window chunk where one
//! of them wrote prints `HIT <feature> <chunk_x> <chunk_z> <writes>`. A feature stops being
//! searched after `HITS` hits (default 2). The writes come from a filtered decoration, so
//! a hit is a candidate: the full decoration of the case decides. `FULL=1` decorates every
//! placed feature instead (slower, but other features can no longer take the space).

#![allow(clippy::print_stdout, clippy::expect_used, clippy::too_many_lines)]

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

use plank_data::dimension::dimension_type;
use plank_types::ChunkPos;
use plank_worldgen::feature::level::Trace;
use plank_worldgen::pipeline::OverworldGenerator;

struct Target {
    biomes: Vec<u32>,
    quart_y: i32,
    features: Vec<String>,
}

fn main() {
    // The biome names and the overworld dimension type below are read from the
    // official server jar.
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut args = std::env::args().skip(1);
    let seed: i64 = args.next().and_then(|v| v.parse().ok()).unwrap_or_default();
    let radius: i32 = args.next().and_then(|v| v.parse().ok()).unwrap_or(64);
    let wanted: usize = std::env::var("HITS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let targets: Vec<Target> = args
        .filter_map(|arg| {
            let (left, features) = arg.split_once('=')?;
            let (biomes, quart_y) = left.split_once('@')?;
            Some(Target {
                biomes: biomes
                    .split(',')
                    .map(|name| plank_worldgen::biome_id(name).expect("known biome"))
                    .collect(),
                quart_y: quart_y.parse().ok()?,
                features: features.split('|').map(str::to_owned).collect(),
            })
        })
        .collect();
    let full = std::env::var("FULL").is_ok();
    let generator = OverworldGenerator::new(seed).expect("generator");
    let dimension = dimension_type("minecraft:overworld").expect("overworld dimension");
    let hits: Mutex<HashMap<String, usize>> = Mutex::new(HashMap::new());
    let next_row = AtomicI32::new(-radius);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let row = next_row.fetch_add(3, Ordering::SeqCst);
                    if row > radius {
                        break;
                    }
                    let mut column = -radius;
                    while column <= radius {
                        let center = ChunkPos::new(column, row);
                        column += 3;
                        let done = hits.lock().expect("hits").clone();
                        let mut features: Vec<&str> = Vec::new();
                        for target in &targets {
                            let open: Vec<&str> = target
                                .features
                                .iter()
                                .map(String::as_str)
                                .filter(|f| done.get(*f).copied().unwrap_or(0) < wanted)
                                .collect();
                            if open.is_empty() {
                                continue;
                            }
                            let present = (-1..=1).any(|dz| {
                                (-1..=1).any(|dx| {
                                    let biome = generator.noise_biome(
                                        (center.x + dx) * 4 + 2,
                                        target.quart_y,
                                        (center.z + dz) * 4 + 2,
                                    );
                                    target.biomes.contains(&biome)
                                })
                            });
                            if present {
                                features.extend(open);
                            }
                        }
                        if features.is_empty() {
                            continue;
                        }
                        let keep = |id: &str| features.contains(&id);
                        let mut trace = Trace::default();
                        generator.decorate_around(
                            center,
                            dimension,
                            Some(&mut trace),
                            "scan",
                            if full { None } else { Some(&keep) },
                        );
                        let mut found = hits.lock().expect("hits");
                        for (label, feature, writes, _) in &trace.entries {
                            if *writes == 0 || !features.contains(&feature.as_str()) {
                                continue;
                            }
                            let count = found.entry(feature.clone()).or_default();
                            if *count >= wanted {
                                continue;
                            }
                            *count += 1;
                            let chunk = label.trim_start_matches("scan ");
                            println!("HIT {feature} {chunk} {writes}");
                        }
                    }
                }
            });
        }
    });
    println!("DONE");
}
