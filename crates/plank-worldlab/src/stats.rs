//! Statistical comparison of normal (noise) worlds.
//!
//! Paper does not generate the same noise world twice: decoration follows its scheduling, and
//! features that cross chunk borders (ore blobs, trees, whose random stream shifts after one
//! failed attempt) depend on it. Two Paper worlds of one seed differ in about 80,000 blocks
//! over 81 chunks, so an exact block-by-block comparison with Plank would only measure that
//! noise. For `level-type=normal` the disk comparison therefore keeps what is deterministic
//! exact (which chunks exist, their biomes) and compares the rest by statistics:
//!
//! * **Groups.** Every block is counted in one group ([`group_of`]): each ore (its deepslate
//!   variant included), logs and leaves per wood type, grass and flowers, water, lava, air,
//!   each stone and soil variant, the dungeon blocks, and every other block by its name; block
//!   entities count per type (`be.<type>`).
//! * **Area totals.** Per group, the totals over the compared area must agree within
//!   `rel * m + z * sqrt(m * k)`, where `m` is the mean of the two totals: a relative part for
//!   what scheduling moves and a Poisson part for rare groups, with `k` the group's clump size
//!   ([`dispersion`]: a tree is dozens of blocks that appear or not together, so wood groups
//!   scatter far more than ores, which Paper reproduces almost exactly). Groups with fewer
//!   than [`Tolerance::min_total`] blocks on average are listed but not judged.
//! * **Per chunk.** Per group, the mean over chunks of the absolute difference of the two
//!   chunk counts must stay within `chunk_rel * c + chunk_z * sqrt(c * k)`, `c` being the mean
//!   count per chunk.
//! * **Heightmaps.** Per client heightmap, the means over the area and the mean absolute
//!   difference of the chunk means must be within a few tenths of a block, and the share of
//!   columns with the same height must not fall below the floor.
//!
//! The tolerances ([`Tolerance::default`]) are calibrated from two Paper worlds of the same
//! seed (`worldlab compare-stats --a --b`): every number below was chosen so that the
//! Paper-versus-Paper comparison passes with a margin, and the comparison prints how close each
//! statistic came to its limit (`ratio`, 1.0 = at the limit) so the margin stays visible.

// Counts of blocks and columns are far below 2^52: converting them to `f64` is exact.
#![allow(clippy::cast_precision_loss)]

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::diff::Verdict;
use crate::model::{ChunkCoord, HeightmapType, NormalizedChunk, NormalizedWorld};

/// The limits a comparison applies.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tolerance {
    /// Poisson multiplier of the area totals.
    pub z: f64,
    /// Relative part of the area totals.
    pub rel: f64,
    /// Poisson multiplier of the per-chunk mean absolute difference.
    pub chunk_z: f64,
    /// Relative part of the per-chunk mean absolute difference.
    pub chunk_rel: f64,
    /// Groups with fewer blocks than this (mean of both sides, whole area) are not judged.
    pub min_total: f64,
    /// Largest difference of a heightmap's area mean, in blocks.
    pub height_mean: f64,
    /// Largest mean absolute difference of a heightmap's chunk means, in blocks.
    pub height_chunk_mad: f64,
    /// Smallest share of columns whose heightmap value is the same on both sides.
    pub height_agreement: f64,
}

impl Default for Tolerance {
    fn default() -> Self {
        // Calibrated from two Paper pregenerations of seed 1234567890, radius 4 (81 chunks):
        // 50 groups judged, worst area ratio 0.77 (rooted dirt) and worst per-chunk ratio 0.61 (vines)
        // with these values; heightmap means differ by 0.4 blocks, chunk means by 1.9, and
        // 54 % (world surface, motion blocking) and 92 % (no leaves) of the columns agree.
        Self {
            z: 5.0,
            rel: 0.05,
            chunk_z: 4.0,
            chunk_rel: 0.25,
            min_total: 100.0,
            height_mean: 1.0,
            height_chunk_mad: 3.0,
            height_agreement: 0.30,
        }
    }
}

