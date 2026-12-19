//! Placement-order pinning for trunk placers and the fungus cap: each case places one
//! configured feature into a small chunk region with a fixed random and records whether
//! it placed, how many writes it made and in which order (the trace hash), and the
//! random's next value. The trace hash mixes every write in order, so these pins catch
//! a changed draw order or placement order even where the final blocks would look alike.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use rustc_hash::FxHashMap;

use plank_data::blocks::{block_of_state, default_state};
use plank_data::dimension::dimension_type;
use plank_game::loot::random::RandomSource;
use plank_types::{BlockPos, ChunkPos};
use plank_world::Chunk;
use plank_worldgen::feature::FeatureContext;
use plank_worldgen::feature::level::{FeatureLevel, ProtoChunk, Trace};
use plank_worldgen::feature::provider::HeightContext;
use plank_worldgen::feature::{FeatureCompiler, FeatureSet};
use plank_worldgen::random::Random;

const ORIGIN: BlockPos = BlockPos::new(8, 64, 8);

fn plains(_: i32, _: i32, _: i32) -> u32 {
    plank_worldgen::plains_biome_id()
}

struct Outcome {
    placed: bool,
    next: i64,
    writes: u32,
    write_hash: i64,
    dumped: Vec<(i32, i32, i32, u16)>,
}

/// Places `feature` at [`ORIGIN`] over a five-block floor of `floor`, with `random_seed`.
fn run_case(
    features: &FeatureSet,
    dimension_id: &str,
    sea_level: i32,
    feature: &str,
    floor: &str,
    random_seed: i64,
) -> Outcome {
    let configured = features.configured(feature).unwrap();
    let dimension = dimension_type(dimension_id).unwrap();
    let biome = plank_worldgen::plains_biome_id();
    let center = ORIGIN.chunk();
    let floor_state = default_state(floor).unwrap();
    let mut chunks = FxHashMap::default();
    for dz in -2..=2 {
        for dx in -2..=2 {
            let pos = ChunkPos::new(center.x + dx, center.z + dz);
            let mut chunk = Chunk::empty(pos, dimension, biome);
            for y in ORIGIN.y - 5..ORIGIN.y {
                for z in 0..16_usize {
                    for x in 0..16_usize {
                        let index = usize::try_from((y - chunk.min_y()) >> 4).unwrap();
                        let local_y = usize::try_from((y - chunk.min_y()) & 15).unwrap();
                        chunk
                            .section_mut(index)
                            .unwrap()
                            .set_block(x, local_y, z, floor_state);
                    }
                }
            }
            chunks.insert(pos, ProtoChunk::new(chunk));
        }
    }
    let mut trace = Trace::default();
    trace.dump = Some(feature.to_owned());
    let mut random = Random::legacy(random_seed);
    let placed = {
        let mut level =
            FeatureLevel::new(&mut chunks, center, 0, sea_level, &plains).with_trace(&mut trace);
        level.trace_begin("0", feature);
        let heights = HeightContext {
            min_y: level.min_y(),
            height: level.height(),
            sea_level,
        };
        let mut context = FeatureContext {
            level: &mut level,
            heights,
        };
        let placed = configured.place(&mut context, &mut random, ORIGIN);
        level.trace_finish();
        placed
    };
    let (_, _, writes, write_hash) = trace.entries[0].clone();
    Outcome {
        placed,
        next: random.next_long(),
        writes,
        write_hash,
        dumped: trace.dumped,
    }
}

fn name_counts(dumped: &[(i32, i32, i32, u16)]) -> BTreeMap<String, usize> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for &(_, _, _, state) in dumped {
        let name = block_of_state(state).map_or("?", |block| block.name);
        *counts.entry(name.to_owned()).or_default() += 1;
    }
    counts
}

/// A tree case: placed, writes, write-order hash, random tail.
fn tree_case(features: &FeatureSet, feature: &str, seed: i64) -> Outcome {
    run_case(
        features,
        "minecraft:overworld",
        63,
        feature,
        "minecraft:grass_block",
        seed,
    )
}

fn outcome_of(outcome: &Outcome) -> (bool, u32, i64, i64) {
    (
        outcome.placed,
        outcome.writes,
        outcome.write_hash,
        outcome.next,
    )
}

fn count_named(outcome: &Outcome, name: &str) -> usize {
    name_counts(&outcome.dumped).get(name).copied().unwrap_or(0)
}

/// The four-column dark oak: the lean draws, the per-cell branch draws and the
/// attachment order are pinned. Seed 2 grows branch logs beyond what the 2x2 column
/// alone can hold, so the branch loop and its draws are exercised.
#[test]
fn dark_oak_draw_and_placement_order() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::builtin().unwrap();
    let outcome = tree_case(&features, "minecraft:dark_oak", 2);
    assert_eq!(
        outcome_of(&outcome),
        (
            true,
            483,
            8_117_075_501_999_790_400,
            -2_735_820_219_478_632_339
        )
    );
    assert!(count_named(&outcome, "minecraft:dark_oak_log") >= 40);
}

