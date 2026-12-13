//! Structure placement against the official 26.3 server (M12 layer 7).
//!
//! The oracle's `placement` mode prints, per possible structure set in registry order, the set
//! line, the 128 stronghold ring positions and every chunk the placement picks
//! (`isStructureChunk`, rows by z then x). These tests rebuild the same lines and compare an
//! FNV-1a hash per set over ±128 chunks, plus the first stronghold positions verbatim.
//!
//! The ignored `placement_trace` test writes the lines for a whole oracle square to the file
//! named by `PLANK_PLACEMENT_OUT` (seed from `PLANK_PLACEMENT_SEED`, radius from
//! `PLANK_PLACEMENT_RADIUS`), for a direct diff against the oracle's output.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use std::fmt::Write as _;

use plank_worldgen::pipeline::OverworldGenerator;
use plank_worldgen::structure::starts::StartCache;

/// The oracle's lines for `seed` over `radius`, grouped per set.
fn placement_lines(seed: i64, radius: i32) -> Vec<(String, Vec<String>)> {
    let generator = OverworldGenerator::new(seed).unwrap();
    let env = generator.structure_env();
    let cache = StartCache::new();
    let placement = cache.placement(env);
    let mut sets = Vec::new();
    for &index in cache.possible_sets(&env) {
        let set = &env.registry.sets()[index];
        let mut lines = Vec::new();
        let mut header = format!("SET {}", set.id);
        for entry in &set.structures {
            write!(header, " {}*{}", entry.structure.id, entry.weight).unwrap();
        }
        lines.push(header);
        if let Some(rings) = cache.rings().positions(&env, set) {
            for (i, pos) in rings.positions().iter().enumerate() {
                lines.push(format!("RING {} {i} {} {}", set.id, pos.x, pos.z));
            }
        }
        for z in -radius..=radius {
            for x in -radius..=radius {
                if placement.is_structure_chunk(set, x, z) {
                    lines.push(format!("P {} {x} {z}", set.id));
                }
            }
        }
        sets.push((set.id.clone(), lines));
    }
    sets
}

fn fnv(lines: &[String]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for line in lines {
        for byte in line.bytes().chain(std::iter::once(b'\n')) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

fn check(seed: i64, expected: &[(&str, usize, u64)], rings: &[(i32, i32)]) {
    let sets = placement_lines(seed, 128);
    let actual: Vec<(&str, usize, u64)> = sets
        .iter()
        .map(|(id, lines)| (id.as_str(), lines.len(), fnv(lines)))
        .collect();
    assert_eq!(actual, expected, "seed {seed}");
    let strongholds = &sets
        .iter()
        .find(|(id, _)| id == "minecraft:strongholds")
        .unwrap()
        .1;
    for (i, (x, z)) in rings.iter().enumerate() {
        assert_eq!(
            strongholds[1 + i],
            format!("RING minecraft:strongholds {i} {x} {z}"),
            "seed {seed}"
        );
    }
}

#[test]
#[ignore = "writes a full placement trace for a manual diff against the oracle"]
fn placement_trace() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let seed = std::env::var("PLANK_PLACEMENT_SEED").map_or(0, |seed| seed.parse().unwrap());
    let radius = std::env::var("PLANK_PLACEMENT_RADIUS").map_or(256, |r| r.parse().unwrap());
    let out = std::env::var("PLANK_PLACEMENT_OUT").unwrap();
    let mut text = String::new();
    for (_, lines) in placement_lines(seed, radius) {
        for line in lines {
            text.push_str(&line);
            text.push('\n');
        }
    }
    std::fs::write(out, text).unwrap();
}

#[test]
fn seed_0_matches_the_oracle() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(
        0,
        &[
            ("minecraft:abandoned_camp", 44, 0x1046_adde_9a1a_81a3),
            ("minecraft:ancient_cities", 117, 0x0177_34c3_5f7c_ad22),
            ("minecraft:buried_treasures", 681, 0xdaee_e628_3fe7_a804),
            ("minecraft:desert_pyramids", 67, 0xe2fc_f2b2_a6c9_c50f),
            ("minecraft:igloos", 66, 0x0eae_ec43_560e_9bdc),
            ("minecraft:jungle_temples", 66, 0xb743_f7a3_c828_c1af),
            ("minecraft:mineshafts", 259, 0x032b_93ba_af9f_bb5c),
            ("minecraft:ocean_monuments", 65, 0x14e9_d390_1f47_67e9),
            ("minecraft:ocean_ruins", 166, 0xe256_025c_d43a_3611),
            ("minecraft:pillager_outposts", 10, 0xa2f9_3428_3208_7592),
            ("minecraft:ruined_portals", 43, 0x7879_3701_2bdb_74ea),
            ("minecraft:shipwrecks", 114, 0x2489_1577_4611_c276),
            ("minecraft:strongholds", 132, 0x2c8d_c64b_73e2_aaa9),
            ("minecraft:swamp_huts", 66, 0xd7f4_af36_7b6f_1b43),
            ("minecraft:trail_ruins", 59, 0x5a7f_afef_849a_ec56),
            ("minecraft:trial_chambers", 57, 0x0aa0_bf2a_b241_0234),
            ("minecraft:villages", 58, 0x8255_20a8_7a81_cc36),
            ("minecraft:woodland_mansions", 14, 0x09f2_49de_f4a4_a214),
        ],
        &[(-13, -106), (125, 57), (-87, 71), (-73, -346)],
    );
}

#[test]
fn seed_1234567_matches_the_oracle() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(
        1_234_567,
        &[
            ("minecraft:abandoned_camp", 50, 0x02b8_6ab2_b7a4_b660),
            ("minecraft:ancient_cities", 108, 0xb382_ecf2_1f47_cd2e),
            ("minecraft:buried_treasures", 689, 0xfb72_9eca_3a00_0745),
            ("minecraft:desert_pyramids", 68, 0xc296_51a3_c281_5fea),
            ("minecraft:igloos", 66, 0x2fe1_6621_899c_350e),
            ("minecraft:jungle_temples", 65, 0x58fd_5855_135e_54c3),
            ("minecraft:mineshafts", 298, 0xd1e6_26c2_3678_7136),
            ("minecraft:ocean_monuments", 65, 0x0599_15fc_729b_6c88),
            ("minecraft:ocean_ruins", 158, 0x50d9_4828_4d30_11cd),
            ("minecraft:pillager_outposts", 8, 0xb40d_c661_251b_6478),
            ("minecraft:ruined_portals", 43, 0x017f_8a81_0ef8_9fe4),
            ("minecraft:shipwrecks", 114, 0x918e_c8f6_b6d8_8a47),
            ("minecraft:strongholds", 131, 0x48f4_6a84_977b_3ef1),
            ("minecraft:swamp_huts", 67, 0x5327_f080_99d8_3c97),
            ("minecraft:trail_ruins", 62, 0xbc10_6fab_d0db_ca13),
            ("minecraft:trial_chambers", 61, 0xfdf8_5dc4_46ed_68ea),
            ("minecraft:villages", 60, 0x0c6d_5a95_fd7a_1060),
            ("minecraft:woodland_mansions", 15, 0xf41a_d01b_b09d_df5c),
        ],
        &[(11, 143), (-127, -62), (88, -60), (-171, 273)],
    );
}