/// How many blocks of a group appear or vanish together (its clump size), which scales the
/// Poisson part of the tolerances. Calibrated from two Paper worlds of one seed: ores, stone
/// variants, plants and fluids scatter like independent blocks or less (1); trees and the
/// rooted azalea trees of lush caves come in objects of dozens to hundreds of blocks; bubble
/// columns depend on which chunks were full when their post-processing ran.
pub fn dispersion(group: &str) -> f64 {
    if group.starts_with("wood.") {
        16.0
    } else if group == "fluid.bubble_column" {
        8.0
    } else if matches!(group, "block.rooted_dirt" | "block.hanging_roots") {
        100.0
    } else {
        1.0
    }
}

/// The group a block state belongs to (`name` is a canonical state, properties allowed).
pub fn group_of(state: &str) -> String {
    let name = state.split('[').next().unwrap_or(state);
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    match name {
        "air" | "cave_air" | "void_air" => return "air".to_owned(),
        "water" => return "fluid.water".to_owned(),
        "lava" => return "fluid.lava".to_owned(),
        "bubble_column" => return "fluid.bubble_column".to_owned(),
        "ancient_debris" => return "ore.ancient_debris".to_owned(),
        "spawner" | "chest" | "mossy_cobblestone" | "cobblestone" => {
            return format!("dungeon.{name}");
        }
        "short_grass" | "tall_grass" | "fern" | "large_fern" => {
            return format!("plant.{name}");
        }
        _ => {}
    }
    if FLOWERS.contains(&name) {
        return "plant.flowers".to_owned();
    }
    if let Some(ore) = name.strip_suffix("_ore") {
        return format!("ore.{}", ore.strip_prefix("deepslate_").unwrap_or(ore));
    }
    if let Some(raw) = name.strip_prefix("raw_") {
        return format!("ore.raw_{}", raw.trim_end_matches("_block"));
    }
    if let Some(wood) = name.strip_suffix("_leaves") {
        return format!("wood.{wood}.leaves");
    }
    for suffix in ["_log", "_wood", "_stem", "_hyphae"] {
        if let Some(wood) = name.strip_suffix(suffix) {
            let wood = wood.strip_prefix("stripped_").unwrap_or(wood);
            return format!("wood.{wood}.log");
        }
    }
    format!("block.{name}")
}

/// Plants the generators place as flowers (for the `plant.flowers` group).
const FLOWERS: [&str; 27] = [
    "dandelion",
    "poppy",
    "blue_orchid",
    "allium",
    "azure_bluet",
    "red_tulip",
    "orange_tulip",
    "white_tulip",
    "pink_tulip",
    "oxeye_daisy",
    "cornflower",
    "lily_of_the_valley",
    "sunflower",
    "lilac",
    "rose_bush",
    "peony",
    "torchflower",
    "pitcher_plant",
    "wildflowers",
    "pink_petals",
    "cactus_flower",
    "open_eyeblossom",
    "closed_eyeblossom",
    "firefly_bush",
    "leaf_litter",
    "bush",
    "dry_grass",
];

/// What one chunk contributes: block counts per group, block entity counts, and heightmap
/// means.
#[derive(Debug, Default, Clone)]
struct Summary {
    groups: BTreeMap<String, u64>,
    /// Counts of the flower blocks by name (part of `plant.flowers`), for the detail lines.
    flowers: BTreeMap<String, u64>,
}