/// The forking acacia: both lean walks and the unconditional second direction draw
/// are pinned. Seed 3 places more logs than the main walk alone can, so the side
/// branch walk is exercised too.
#[test]
fn forking_draw_and_placement_order() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::builtin().unwrap();
    let outcome = tree_case(&features, "minecraft:acacia", 3);
    assert_eq!(
        outcome_of(&outcome),
        (
            true,
            200,
            -6_506_356_863_854_780_626,
            4_193_584_240_156_362_355
        )
    );
    assert!(count_named(&outcome, "minecraft:acacia_log") >= 11);
}

/// The fancy oak: the per-level radius then angle draws, the limb attempts and the
/// limb finishing order are pinned. Seed 5 places many limb logs.
#[test]
fn fancy_draw_and_placement_order() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::builtin().unwrap();
    let outcome = tree_case(&features, "minecraft:fancy_oak", 5);
    assert_eq!(
        outcome_of(&outcome),
        (
            true,
            1064,
            -8_565_462_980_700_603_585,
            4_044_347_177_351_347_406
        )
    );
    assert!(count_named(&outcome, "minecraft:oak_log") >= 25);
}

/// The crimson fungus cap: the per-level radius draws, the cell visit order and the
/// draws inside the drop and cap block calls are pinned. Seed 23 grows a tall cap
/// with vines hanging from it.
#[test]
fn fungus_cap_draw_and_placement_order() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::builtin().unwrap();
    let outcome = run_case(
        &features,
        "minecraft:the_nether",
        32,
        "minecraft:crimson_fungus",
        "minecraft:crimson_nylium",
        23,
    );
    assert_eq!(
        outcome_of(&outcome),
        (
            true,
            224,
            -6_014_523_506_603_055_519,
            4_401_803_648_355_353_460
        )
    );
    assert!(count_named(&outcome, "minecraft:crimson_stem") >= 50);
    assert!(count_named(&outcome, "minecraft:weeping_vines") >= 1);
}

/// The planted crimson fungus: no huge draw, and the obstruction clearing before
/// each stem block. Seed 2 grows a tall stem (the doubling draw hits).
#[test]
fn fungus_planted_draw_and_placement_order() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::builtin().unwrap();
    let outcome = run_case(
        &features,
        "minecraft:the_nether",
        32,
        "minecraft:crimson_fungus_planted",
        "minecraft:crimson_nylium",
        2,
    );
    assert_eq!(
        outcome_of(&outcome),
        (
            true,
            111,
            -4_643_305_556_424_848_399,
            9_073_888_784_222_535_071
        )
    );
    assert!(count_named(&outcome, "minecraft:crimson_stem") >= 20);
}

/// The mangrove roots: the column check, the per-direction simulation draws in
/// direction order and the placement draws after all simulations are pinned.
/// Seed 13 grows long roots reaching the width limit.
#[test]
fn mangrove_root_draw_and_placement_order() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::builtin().unwrap();
    let outcome = tree_case(&features, "minecraft:mangrove", 13);
    assert_eq!(
        outcome_of(&outcome),
        (
            true,
            452,
            6_887_418_026_912_688_842,
            851_006_357_433_314_983
        )
    );
    assert!(count_named(&outcome, "minecraft:mangrove_roots") >= 25);
}

/// The cactus column: every layer height is sampled before any block is placed,
/// then the providers draw per placed block. Seed 3 grows the full column.
#[test]
fn block_column_draw_and_placement_order() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::builtin().unwrap();
    let outcome = tree_case(&features, "minecraft:cactus", 3);
    assert_eq!(
        outcome_of(&outcome),
        (
            true,
            3,
            9_034_956_234_035_912_065,
            -3_592_491_610_238_171_408
        )
    );
    assert!(count_named(&outcome, "minecraft:cactus") >= 3);
}

/// The clay ground patch: the depth-3 ground replacement (sample, compare,
/// replace-or-refuse, step inwards) per surface column is pinned. Seed 0
/// replaces a wide patch three blocks deep.
#[test]
fn patch_ground_draw_and_placement_order() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::builtin().unwrap();
    let outcome = tree_case(&features, "minecraft:clay_with_dripleaves", 0);
    assert_eq!(
        outcome_of(&outcome),
        (
            true,
            908,
            -8_917_673_576_893_353_544,
            -3_429_307_565_399_109_911
        )
    );
    assert!(count_named(&outcome, "minecraft:clay") >= 800);
}