fn summarize(chunk: &NormalizedChunk, cache: &mut HashMap<String, String>) -> Summary {
    let mut groups: BTreeMap<String, u64> = BTreeMap::new();
    let mut flowers: BTreeMap<String, u64> = BTreeMap::new();
    for section in &chunk.sections {
        let blocks = &section.blocks;
        let mut counts = vec![0u64; blocks.palette.len()];
        if blocks.indices.is_empty() {
            if let Some(first) = counts.first_mut() {
                *first = crate::model::SECTION_BLOCKS as u64;
            }
        } else {
            for &index in &blocks.indices {
                if let Some(slot) = counts.get_mut(usize::from(index)) {
                    *slot += 1;
                }
            }
        }
        for (entry, count) in blocks.palette.iter().zip(counts) {
            if count == 0 {
                continue;
            }
            let group = cache
                .entry(entry.clone())
                .or_insert_with(|| group_of(entry))
                .clone();
            *groups.entry(group).or_default() += count;
            let name = entry.split('[').next().unwrap_or(entry);
            let name = name.strip_prefix("minecraft:").unwrap_or(name);
            if FLOWERS.contains(&name) {
                *flowers.entry(name.to_owned()).or_default() += count;
            }
        }
    }
    for entity in &chunk.block_entities {
        let kind = entity
            .kind
            .strip_prefix("minecraft:")
            .unwrap_or(&entity.kind);
        *groups.entry(format!("be.{kind}")).or_default() += 1;
    }
    Summary { groups, flowers }
}

/// One group's row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupRow {
    /// Group name ([`group_of`]).
    pub group: String,
    /// Total over the area on the left side.
    pub left: u64,
    /// Total over the area on the right side.
    pub right: u64,
    /// `|left - right|` over the allowed difference (1.0 = at the limit).
    pub total_ratio: f64,
    /// Mean over chunks of the absolute difference of the two chunk counts.
    pub chunk_mad: f64,
    /// Chunk mean absolute difference over its allowance (1.0 = at the limit).
    pub chunk_ratio: f64,
    /// Whether the group had enough blocks to be judged.
    pub judged: bool,
}

impl GroupRow {
    /// Whether the group passes (unjudged groups pass).
    pub fn ok(&self) -> bool {
        !self.judged || (self.total_ratio <= 1.0 && self.chunk_ratio <= 1.0)
    }
}

/// One client heightmap's row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeightRow {
    /// `WORLD_SURFACE`, `MOTION_BLOCKING` or `MOTION_BLOCKING_NO_LEAVES`.
    pub heightmap: String,
    /// Mean height over the area, left side.
    pub left_mean: f64,
    /// Mean height over the area, right side.
    pub right_mean: f64,
    /// Mean over chunks of the absolute difference of the chunk means.
    pub chunk_mad: f64,
    /// Share of columns with the same value on both sides.
    pub agreement: f64,
    /// Whether the row is within the tolerance.
    pub ok: bool,
}

/// The result of a statistical comparison.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatsReport {
    /// Title, e.g. `Statistics: Paper vs Plank (normal world)`.
    pub title: String,
    /// Label of the left side.
    pub left_label: String,
    /// Label of the right side.
    pub right_label: String,
    /// Chunks FULL on both sides.
    pub chunks: usize,
    /// The limits applied.
    pub tolerance: Tolerance,
    /// Every group, the worst ratio first.
    pub groups: Vec<GroupRow>,
    /// The three client heightmaps.
    pub heightmaps: Vec<HeightRow>,
    /// Flower blocks (left, right) by name, the blocks behind `plant.flowers`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub flowers: BTreeMap<String, (u64, u64)>,
    /// What was not judged and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

impl StatsReport {
    /// `Equal` (within tolerance), `Different`, or `NotCompared` without chunks.
    pub fn verdict(&self) -> Verdict {
        if self.chunks == 0 {
            Verdict::NotCompared
        } else if self.groups.iter().all(GroupRow::ok) && self.heightmaps.iter().all(|h| h.ok) {
            Verdict::Equal
        } else {
            Verdict::Different
        }
    }

    /// The judged groups.
    pub fn judged(&self) -> impl Iterator<Item = &GroupRow> {
        self.groups.iter().filter(|g| g.judged)
    }

    /// The groups outside the tolerance.
    pub fn failing(&self) -> impl Iterator<Item = &GroupRow> {
        self.groups.iter().filter(|g| !g.ok())
    }

    /// The judged group with the largest area-total ratio.
    pub fn worst_total(&self) -> Option<&GroupRow> {
        self.judged()
            .max_by(|a, b| a.total_ratio.total_cmp(&b.total_ratio))
    }

    /// The judged group with the largest per-chunk ratio.
    pub fn worst_chunk(&self) -> Option<&GroupRow> {
        self.judged()
            .max_by(|a, b| a.chunk_ratio.total_cmp(&b.chunk_ratio))
    }

    /// One line with the verdict and how close the statistics came to their limits (the
    /// calibration line).
    pub fn summary_line(&self) -> String {
        let total = self.worst_total().map_or_else(
            || "no judged group".to_owned(),
            |g| format!("worst area ratio {:.2} ({})", g.total_ratio, g.group),
        );
        let chunk = self.worst_chunk().map_or_else(String::new, |g| {
            format!(", worst per-chunk ratio {:.2} ({})", g.chunk_ratio, g.group)
        });
        let heights: Vec<String> = self
            .heightmaps
            .iter()
            .map(|h| {
                format!(
                    "{} agreement {:.3}",
                    h.heightmap.to_lowercase(),
                    h.agreement
                )
            })
            .collect();
        format!(
            "{}: {} chunks, {} groups judged of {}, {total}{chunk}; {}",
            self.verdict().token(),
            self.chunks,
            self.judged().count(),
            self.groups.len(),
            heights.join(", ")
        )
    }

    /// The detail lines for the terminal: `plant.flowers` and every group over a ratio of
    /// 1.0 with both totals and both ratios, then the flower blocks by name.
    pub fn detail_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .groups
            .iter()
            .filter(|g| g.group == "plant.flowers" || g.total_ratio > 1.0 || g.chunk_ratio > 1.0)
            .map(|g| {
                format!(
                    "{}: paper {}, plank {}, area ratio {:.2}, per-chunk ratio {:.2}{}",
                    g.group,
                    g.left,
                    g.right,
                    g.total_ratio,
                    g.chunk_ratio,
                    if g.judged { "" } else { " (not judged)" }
                )
            })
            .collect();
        for (name, (left, right)) in &self.flowers {
            lines.push(format!("flower {name}: paper {left}, plank {right}"));
        }
        lines
    }
}

/// One row per group seen on either side, worst first: judged groups first, then failing
/// ones, then by their larger ratio.
fn group_rows(
    totals_left: &BTreeMap<String, u64>,
    totals_right: &BTreeMap<String, u64>,
    mad_sum: &BTreeMap<String, u64>,
    chunks: usize,
    tolerance: &Tolerance,
    pending: (u64, u64),
) -> Vec<GroupRow> {
    let n = chunks.max(1) as f64;
    let mut names: Vec<&String> = totals_left.keys().chain(totals_right.keys()).collect();
    names.sort();
    names.dedup();
    let mut groups: Vec<GroupRow> = names
        .into_iter()
        .map(|group| {
            let l = totals_left.get(group).copied().unwrap_or(0);
            let r = totals_right.get(group).copied().unwrap_or(0);
            let mean = f64::midpoint(l as f64, r as f64);
            let clump = dispersion(group);
            let allowed = tolerance.rel * mean + tolerance.z * (mean * clump).sqrt();
            let per_chunk = mean / n;
            let chunk_mad = mad_sum.get(group).copied().unwrap_or(0) as f64 / n;
            let chunk_allowed =
                tolerance.chunk_rel * per_chunk + tolerance.chunk_z * (per_chunk * clump).sqrt();
            GroupRow {
                group: group.clone(),
                left: l,
                right: r,
                total_ratio: ratio(l.abs_diff(r) as f64, allowed),
                chunk_mad,
                chunk_ratio: ratio(chunk_mad, chunk_allowed),
                judged: mean >= tolerance.min_total
                    && !(pending.0 + pending.1 > 0 && depends_on_post_processing(group)),
            }
        })
        .collect();
    groups.sort_by(|a, b| {
        b.judged
            .cmp(&a.judged)
            .then(
                a.ok().cmp(&b.ok()).then(
                    b.total_ratio
                        .max(b.chunk_ratio)
                        .total_cmp(&a.total_ratio.max(a.chunk_ratio)),
                ),
            )
            .then(a.group.cmp(&b.group))
    });
    groups
}

/// Compares the chunks FULL on both sides of `left` and `right` statistically.
pub fn compare_stats(
    left: &NormalizedWorld,
    right: &NormalizedWorld,
    tolerance: Tolerance,
    title: &str,
) -> StatsReport {
    let common: Vec<ChunkCoord> = left
        .chunks
        .keys()
        .filter(|pos| right.chunks.contains_key(pos))
        .copied()
        .collect();
    let mut cache = HashMap::new();
    let mut totals_left: BTreeMap<String, u64> = BTreeMap::new();
    let mut totals_right: BTreeMap<String, u64> = BTreeMap::new();
    let mut mad_sum: BTreeMap<String, u64> = BTreeMap::new();
    let mut flowers_left: BTreeMap<String, u64> = BTreeMap::new();
    let mut flowers_right: BTreeMap<String, u64> = BTreeMap::new();
    for pos in &common {
        let l = summarize(&left.chunks[pos], &mut cache);
        let r = summarize(&right.chunks[pos], &mut cache);
        for (name, &count) in &l.flowers {
            *flowers_left.entry(name.clone()).or_default() += count;
        }
        for (name, &count) in &r.flowers {
            *flowers_right.entry(name.clone()).or_default() += count;
        }
        for (group, &count) in &l.groups {
            *totals_left.entry(group.clone()).or_default() += count;
            let other = r.groups.get(group).copied().unwrap_or(0);
            *mad_sum.entry(group.clone()).or_default() += count.abs_diff(other);
        }
        for (group, &count) in &r.groups {
            *totals_right.entry(group.clone()).or_default() += count;
            if !l.groups.contains_key(group) {
                *mad_sum.entry(group.clone()).or_default() += count;
            }
        }
    }
    let chunks = common.len();
    let pending = |world: &NormalizedWorld| -> u64 {
        common
            .iter()
            .map(|pos| u64::from(world.chunks[pos].pending_post_processing))
            .sum()
    };
    let (pending_left, pending_right) = (pending(left), pending(right));
    let groups = group_rows(
        &totals_left,
        &totals_right,
        &mad_sum,
        chunks,
        &tolerance,
        (pending_left, pending_right),
    );
    let heightmaps = HeightmapType::CLIENT
        .iter()
        .filter_map(|&kind| height_row(left, right, &common, kind, &tolerance))
        .collect();
    let notes = pending_note(left, right, pending_left, pending_right);
    let mut flower_names: Vec<&String> = flowers_left.keys().chain(flowers_right.keys()).collect();
    flower_names.sort();
    flower_names.dedup();
    let flowers = flower_names
        .into_iter()
        .map(|name| {
            (
                name.clone(),
                (
                    flowers_left.get(name).copied().unwrap_or(0),
                    flowers_right.get(name).copied().unwrap_or(0),
                ),
            )
        })
        .collect();
    StatsReport {
        title: title.to_owned(),
        left_label: left.source.label.clone(),
        right_label: right.source.label.clone(),
        chunks,
        tolerance,
        groups,
        heightmaps,
        flowers,
        notes,
    }
}

/// The note about groups that are not judged because post-processing marks are pending.
fn pending_note(
    left: &NormalizedWorld,
    right: &NormalizedWorld,
    pending_left: u64,
    pending_right: u64,
) -> Vec<String> {
    if pending_left + pending_right == 0 {
        return Vec::new();
    }
    let chunks = |world: &NormalizedWorld| {
        world
            .chunks
            .values()
            .filter(|c| c.pending_post_processing > 0)
            .count()
    };
    vec![format!(
        "Groups that post-processing creates (bubble columns) are not judged: marks are still \
         pending in {} left and {} right chunks ({pending_left} and {pending_right} positions). \
         Vanilla applies them when a player first loads the chunk with its neighbours; a \
         pregenerated world nobody walked still holds them.",
        chunks(left),
        chunks(right)
    )]
}

/// Groups whose blocks exist only after post-processing ran.
fn depends_on_post_processing(group: &str) -> bool {
    group == "fluid.bubble_column"
}

/// `value / allowed`, with 0 for an exact match and infinity for a difference nothing allows.
fn ratio(value: f64, allowed: f64) -> f64 {
    if value <= 0.0 {
        0.0
    } else if allowed <= 0.0 {
        f64::INFINITY
    } else {
        value / allowed
    }
}

fn height_row(
    left: &NormalizedWorld,
    right: &NormalizedWorld,
    common: &[ChunkCoord],
    kind: HeightmapType,
    tolerance: &Tolerance,
) -> Option<HeightRow> {
    let mut sum = (0.0, 0.0);
    let mut mad = 0.0;
    let mut same = 0u64;
    let mut columns = 0u64;
    let mut chunks = 0u64;
    for pos in common {
        let (Some(l), Some(r)) = (
            left.chunks[pos].heightmaps.get(&kind),
            right.chunks[pos].heightmaps.get(&kind),
        ) else {
            continue;
        };
        if l.len() != r.len() || l.is_empty() {
            continue;
        }
        let l_mean = l.iter().map(|&v| f64::from(v)).sum::<f64>() / l.len() as f64;
        let r_mean = r.iter().map(|&v| f64::from(v)).sum::<f64>() / r.len() as f64;
        sum.0 += l_mean;
        sum.1 += r_mean;
        mad += (l_mean - r_mean).abs();
        same += l.iter().zip(r).filter(|(a, b)| a == b).count() as u64;
        columns += l.len() as u64;
        chunks += 1;
    }
    if chunks == 0 {
        return None;
    }
    let n = chunks as f64;
    let (left_mean, right_mean, chunk_mad) = (sum.0 / n, sum.1 / n, mad / n);
    let agreement = same as f64 / columns as f64;
    let ok = (left_mean - right_mean).abs() <= tolerance.height_mean
        && chunk_mad <= tolerance.height_chunk_mad
        && agreement >= tolerance.height_agreement;
    Some(HeightRow {
        heightmap: serde_json::to_value(kind)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| format!("{kind:?}")),
        left_mean,
        right_mean,
        chunk_mad,
        agreement,
        ok,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        NormalizedBlockEntity, NormalizedSection, Paletted, SECTION_BLOCKS, SourceInfo, SourceKind,
    };

    #[test]
    fn blocks_fall_into_sensible_groups() {
        let cases = [
            ("minecraft:air", "air"),
            ("minecraft:cave_air", "air"),
            ("minecraft:water[level=0]", "fluid.water"),
            ("minecraft:lava[level=3]", "fluid.lava"),
            ("minecraft:coal_ore", "ore.coal"),
            ("minecraft:deepslate_coal_ore", "ore.coal"),
            ("minecraft:raw_iron_block", "ore.raw_iron"),
            ("minecraft:ancient_debris", "ore.ancient_debris"),
            ("minecraft:oak_log[axis=y]", "wood.oak.log"),
            ("minecraft:stripped_oak_log[axis=y]", "wood.oak.log"),
            ("minecraft:oak_wood[axis=y]", "wood.oak.log"),
            (
                "minecraft:birch_leaves[distance=1,persistent=false]",
                "wood.birch.leaves",
            ),
            ("minecraft:azalea_leaves", "wood.azalea.leaves"),
            ("minecraft:short_grass", "plant.short_grass"),
            ("minecraft:poppy", "plant.flowers"),
            ("minecraft:spawner", "dungeon.spawner"),
            ("minecraft:mossy_cobblestone", "dungeon.mossy_cobblestone"),
            ("minecraft:tuff", "block.tuff"),
            ("minecraft:granite", "block.granite"),
            ("minecraft:grass_block[snowy=false]", "block.grass_block"),
        ];
        for (state, group) in cases {
            assert_eq!(group_of(state), group, "{state}");
        }
    }

    /// A chunk to build: position, block counts by name, and its height.
    type Spec<'a> = (ChunkCoord, &'a [(&'a str, usize)], i32);

    fn world(label: &str, chunks: &[Spec<'_>]) -> NormalizedWorld {
        let mut world = NormalizedWorld::new(
            SourceInfo {
                kind: SourceKind::PaperDisk,
                label: label.to_owned(),
                details: BTreeMap::new(),
            },
            "minecraft:overworld",
            -4,
            1,
        );
        for (pos, counts, height) in chunks {
            let mut values: Vec<String> = Vec::new();
            for (name, count) in *counts {
                values.extend(std::iter::repeat_n((*name).to_owned(), *count));
            }
            values.resize(SECTION_BLOCKS, "minecraft:air".to_owned());
            let section = NormalizedSection {
                y: -4,
                blocks: Paletted::from_values(values),
                biomes: Paletted::single("minecraft:plains"),
                biome_grid: crate::model::BiomeGrid::Cells,
                noise_biomes: None,
                non_air: None,
                fluids: None,
            };
            let mut heightmaps = BTreeMap::new();
            for kind in HeightmapType::CLIENT {
                heightmaps.insert(kind, vec![*height; crate::model::COLUMNS]);
            }
            world.chunks.insert(
                *pos,
                NormalizedChunk {
                    pos: *pos,
                    status: "minecraft:full".to_owned(),
                    min_section_y: -4,
                    sections: vec![section],
                    heightmaps,
                    light: None,
                    pending_post_processing: 0,
                    block_entities: vec![NormalizedBlockEntity {
                        x: 0,
                        y: 0,
                        z: 0,
                        kind: "minecraft:chest".to_owned(),
                        nbt: None,
                    }],
                },
            );
        }
        world
    }

    const IRON: &str = "minecraft:iron_ore";
    const STONE: &str = "minecraft:stone";

    #[test]
    fn equal_worlds_pass_and_the_summary_line_names_the_verdict() {
        let chunks: Vec<_> = (0..4)
            .map(|x| (ChunkCoord::new(x, 0), &[(STONE, 3000), (IRON, 40)][..], 70))
            .collect();
        let a = world("paper", &chunks);
        let b = world("plank", &chunks);
        let report = compare_stats(&a, &b, Tolerance::default(), "t");
        assert_eq!(report.verdict(), Verdict::Equal);
        assert_eq!(report.chunks, 4);
        let iron = report
            .groups
            .iter()
            .find(|g| g.group == "ore.iron")
            .unwrap();
        assert_eq!((iron.left, iron.right), (160, 160));
        assert!(report.summary_line().starts_with("EQUAL: 4 chunks"));
        let chest = report
            .groups
            .iter()
            .find(|g| g.group == "be.chest")
            .unwrap();
        assert_eq!(chest.left, 4);
        assert!(!chest.judged, "four chests are too few to judge");
    }

    #[test]
    fn scheduling_noise_passes_and_a_missing_ore_fails() {
        let paper: Vec<_> = (0..4)
            .map(|x| (ChunkCoord::new(x, 0), &[(STONE, 3000), (IRON, 100)][..], 70))
            .collect();
        let noisy: Vec<_> = (0..4)
            .map(|x| {
                let iron = if x % 2 == 0 { 108 } else { 94 };
                let stone = if x % 2 == 0 { 3010 } else { 2990 };
                // Leaked vecs keep the slices alive for the test.
                let counts: &'static [(&str, usize)] =
                    Box::leak(Box::new([(STONE, stone), (IRON, iron)]));
                (ChunkCoord::new(x, 0), counts, 70)
            })
            .collect();
        let a = world("paper", &paper);
        let b = world("plank", &noisy);
        assert_eq!(
            compare_stats(&a, &b, Tolerance::default(), "t").verdict(),
            Verdict::Equal
        );

        let no_iron: Vec<_> = (0..4)
            .map(|x| (ChunkCoord::new(x, 0), &[(STONE, 3000)][..], 70))
            .collect();
        let c = world("plank", &no_iron);
        let report = compare_stats(&a, &c, Tolerance::default(), "t");
        assert_eq!(report.verdict(), Verdict::Different);
        let failing: Vec<&str> = report.failing().map(|g| g.group.as_str()).collect();
        assert_eq!(failing, ["ore.iron"]);
        // The failing groups come first, and the terminal details name them.
        assert_eq!(report.groups[0].group, "ore.iron");
        assert!(
            report
                .detail_lines()
                .iter()
                .any(|l| l.starts_with("ore.iron: paper 400, plank 0,"))
        );
    }

    #[test]
    fn flower_details_name_the_totals_and_the_blocks() {
        let chunks: Vec<_> = (0..4)
            .map(|x| {
                (
                    ChunkCoord::new(x, 0),
                    &[
                        (STONE, 3000),
                        ("minecraft:poppy", 30),
                        ("minecraft:dandelion", 20),
                    ][..],
                    70,
                )
            })
            .collect();
        let a = world("paper", &chunks);
        let b = world("plank", &chunks);
        let report = compare_stats(&a, &b, Tolerance::default(), "t");
        assert_eq!(
            report.flowers,
            BTreeMap::from([
                ("dandelion".to_owned(), (80, 80)),
                ("poppy".to_owned(), (120, 120)),
            ])
        );
        let lines = report.detail_lines();
        assert!(
            lines.contains(
                &"plant.flowers: paper 200, plank 200, area ratio 0.00, per-chunk ratio 0.00"
                    .to_owned()
            )
        );
        assert!(lines.contains(&"flower poppy: paper 120, plank 120".to_owned()));
    }

    #[test]
    fn pending_post_processing_excuses_the_bubble_columns_only() {
        let bubbles: &[(&str, usize)] = &[(STONE, 3000), ("minecraft:bubble_column", 200)];
        let none: &[(&str, usize)] = &[(STONE, 3000)];
        let a = world("paper", &[(ChunkCoord::new(0, 0), bubbles, 70)]);
        let mut b = world("plank", &[(ChunkCoord::new(0, 0), none, 70)]);
        let report = compare_stats(&a, &b, Tolerance::default(), "t");
        assert_eq!(report.verdict(), Verdict::Different);

        b.chunks
            .get_mut(&ChunkCoord::new(0, 0))
            .unwrap()
            .pending_post_processing = 12;
        let report = compare_stats(&a, &b, Tolerance::default(), "t");
        assert_eq!(report.verdict(), Verdict::Equal);
        assert_eq!(report.notes.len(), 1);
        let row = report
            .groups
            .iter()
            .find(|g| g.group == "fluid.bubble_column")
            .unwrap();
        assert!(!row.judged);
        // Other groups are still judged.
        let none_iron: &[(&str, usize)] = &[(STONE, 3000), (IRON, 300)];
        let c = world("paper", &[(ChunkCoord::new(0, 0), none_iron, 70)]);
        assert_eq!(
            compare_stats(&c, &b, Tolerance::default(), "t").verdict(),
            Verdict::Different
        );
    }

    #[test]
    fn a_shifted_surface_fails_the_heightmaps_and_no_chunks_is_not_compared() {
        let counts: &[(&str, usize)] = &[(STONE, 3000)];
        let a = world("paper", &[(ChunkCoord::new(0, 0), counts, 70)]);
        let b = world("plank", &[(ChunkCoord::new(0, 0), counts, 74)]);
        let report = compare_stats(&a, &b, Tolerance::default(), "t");
        assert_eq!(report.verdict(), Verdict::Different);
        assert_eq!(report.heightmaps.len(), 3);
        assert!(
            report
                .heightmaps
                .iter()
                .all(|h| !h.ok && h.agreement == 0.0)
        );

        let empty = world("plank", &[]);
        let none = compare_stats(&a, &empty, Tolerance::default(), "t");
        assert_eq!(none.verdict(), Verdict::NotCompared);
    }
}
