//! The differ: compares two [`NormalizedWorld`]s and counts differences per category, keeping
//! the first N concrete examples.
//!
//! Left is always the reference (Paper), right the system under test (Plank); reports print
//! the sides with [`DiffReport::left_label`] / [`DiffReport::right_label`].
//!
//! What is counted per category (examples carry the chunk and, where it applies, the absolute
//! block position and the section Y):
//!
//! | Category | Unit | Example position |
//! |---|---|---|
//! | `chunk.only_left` / `chunk.only_right` | chunk FULL on one side only, absent on the other and outside [`Expectations::required`] | chunk |
//! | `chunk.skipped` | chunk a side has but cannot compare (not FULL, unreadable, undecodable), once per side | chunk |
//! | `chunk.missing` | chunk of [`Expectations::required`] a side lacks, or delivered late ([`Expectations::late_left`] / [`Expectations::late_right`]), once per side | chunk |
//! | `chunk.status` | chunk | chunk |
//! | `blocks.state` | block | the block |
//! | `biomes.biome` | 4×4×4 cell | the cell's lowest corner |
//! | `counts.non_air` / `counts.fluid` | section (both sides state it) | section Y |
//! | `heightmap.*` | column (a missing heightmap differs in every column) | `[x, lower Y, z]` |
//! | `light.{sky,block}.state` | light section (null / empty / data) | light section Y |
//! | `light.{sky,block}.level` | block, where both sides have levels | the block |
//! | `light.unknown` | chunk whose light is known on one side only | chunk |
//! | `block_entities` | entry at a position/type on one side only, or whose NBT differs (only between sources of the same family; a missing tag counts as `{}`) | the block |
//! | `ticks.block` / `ticks.fluid` | entry of a chunk's saved `block_ticks` / `fluid_ticks` list that differs from the other side's entry at the same list position (`(id, position, delay, priority)`), or that the other side lacks (M9 D23) | the tick's block |
//! | `ticks.fluid.stale_lava` | a `ticks.fluid` entry that differs only by the delay D23's stale-lava rule excuses ([`crate::known::STALE_LAVA`]) | the tick's block |
//! | `ticks.block.random_delay` | a `ticks.block` entry of a random-delay type (fire, coral, frosted ice, eyeblossoms) that differs only by a delay D3's window excuses ([`crate::known::RANDOM_DELAY`]), or a list holding such entries whose order alone differs (M9b) | the tick's block |
//!
//! The M10 entity scenarios ([`crate::entities`]) add categories the chunk differ never counts
//! ([`Category::ADDED`], through [`add_category`]): `blocks.anvil_damage` (an anvil whose damage
//! stage alone differs), `entities.count`, `entities.count.random`, `entities.position`,
//! `entities.scatter`, `entities.data`, `entities.anvil_item` (saved entity censuses), `craters.ring`,
//! `craters.ring.random` (crater statistics) and `living.health`, `living.food`,
//! `living.timing` (players' health and food); see that module for what each counts.
//!
//! Tick lists are compared only when both sides store them (two Anvil worlds read by
//! [`crate::disk::read_world`]); otherwise the tick categories are not in
//! [`DiffReport::compared`] and a note says why. The lists are ordered: the same entries in
//! another order differ (the order decides which tick runs first after a load), and an example
//! says when two lists hold the same entries in another order. One exception (M9b D3): a
//! chunk's `block_ticks` list holding a random-delay entry on either side is compared as a
//! multiset, because two different draws reorder the saved queue. Its other entries must
//! match exactly (type, position, delay, priority); the random-delay entries are matched by
//! type, position and priority, in delay order, and their delays compared by window.
//!
//! `chunk.skipped` and `chunk.missing` are never excused by the `chunk.only_*` rows of
//! `docs/known-differences.md`: a chunk a side could not decode, or did not send although it
//! was required, always counts. A chunk FULL on one side and skipped on the other is listed in
//! [`DiffReport::only_left`] / [`DiffReport::only_right`] but counted as `chunk.skipped`.
//!
//! Sections are matched by Y; a section present on one side only is compared against
//! `<missing>` values. Equal values short-circuit (palettes are compared as whole
//! vectors first, then through a palette-to-palette map), so equal radius-32 worlds compare in
//! a fraction of a second.
//!
//! **Owner: WP-B.** Types are shared (report, net, run): keep their fields.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::known::{KnownDifference, KnownDifferences, RANDOM_DELAY, STALE_LAVA};
use crate::model::{
    BiomeGrid, COLUMNS, ChunkCoord, ChunkTicks, HeightmapType, LightState, NormalizedBlockEntity,
    NormalizedChunk, NormalizedSection, NormalizedWorld, Paletted, SECTION_BIOMES, SECTION_BLOCKS,
    SavedTickEntry,
};
use crate::settings::DiffOptions;

/// Value shown for a section, heightmap or block entity absent on one side.
const MISSING: &str = "<missing>";
/// Canonical text of an empty compound (a block entity without NBT).
const EMPTY_NBT: &str = "{}";

/// Which comparison a report belongs to (known differences are scoped).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Anvil worlds / in-process generation.
    Disk,
    /// Chunk packets.
    Net,
}

impl Scope {
    /// `disk` or `net` (the `Scope` column of `docs/known-differences.md`).
    pub const fn token(self) -> &'static str {
        match self {
            Self::Disk => "disk",
            Self::Net => "net",
        }
    }
}

/// A kind of difference. Serialized as its [`Category::token`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    /// FULL on the left only.
    OnlyLeft,
    /// FULL on the right only.
    OnlyRight,
    /// A chunk a side has but cannot compare (not FULL, unreadable, undecodable).
    ChunkSkipped,
    /// A required chunk a side lacks, or delivered late.
    ChunkMissing,
    /// Different status (only when both sides keep non-full chunks).
    Status,
    /// Block state at a position.
    BlockState,
    /// Biome of a 4×4×4 cell (the main container of 26.3, or a stored noise container).
    Biome,
    /// A stored 4×4×4 noise biome container (26.4 proto chunks), compared cell by cell next to
    /// the per-block biomes.
    NoiseBiome,
    /// The two sides' biome containers cannot be compared: one holds 4×4×4 cells, the other
    /// one biome per block.
    BiomeGrid,
    /// Section non-air count.
    NonAirCount,
    /// Section fluid count.
    FluidCount,
    /// Heightmap value of a column.
    Heightmap(HeightmapType),
    /// Sky light state of a light section (null / empty / data).
    SkyLightState,
    /// Sky light level of a block (both sides have levels).
    SkyLightLevel,
    /// Block light state of a light section.
    BlockLightState,
    /// Block light level of a block.
    BlockLightLevel,
    /// Light known on one side only (e.g. Paper would relight the chunk).
    LightUnknown,
    /// Block entity set.
    BlockEntity,
    /// An entry of a saved `block_ticks` list (M9).
    TicksBlock,
    /// An entry of a saved `fluid_ticks` list (M9).
    TicksFluid,
    /// A `fluid_ticks` entry that differs only by D23's excused stale-lava delay (M9).
    TicksStaleLava,
    /// A `block_ticks` entry of a random-delay type that differs only by a delay D3's window
    /// excuses, or a list of such entries in another order (M9b).
    TicksRandomDelay,
    /// M10: an anvil whose damage stage alone differs (the chip on landing is drawn from the
    /// unseeded entity random), counted instead of `blocks.state`.
    AnvilDamage,
    /// M10: a census group (entity type, item or block) whose total differs.
    EntityCount,
    /// M10: a census group of a statistical scenario whose totals differ within the bound.
    EntityCountRandom,
    /// M10: an entity without a counterpart within the position tolerance.
    EntityPosition,
    /// M10: an entity whose counterpart lies within the position tolerance but elsewhere
    /// (random spawn motion).
    EntityScatter,
    /// M10: the compared keys or values of a matched entity differ, or an entity is saved
    /// outside its chunk.
    EntityData,
    /// M10: the anvil items of the census whose damage stages differ (a broken falling anvil's
    /// drop).
    AnvilItem,
    /// M10: a crater ring whose mean removed-block counts differ beyond the bound.
    CraterRing,
    /// M10: a crater ring whose means differ within the bound.
    CraterRingRandom,
    /// M10: a player's health (or death) differs beyond the tolerance.
    LivingHealth,
    /// M10: a player's food level differs beyond the tolerance.
    LivingFood,
    /// M10: health or food that differ within the tolerance (real-time sampling).
    LivingTiming,
    /// M11a: a mob scenario metric whose mean over the runs differs beyond the bound.
    MobsMean,
    /// M11a: a mob scenario distribution (displacement, time to target, heat map) that differs.
    MobsDistribution,
    /// M11a: Plank's tick rate under a mob scenario falls below Paper's beyond the bound.
    MobsTps,
}

impl Category {
    /// Every category, in report order.
    pub const ALL: [Self; 39] = [
        Self::OnlyLeft,
        Self::OnlyRight,
        Self::ChunkSkipped,
        Self::ChunkMissing,
        Self::Status,
        Self::BlockState,
        Self::Biome,
        Self::NoiseBiome,
        Self::BiomeGrid,
        Self::NonAirCount,
        Self::FluidCount,
        Self::Heightmap(HeightmapType::WorldSurface),
        Self::Heightmap(HeightmapType::MotionBlocking),
        Self::Heightmap(HeightmapType::MotionBlockingNoLeaves),
        Self::SkyLightState,
        Self::SkyLightLevel,
        Self::BlockLightState,
        Self::BlockLightLevel,
        Self::LightUnknown,
        Self::BlockEntity,
        Self::TicksBlock,
        Self::TicksFluid,
        Self::TicksStaleLava,
        Self::TicksRandomDelay,
        Self::AnvilDamage,
        Self::EntityCount,
        Self::EntityCountRandom,
        Self::EntityPosition,
        Self::EntityScatter,
        Self::EntityData,
        Self::AnvilItem,
        Self::CraterRing,
        Self::CraterRingRandom,
        Self::LivingHealth,
        Self::LivingFood,
        Self::LivingTiming,
        Self::MobsMean,
        Self::MobsDistribution,
        Self::MobsTps,
    ];

    /// The categories of the M10 entity scenarios (`worldlab entities`): never produced by the
    /// chunk differ, added to a report by [`add_category`] (which also lists them as compared).
    pub const ADDED: [Self; 15] = [
        Self::AnvilDamage,
        Self::EntityCount,
        Self::EntityCountRandom,
        Self::EntityPosition,
        Self::EntityScatter,
        Self::EntityData,
        Self::AnvilItem,
        Self::CraterRing,
        Self::CraterRingRandom,
        Self::LivingHealth,
        Self::LivingFood,
        Self::LivingTiming,
        Self::MobsMean,
        Self::MobsDistribution,
        Self::MobsTps,
    ];

    /// The saved tick list categories (compared only when both sides store tick lists).
    pub const TICKS: [Self; 4] = [
        Self::TicksBlock,
        Self::TicksFluid,
        Self::TicksStaleLava,
        Self::TicksRandomDelay,
    ];

    /// The light categories (compared only with [`DiffOptions::compare_light`]).
    pub const LIGHT: [Self; 5] = [
        Self::SkyLightState,
        Self::SkyLightLevel,
        Self::BlockLightState,
        Self::BlockLightLevel,
        Self::LightUnknown,
    ];

    /// The categories of the acceptance check: blocks, biomes and heightmaps.
    pub const TERRAIN: [Self; 5] = [
        Self::BlockState,
        Self::Biome,
        Self::Heightmap(HeightmapType::WorldSurface),
        Self::Heightmap(HeightmapType::MotionBlocking),
        Self::Heightmap(HeightmapType::MotionBlockingNoLeaves),
    ];

    /// Stable token used in reports and in `docs/known-differences.md`.
    pub const fn token(self) -> &'static str {
        match self {
            Self::OnlyLeft => "chunk.only_left",
            Self::OnlyRight => "chunk.only_right",
            Self::ChunkSkipped => "chunk.skipped",
            Self::ChunkMissing => "chunk.missing",
            Self::Status => "chunk.status",
            Self::BlockState => "blocks.state",
            Self::Biome => "biomes.biome",
            Self::NoiseBiome => "biomes.noise",
            Self::BiomeGrid => "biomes.grid",
            Self::NonAirCount => "counts.non_air",
            Self::FluidCount => "counts.fluid",
            Self::Heightmap(HeightmapType::WorldSurface) => "heightmap.world_surface",
            Self::Heightmap(HeightmapType::MotionBlocking) => "heightmap.motion_blocking",
            Self::Heightmap(HeightmapType::MotionBlockingNoLeaves) => {
                "heightmap.motion_blocking_no_leaves"
            }
            Self::SkyLightState => "light.sky.state",
            Self::SkyLightLevel => "light.sky.level",
            Self::BlockLightState => "light.block.state",
            Self::BlockLightLevel => "light.block.level",
            Self::LightUnknown => "light.unknown",
            Self::BlockEntity => "block_entities",
            Self::TicksBlock => "ticks.block",
            Self::TicksFluid => "ticks.fluid",
            Self::TicksStaleLava => crate::known::STALE_LAVA_CATEGORY,
            Self::TicksRandomDelay => crate::known::RANDOM_DELAY_CATEGORY,
            Self::AnvilDamage => crate::known::ANVIL_DAMAGE_CATEGORY,
            Self::EntityCount => "entities.count",
            Self::EntityCountRandom => crate::known::RANDOM_COUNT_CATEGORY,
            Self::EntityPosition => "entities.position",
            Self::EntityScatter => crate::known::SCATTER_CATEGORY,
            Self::EntityData => "entities.data",
            Self::AnvilItem => crate::known::ANVIL_ITEM_CATEGORY,
            Self::CraterRing => "craters.ring",
            Self::CraterRingRandom => crate::known::CRATER_CATEGORY,
            Self::LivingHealth => "living.health",
            Self::LivingFood => "living.food",
            Self::LivingTiming => crate::known::LIVING_TIMING_CATEGORY,
            Self::MobsMean => "mobs.mean",
            Self::MobsDistribution => "mobs.distribution",
            Self::MobsTps => "mobs.tps",
        }
    }

    /// The category with this token.
    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.token() == token)
    }

    /// What one counted difference is (`block`, `chunk`, ...), for reports.
    pub const fn unit(self) -> &'static str {
        match self {
            Self::OnlyLeft
            | Self::OnlyRight
            | Self::ChunkSkipped
            | Self::ChunkMissing
            | Self::Status
            | Self::LightUnknown => "chunk",
            Self::BlockState | Self::SkyLightLevel | Self::BlockLightLevel | Self::AnvilDamage => {
                "block"
            }
            Self::EntityCount
            | Self::EntityCountRandom
            | Self::EntityPosition
            | Self::EntityScatter
            | Self::EntityData
            | Self::AnvilItem => "entity",
            Self::CraterRing | Self::CraterRingRandom => "ring",
            Self::LivingHealth | Self::LivingFood | Self::LivingTiming => "player",
            Self::MobsMean | Self::MobsDistribution | Self::MobsTps => "metric",
            Self::Biome | Self::NoiseBiome => "cell",
            Self::BiomeGrid => "section",
            Self::NonAirCount | Self::FluidCount => "section",
            Self::Heightmap(_) => "column",
            Self::SkyLightState | Self::BlockLightState => "light section",
            Self::BlockEntity => "block entity",
            Self::TicksBlock | Self::TicksFluid | Self::TicksStaleLava | Self::TicksRandomDelay => {
                "tick"
            }
        }
    }
}

impl Serialize for Category {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.token())
    }
}

impl<'de> Deserialize<'de> for Category {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let token = String::deserialize(deserializer)?;
        Self::from_token(&token)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown category `{token}`")))
    }
}

/// One concrete difference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Example {
    /// Chunk.
    pub chunk: ChunkCoord,
    /// Absolute block position, when the difference is about one block / cell / column.
    pub block: Option<[i32; 3]>,
    /// Section Y (or light section Y), when relevant.
    pub section: Option<i32>,
    /// Left value (Paper).
    pub left: String,
    /// Right value (Plank).
    pub right: String,
    /// Extra context.
    pub note: Option<String>,
}

/// All differences of one category.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryDiff {
    /// Category.
    pub category: Category,
    /// Number of differing values (blocks, cells, columns, sections, chunks...).
    pub count: u64,
    /// Number of chunks with at least one difference of this category.
    pub chunks_affected: usize,
    /// Set when the category is listed in `docs/known-differences.md` for this scope.
    pub known: Option<KnownDifference>,
    /// The first [`DiffOptions::max_examples`] examples.
    pub examples: Vec<Example>,
}

/// Overall outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Nothing differs.
    Equal,
    /// Only known differences.
    KnownOnly,
    /// At least one unknown difference.
    Different,
    /// Nothing was compared (no chunk in common, nothing else to count); fails a run.
    NotCompared,
}

impl Verdict {
    /// `EQUAL`, `KNOWN_ONLY`, `DIFFERENT` or `NOT_COMPARED` (reports and the terminal).
    pub const fn token(self) -> &'static str {
        match self {
            Self::Equal => "EQUAL",
            Self::KnownOnly => "KNOWN_ONLY",
            Self::Different => "DIFFERENT",
            Self::NotCompared => "NOT_COMPARED",
        }
    }
}

/// The result of comparing two worlds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffReport {
    /// Title, e.g. `Disk: Paper world vs Plank generator`.
    pub title: String,
    /// Scope (for known differences).
    pub scope: Scope,
    /// Label of the left side (`paper`).
    pub left_label: String,
    /// Label of the right side (`plank`).
    pub right_label: String,
    /// Chunks compared (FULL on both sides).
    pub chunks_compared: usize,
    /// Chunks FULL on the left only.
    pub only_left: Vec<ChunkCoord>,
    /// Chunks FULL on the right only.
    pub only_right: Vec<ChunkCoord>,
    /// Categories that were compared (light and block entities are optional).
    pub compared: Vec<Category>,
    /// Categories with at least one difference, in [`Category::ALL`] order.
    pub categories: Vec<CategoryDiff>,
    /// Chunks per category, for the HTML chunk map: `(chunk, tokens of differing categories)`.
    pub chunk_map: Vec<(ChunkCoord, Vec<Category>)>,
    /// Free-form notes (capture statistics, skipped chunks, timeouts...).
    pub notes: Vec<String>,
}

impl DiffReport {
    /// The overall verdict.
    pub fn verdict(&self) -> Verdict {
        verdict_of(self.chunks_compared, self.categories.iter())
    }

    /// The verdict restricted to some categories (e.g. blocks, biomes and heightmaps for the
    /// acceptance check).
    pub fn verdict_for(&self, categories: &[Category]) -> Verdict {
        verdict_of(
            self.chunks_compared,
            self.categories
                .iter()
                .filter(|c| categories.contains(&c.category)),
        )
    }

    /// Keeps only the categories in `keep` (compared and with differences), for comparisons
    /// where the others are not deterministic (noise worlds, see [`crate::stats`]). Returns
    /// what was dropped with its counts, in category order, so the report can still say it.
    pub fn restrict_to(&mut self, keep: &[Category]) -> Vec<(Category, u64)> {
        let dropped: Vec<(Category, u64)> = self
            .categories
            .iter()
            .filter(|c| !keep.contains(&c.category))
            .map(|c| (c.category, c.count))
            .collect();
        self.categories.retain(|c| keep.contains(&c.category));
        self.compared.retain(|c| keep.contains(c));
        for (_, categories) in &mut self.chunk_map {
            categories.retain(|c| keep.contains(c));
        }
        dropped
    }

    /// The entry of a category, if it has differences.
    pub fn category(&self, category: Category) -> Option<&CategoryDiff> {
        self.categories.iter().find(|c| c.category == category)
    }
}

/// Unknown differences → `Different`; only known ones → `KnownOnly`; none → `Equal`, or
/// `NotCompared` when no chunk was compared (one-sided chunks are categories themselves).
fn verdict_of<'a>(compared: usize, categories: impl Iterator<Item = &'a CategoryDiff>) -> Verdict {
    let mut any = false;
    for category in categories.filter(|c| c.count > 0) {
        if category.known.is_none() {
            return Verdict::Different;
        }
        any = true;
    }
    if any {
        Verdict::KnownOnly
    } else if compared == 0 {
        Verdict::NotCompared
    } else {
        Verdict::Equal
    }
}

/// What a comparison expects beyond the chunks the sources hold (the network comparison: the
/// squares awaited around each visited position).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Expectations {
    /// Chunks both sides must have FULL. A chunk of this area that a side lacks is a
    /// `chunk.missing` difference on that side, never a (possibly known) `chunk.only_*` one.
    pub required: BTreeSet<ChunkCoord>,
    /// Chunks the left side delivered late (e.g. not before the wait for their square timed
    /// out), with why: `chunk.missing` even if they arrived afterwards.
    pub late_left: BTreeMap<ChunkCoord, String>,
    /// The same for the right side.
    pub late_right: BTreeMap<ChunkCoord, String>,
}

/// What one side holds at a position (see [`DiffAccumulator::add_position`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct ChunkSide<'a> {
    /// The FULL chunk, if any.
    pub chunk: Option<&'a NormalizedChunk>,
    /// Why the side has the chunk but cannot compare it (not FULL, unreadable, undecodable).
    pub skipped: Option<&'a str>,
    /// Why the chunk counts as missing although it may be there (e.g. it arrived late).
    pub late: Option<&'a str>,
    /// The chunk's saved tick lists, when the side stores them (compared only when both
    /// sides have the chunk FULL and store tick lists).
    pub ticks: Option<&'a ChunkTicks>,
}

impl ChunkSide<'_> {
    /// `full`, `skipped: <reason>` or `-`, for examples.
    fn describe(&self) -> String {
        match (self.chunk, self.skipped) {
            (Some(_), _) => "full".to_owned(),
            (None, Some(reason)) => format!("skipped: {reason}"),
            (None, None) => "-".to_owned(),
        }
    }
}

/// Compares two worlds chunk by chunk over the chunks FULL on both sides.
pub fn diff_worlds(
    left: &NormalizedWorld,
    right: &NormalizedWorld,
    scope: Scope,
    title: &str,
    options: &DiffOptions,
    known: &KnownDifferences,
) -> DiffReport {
    diff_worlds_expecting(
        left,
        right,
        scope,
        title,
        options,
        known,
        &Expectations::default(),
    )
}

/// [`diff_worlds`] with [`Expectations`]: every position FULL, skipped, required or late on
/// either side is accounted for.
pub fn diff_worlds_expecting(
    left: &NormalizedWorld,
    right: &NormalizedWorld,
    scope: Scope,
    title: &str,
    options: &DiffOptions,
    known: &KnownDifferences,
    expect: &Expectations,
) -> DiffReport {
    let mut acc = DiffAccumulator::new(options.max_examples);
    let compare_nbt = left.source.kind.same_family(right.source.kind);
    let compare_ticks = left.ticks.is_some() && right.ticks.is_some();
    acc.ticks_compared = compare_ticks;
    let skipped_of = |world: &NormalizedWorld| -> BTreeMap<ChunkCoord, String> {
        let mut map = BTreeMap::new();
        for skipped in &world.skipped {
            map.entry(skipped.pos)
                .or_insert_with(|| skipped.reason.clone());
        }
        map
    };
    let (left_skipped, right_skipped) = (skipped_of(left), skipped_of(right));
    let positions: BTreeSet<ChunkCoord> = left
        .chunks
        .keys()
        .chain(right.chunks.keys())
        .chain(left_skipped.keys())
        .chain(right_skipped.keys())
        .chain(&expect.required)
        .chain(expect.late_left.keys())
        .chain(expect.late_right.keys())
        .copied()
        .collect();
    for pos in positions {
        acc.add_position(
            pos,
            side_at(pos, left, &left_skipped, &expect.late_left),
            side_at(pos, right, &right_skipped, &expect.late_right),
            expect.required.contains(&pos),
            options,
            compare_nbt,
        );
    }
    let mut report = acc.finish(
        scope,
        title,
        &left.source.label,
        &right.source.label,
        options,
        known,
    );
    report.notes.push(format!(
        "{} ({}): {} full chunks, {} skipped; {} ({}): {} full chunks, {} skipped",
        left.source.label,
        left.source.kind.name(),
        left.chunks.len(),
        left.skipped.len(),
        right.source.label,
        right.source.kind.name(),
        right.chunks.len(),
        right.skipped.len(),
    ));
    if !compare_nbt && options.compare_block_entities {
        report.notes.push(
            "block entity NBT not compared (disk NBT and network update tags differ by design)"
                .to_owned(),
        );
    }
    match (&left.ticks, &right.ticks) {
        (Some(_), Some(_)) => report.notes.push(format!(
            "saved tick lists compared in order (a block list with random-delay ticks as a multiset, D3): {} {}, {} {}",
            left.source.label,
            tick_totals(left),
            right.source.label,
            tick_totals(right)
        )),
        (Some(_), None) | (None, Some(_)) => {
            let (has, lacks) = if left.ticks.is_some() {
                (left, right)
            } else {
                (right, left)
            };
            report.notes.push(format!(
                "saved tick lists not compared: only {} ({}) stores them, {} ({}) does not",
                has.source.label,
                has.source.kind.name(),
                lacks.source.label,
                lacks.source.kind.name()
            ));
        }
        (None, None) => {}
    }
    report
}

/// Adds the differences of an [`Category::ADDED`] category that a mode computed itself (M10
/// entity scenarios) to `report`: the category is listed as compared, and when `found` holds
/// differences its entry is inserted in [`Category::ALL`] order with at most
/// [`DiffOptions::max_examples`] examples, labelled from `known` (document rows, then the
/// built-in pins) for the report's scope.
pub fn add_category(
    report: &mut DiffReport,
    category: Category,
    found: AddedDifferences,
    options: &DiffOptions,
    known: &KnownDifferences,
) {
    let order = |c: &Category| Category::ALL.iter().position(|a| a == c);
    if !report.compared.contains(&category) {
        report.compared.push(category);
        report.compared.sort_by_key(order);
    }
    if found.count == 0 {
        return;
    }
    let mut examples = found.examples;
    examples.truncate(options.max_examples);
    if let Some(entry) = report
        .categories
        .iter_mut()
        .find(|c| c.category == category)
    {
        entry.count += found.count;
        entry.chunks_affected += found.chunks_affected;
        let room = options.max_examples.saturating_sub(entry.examples.len());
        entry.examples.extend(examples.into_iter().take(room));
        return;
    }
    report.categories.push(CategoryDiff {
        category,
        count: found.count,
        chunks_affected: found.chunks_affected,
        known: known.lookup_or_pin(report.scope, category.token()),
        examples,
    });
    report.categories.sort_by_key(|c| order(&c.category));
}

/// What a mode found for one [`Category::ADDED`] category (see [`add_category`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddedDifferences {
    /// Differing units (blocks, entities, rings, players).
    pub count: u64,
    /// Chunks with at least one of them (0 when the unit is not tied to chunks).
    pub chunks_affected: usize,
    /// Examples, in the order found.
    pub examples: Vec<Example>,
}

impl AddedDifferences {
    /// Counts one difference with its example.
    pub fn push(&mut self, example: Example) {
        self.count += 1;
        self.examples.push(example);
    }
}

/// An empty report of `scope` for a comparison that is not chunk by chunk (M10 entity
/// censuses and living timelines): `compared` units stand in for the compared chunks, so a
/// comparison that compared nothing is still `NOT_COMPARED`.
pub fn empty_report(
    scope: Scope,
    title: &str,
    (left_label, right_label): (&str, &str),
    compared: usize,
) -> DiffReport {
    DiffReport {
        title: title.to_owned(),
        scope,
        left_label: left_label.to_owned(),
        right_label: right_label.to_owned(),
        chunks_compared: compared,
        only_left: Vec::new(),
        only_right: Vec::new(),
        compared: Vec::new(),
        categories: Vec::new(),
        chunk_map: Vec::new(),
        notes: Vec::new(),
    }
}

/// `N block ticks and M fluid ticks in K chunks` over a world's compared (FULL) chunks.
fn tick_totals(world: &NormalizedWorld) -> String {
    let (mut block, mut fluid, mut chunks) = (0, 0, 0);
    for &pos in world.chunks.keys() {
        if let Some(ticks) = world.ticks_at(pos)
            && !ticks.is_empty()
        {
            block += ticks.block.len();
            fluid += ticks.fluid.len();
            chunks += 1;
        }
    }
    format!("{block} block ticks and {fluid} fluid ticks in {chunks} chunks")
}

/// What `world` holds at `pos`.
fn side_at<'a>(
    pos: ChunkCoord,
    world: &'a NormalizedWorld,
    skipped: &'a BTreeMap<ChunkCoord, String>,
    late: &'a BTreeMap<ChunkCoord, String>,
) -> ChunkSide<'a> {
    ChunkSide {
        chunk: world.chunks.get(&pos),
        skipped: skipped.get(&pos).map(String::as_str),
        late: late.get(&pos).map(String::as_str),
        ticks: world.ticks_at(pos),
    }
}

/// Differences of one category so far.
#[derive(Debug, Default)]
struct CategoryState {
    count: u64,
    chunks_affected: usize,
    examples: Vec<Example>,
}

/// Accumulates the differences of chunks into categories (used by [`diff_worlds`]; public so
/// the network comparison can feed chunks one at a time if it wants to).
#[derive(Debug, Default)]
pub struct DiffAccumulator {
    max_examples: usize,
    categories: BTreeMap<Category, CategoryState>,
    chunk_map: Vec<(ChunkCoord, Vec<Category>)>,
    chunks_compared: usize,
    only_left: Vec<ChunkCoord>,
    only_right: Vec<ChunkCoord>,
    /// Compared chunks whose light is unknown on both sides (light not compared there).
    light_unknown_both: usize,
    /// Categories touched by the chunk being compared.
    touched: BTreeSet<Category>,
    /// Whether both sides store tick lists, so the tick categories count as compared (set by
    /// [`diff_worlds_expecting`]; [`DiffAccumulator::add_position`] compares the lists of
    /// every pair it gets either way).
    pub ticks_compared: bool,
}

impl DiffAccumulator {
    /// An empty accumulator keeping `max_examples` examples per category.
    pub fn new(max_examples: usize) -> Self {
        Self {
            max_examples,
            ..Self::default()
        }
    }

    /// Compares one pair of chunks at the same position.
    pub fn add_pair(
        &mut self,
        left: &NormalizedChunk,
        right: &NormalizedChunk,
        options: &DiffOptions,
        compare_block_entity_nbt: bool,
    ) {
        self.touched.clear();
        self.compare_chunks(left, right, options, compare_block_entity_nbt);
        self.chunks_compared += 1;
        self.close(left.pos);
    }

    /// Accounts for one position: compares the chunks when both sides have them FULL, and
    /// counts `chunk.skipped` / `chunk.missing` / `chunk.only_*` otherwise (see the module
    /// docs). `required`: the position is in [`Expectations::required`].
    pub fn add_position(
        &mut self,
        pos: ChunkCoord,
        left: ChunkSide<'_>,
        right: ChunkSide<'_>,
        required: bool,
        options: &DiffOptions,
        compare_block_entity_nbt: bool,
    ) {
        self.touched.clear();
        let mut compared = false;
        match (left.chunk, right.chunk) {
            (Some(l), Some(r)) => {
                self.compare_chunks(l, r, options, compare_block_entity_nbt);
                if let (Some(lt), Some(rt)) = (left.ticks, right.ticks) {
                    self.compare_ticks((l, lt), (r, rt));
                }
                self.chunks_compared += 1;
                compared = true;
            }
            (Some(_), None) => self.only_left.push(pos),
            (None, Some(_)) => self.only_right.push(pos),
            (None, None) => {}
        }
        let (left_text, right_text) = (left.describe(), right.describe());
        for (name, side) in [("left", left), ("right", right)] {
            let found = if side.chunk.is_none() && side.skipped.is_some() {
                Some((
                    Category::ChunkSkipped,
                    format!("not comparable on the {name} side"),
                ))
            } else if let Some(late) = side.late {
                Some((Category::ChunkMissing, format!("{name} side: {late}")))
            } else if side.chunk.is_none() && required {
                Some((
                    Category::ChunkMissing,
                    format!("not sent by the {name} side although required"),
                ))
            } else {
                None
            };
            if let Some((category, note)) = found {
                let mut e = example(pos, None, None, &left_text, &right_text);
                e.note = Some(note);
                self.add(category, 1, vec![e]);
            }
        }
        // A chunk FULL on one side only, with nothing at all on the other and not required:
        // the chunk sets differ (the only case a `chunk.only_*` row may excuse).
        let nothing = |side: &ChunkSide<'_>| side.skipped.is_none() && side.late.is_none();
        match (left.chunk, right.chunk) {
            (Some(_), None) if !required && nothing(&right) => {
                self.add(Category::OnlyLeft, 1, vec![one_sided(pos, "full", "-")]);
            }
            (None, Some(_)) if !required && nothing(&left) => {
                self.add(Category::OnlyRight, 1, vec![one_sided(pos, "-", "full")]);
            }
            _ => {}
        }
        if compared || !self.touched.is_empty() {
            self.close(pos);
        }
    }

    /// Ends the current position: counts it in `chunks_affected` of every category it touched
    /// and adds it to the chunk map.
    fn close(&mut self, pos: ChunkCoord) {
        let touched = std::mem::take(&mut self.touched);
        for category in &touched {
            if let Some(state) = self.categories.get_mut(category) {
                state.chunks_affected += 1;
            }
        }
        self.chunk_map.push((pos, touched.into_iter().collect()));
    }

    /// Every comparison of two FULL chunks (touches the current position).
    fn compare_chunks(
        &mut self,
        left: &NormalizedChunk,
        right: &NormalizedChunk,
        options: &DiffOptions,
        compare_block_entity_nbt: bool,
    ) {
        let pos = left.pos;
        if left.status != right.status {
            let example = Example {
                chunk: pos,
                block: None,
                section: None,
                left: left.status.clone(),
                right: right.status.clone(),
                note: None,
            };
            self.add(Category::Status, 1, vec![example]);
        }
        self.compare_sections(left, right);
        self.compare_heightmaps(left, right);
        if options.compare_light {
            self.compare_light(left, right);
        }
        if options.compare_block_entities {
            self.compare_block_entities(left, right, compare_block_entity_nbt);
        }
    }

    /// Records a chunk FULL on the left side only.
    pub fn add_only_left(&mut self, pos: ChunkCoord) {
        self.touched.clear();
        self.only_left.push(pos);
        self.add(Category::OnlyLeft, 1, vec![one_sided(pos, "full", "-")]);
        self.close(pos);
    }

    /// Records a chunk FULL on the right side only.
    pub fn add_only_right(&mut self, pos: ChunkCoord) {
        self.touched.clear();
        self.only_right.push(pos);
        self.add(Category::OnlyRight, 1, vec![one_sided(pos, "-", "full")]);
        self.close(pos);
    }

    /// The report: categories with differences in [`Category::ALL`] order, labelled with
    /// `known` for `scope`.
    pub fn finish(
        self,
        scope: Scope,
        title: &str,
        left_label: &str,
        right_label: &str,
        options: &DiffOptions,
        known: &KnownDifferences,
    ) -> DiffReport {
        let compared = Category::ALL
            .into_iter()
            .filter(|c| options.compare_light || !Category::LIGHT.contains(c))
            .filter(|c| options.compare_block_entities || *c != Category::BlockEntity)
            .filter(|c| self.ticks_compared || !Category::TICKS.contains(c))
            .filter(|c| !Category::ADDED.contains(c))
            .collect();
        let mut notes = Vec::new();
        if options.compare_light && self.light_unknown_both > 0 {
            // Equal "unknown" light is not evidence of equal light: say so.
            notes.push(format!(
                "light unknown on both sides in {} of {} compared chunks: light not compared there",
                self.light_unknown_both, self.chunks_compared
            ));
        }
        let mut states = self.categories;
        let categories = Category::ALL
            .into_iter()
            .filter_map(|category| {
                let state = states.remove(&category)?;
                (state.count > 0).then(|| CategoryDiff {
                    category,
                    count: state.count,
                    chunks_affected: state.chunks_affected,
                    known: known.lookup_or_pin(scope, category.token()),
                    examples: state.examples,
                })
            })
            .collect();
        DiffReport {
            title: title.to_owned(),
            scope,
            left_label: left_label.to_owned(),
            right_label: right_label.to_owned(),
            chunks_compared: self.chunks_compared,
            only_left: self.only_left,
            only_right: self.only_right,
            compared,
            categories,
            chunk_map: self.chunk_map,
            notes,
        }
    }

    /// How many more examples `category` keeps.
    fn room(&self, category: Category) -> usize {
        let kept = self
            .categories
            .get(&category)
            .map_or(0, |s| s.examples.len());
        self.max_examples.saturating_sub(kept)
    }

    /// Adds `count` differences with (some of) their examples to the current chunk.
    fn add(&mut self, category: Category, count: u64, examples: Vec<Example>) {
        if count == 0 {
            return;
        }
        let max = self.max_examples;
        let state = self.categories.entry(category).or_default();
        state.count += count;
        let room = max.saturating_sub(state.examples.len());
        state.examples.extend(examples.into_iter().take(room));
        self.touched.insert(category);
    }

    fn compare_sections(&mut self, left: &NormalizedChunk, right: &NormalizedChunk) {
        let by_y = |chunk: &NormalizedChunk| -> BTreeMap<i32, usize> {
            chunk
                .sections
                .iter()
                .enumerate()
                .map(|(i, s)| (s.y, i))
                .collect()
        };
        let (left_ys, right_ys) = (by_y(left), by_y(right));
        let ys: BTreeSet<i32> = left_ys.keys().chain(right_ys.keys()).copied().collect();
        for y in ys {
            let missing = || NormalizedSection {
                y,
                blocks: Paletted::single(MISSING),
                biomes: Paletted::single(MISSING),
                biome_grid: BiomeGrid::Cells,
                noise_biomes: None,
                non_air: None,
                fluids: None,
            };
            let l = left_ys.get(&y).map(|&i| &left.sections[i]);
            let r = right_ys.get(&y).map(|&i| &right.sections[i]);
            let (l_owned, r_owned);
            let l = if let Some(l) = l {
                l
            } else {
                l_owned = missing();
                &l_owned
            };
            let r = if let Some(r) = r {
                r
            } else {
                r_owned = missing();
                &r_owned
            };
            self.compare_section(left.pos, l, r);
        }
    }

    fn compare_section(&mut self, pos: ChunkCoord, l: &NormalizedSection, r: &NormalizedSection) {
        let y = l.y;
        let block_pos = |i: usize| {
            [
                pos.x * 16 + local(i & 15),
                y * 16 + local(i >> 8),
                pos.z * 16 + local((i >> 4) & 15),
            ]
        };
        let cell_pos = |i: usize| {
            [
                pos.x * 16 + local(i & 3) * 4,
                y * 16 + local(i >> 4) * 4,
                pos.z * 16 + local((i >> 2) & 3) * 4,
            ]
        };
        let room = self.room(Category::BlockState);
        let (count, examples) =
            diff_paletted(&l.blocks, &r.blocks, SECTION_BLOCKS, room, |i, a, b| {
                example(pos, Some(block_pos(i)), Some(y), a, b)
            });
        self.add(Category::BlockState, count, examples);
        match biome_size(l, r) {
            Some(size) => {
                let room = self.room(Category::Biome);
                let (count, examples) =
                    diff_paletted(&l.biomes, &r.biomes, size, room, |i, a, b| {
                        let at = if size == SECTION_BIOMES {
                            cell_pos(i)
                        } else {
                            block_pos(i)
                        };
                        example(pos, Some(at), Some(y), a, b)
                    });
                self.add(Category::Biome, count, examples);
            }
            None => {
                let grid = |g: BiomeGrid| match g {
                    BiomeGrid::Cells => "4x4x4 cells",
                    BiomeGrid::Blocks => "16x16x16 blocks",
                };
                let e = example(pos, None, Some(y), grid(l.biome_grid), grid(r.biome_grid));
                self.add(Category::BiomeGrid, 1, vec![e]);
            }
        }
        // A noise container is only ever compared with another one, cell by cell.
        if let (Some(l_noise), Some(r_noise)) = (&l.noise_biomes, &r.noise_biomes) {
            let room = self.room(Category::NoiseBiome);
            let (count, examples) =
                diff_paletted(l_noise, r_noise, SECTION_BIOMES, room, |i, a, b| {
                    example(pos, Some(cell_pos(i)), Some(y), a, b)
                });
            self.add(Category::NoiseBiome, count, examples);
        }
        for (category, a, b) in [
            (Category::NonAirCount, l.non_air, r.non_air),
            (Category::FluidCount, l.fluids, r.fluids),
        ] {
            if let (Some(a), Some(b)) = (a, b)
                && a != b
            {
                let e = example(pos, None, Some(y), &a.to_string(), &b.to_string());
                self.add(category, 1, vec![e]);
            }
        }
    }

    fn compare_heightmaps(&mut self, left: &NormalizedChunk, right: &NormalizedChunk) {
        let pos = left.pos;
        for kind in HeightmapType::CLIENT {
            let (left_map, right_map) = (left.heightmaps.get(&kind), right.heightmaps.get(&kind));
            if left_map == right_map {
                continue;
            }
            let category = Category::Heightmap(kind);
            let room = self.room(category);
            let mut count = 0;
            let mut examples = Vec::new();
            for column in 0..COLUMNS {
                let left_y = left_map.and_then(|v| v.get(column)).copied();
                let right_y = right_map.and_then(|v| v.get(column)).copied();
                if left_y == right_y {
                    continue;
                }
                count += 1;
                if examples.len() < room {
                    let lower = left_y.into_iter().chain(right_y).min().unwrap_or_default();
                    let block = [
                        pos.x * 16 + local(column % 16),
                        lower,
                        pos.z * 16 + local(column / 16),
                    ];
                    examples.push(example(
                        pos,
                        Some(block),
                        None,
                        &show(left_y),
                        &show(right_y),
                    ));
                }
            }
            self.add(category, count, examples);
        }
    }

    fn compare_light(&mut self, left: &NormalizedChunk, right: &NormalizedChunk) {
        let pos = left.pos;
        match (&left.light, &right.light) {
            (None, None) => self.light_unknown_both += 1,
            (Some(_), None) | (None, Some(_)) => {
                let (a, b, side) = if left.light.is_some() {
                    ("known", "unknown", "right")
                } else {
                    ("unknown", "known", "left")
                };
                let mut e = example(pos, None, None, a, b);
                e.note = Some(format!("light unknown on the {side} side"));
                self.add(Category::LightUnknown, 1, vec![e]);
            }
            (Some(l), Some(r)) => {
                let base = left.min_section_y - 1;
                self.compare_light_layers(
                    pos,
                    base,
                    &l.sky,
                    &r.sky,
                    (Category::SkyLightState, Category::SkyLightLevel),
                );
                self.compare_light_layers(
                    pos,
                    base,
                    &l.block,
                    &r.block,
                    (Category::BlockLightState, Category::BlockLightLevel),
                );
            }
        }
    }

    fn compare_light_layers(
        &mut self,
        pos: ChunkCoord,
        base: i32,
        left: &[LightState],
        right: &[LightState],
        (state_category, level_category): (Category, Category),
    ) {
        for i in 0..left.len().max(right.len()) {
            let a = left.get(i).unwrap_or(&LightState::Null);
            let b = right.get(i).unwrap_or(&LightState::Null);
            if a == b {
                continue;
            }
            let y = base + i32::try_from(i).unwrap_or(i32::MAX);
            if a.kind_name() != b.kind_name() {
                let e = example(pos, None, Some(y), a.kind_name(), b.kind_name());
                self.add(state_category, 1, vec![e]);
            }
            if matches!(a, LightState::Null) || matches!(b, LightState::Null) {
                continue;
            }
            let room = self.room(level_category);
            let mut count = 0;
            let mut examples = Vec::new();
            for index in 0..SECTION_BLOCKS {
                let (la, lb) = (a.level(index), b.level(index));
                if la == lb {
                    continue;
                }
                count += 1;
                if examples.len() < room {
                    let block = [
                        pos.x * 16 + local(index & 15),
                        y * 16 + local(index >> 8),
                        pos.z * 16 + local((index >> 4) & 15),
                    ];
                    examples.push(example(pos, Some(block), Some(y), &show(la), &show(lb)));
                }
            }
            self.add(level_category, count, examples);
        }
    }

    fn compare_block_entities(
        &mut self,
        left: &NormalizedChunk,
        right: &NormalizedChunk,
        compare_nbt: bool,
    ) {
        if left.block_entities == right.block_entities {
            return;
        }
        let (left_group, right_group) = (group_entities(left), group_entities(right));
        let keys: BTreeSet<EntityKey<'_>> = left_group
            .keys()
            .chain(right_group.keys())
            .copied()
            .collect();
        let pos = left.pos;
        let room = self.room(Category::BlockEntity);
        let mut count = 0;
        let mut examples = Vec::new();
        for key in keys {
            let (x, y, z, kind) = key;
            let on_left = left_group.get(&key).map_or(&[][..], Vec::as_slice);
            let on_right = right_group.get(&key).map_or(&[][..], Vec::as_slice);
            let block = [pos.x * 16 + i32::from(x), y, pos.z * 16 + i32::from(z)];
            for i in 0..on_left.len().max(on_right.len()) {
                let found = match (on_left.get(i), on_right.get(i)) {
                    (Some(_), None) => Some((kind.to_owned(), MISSING.to_owned(), None)),
                    (None, Some(_)) => Some((MISSING.to_owned(), kind.to_owned(), None)),
                    (Some(left_entity), Some(right_entity)) if compare_nbt => {
                        // No tag (a network `0x00`) is what the client reads as an empty
                        // compound: `None` equals `{}` but not a tag with content.
                        let left_nbt = left_entity.nbt.as_deref().unwrap_or(EMPTY_NBT);
                        let right_nbt = right_entity.nbt.as_deref().unwrap_or(EMPTY_NBT);
                        (left_nbt != right_nbt).then(|| {
                            (
                                left_nbt.to_owned(),
                                right_nbt.to_owned(),
                                Some(format!("{kind} NBT differs")),
                            )
                        })
                    }
                    // NBT not compared between families; nothing on either side.
                    (Some(_), Some(_)) | (None, None) => None,
                };
                if let Some((left_value, right_value, note)) = found {
                    count += 1;
                    if examples.len() < room {
                        let mut found = example(pos, Some(block), None, &left_value, &right_value);
                        found.note = note;
                        examples.push(found);
                    }
                }
            }
        }
        self.add(Category::BlockEntity, count, examples);
    }

    /// Compares the saved tick lists of a pair of FULL chunks entry by entry, in list order
    /// (see the module docs); the chunks give the blocks the stale-lava rule looks at. A
    /// `block_ticks` list with a random-delay entry is compared as a multiset instead
    /// ([`compare_random_delay_list`]).
    fn compare_ticks(
        &mut self,
        (left, left_ticks): (&NormalizedChunk, &ChunkTicks),
        (right, right_ticks): (&NormalizedChunk, &ChunkTicks),
    ) {
        let lists = [
            (
                "block_ticks",
                Category::TicksBlock,
                &left_ticks.block,
                &right_ticks.block,
            ),
            (
                "fluid_ticks",
                Category::TicksFluid,
                &left_ticks.fluid,
                &right_ticks.fluid,
            ),
        ];
        for (key, category, l, r) in lists {
            if l == r {
                continue;
            }
            let random = category == Category::TicksBlock
                && l.iter().chain(r).any(|t| RANDOM_DELAY.applies_to(&t.id));
            let found = if random {
                compare_random_delay_list(left.pos, key, l, r)
            } else {
                compare_ordered_list(left, right, key, category, l, r)
            };
            for wanted in [
                category,
                Category::TicksStaleLava,
                Category::TicksRandomDelay,
            ] {
                let examples: Vec<Example> = found
                    .iter()
                    .filter(|(c, _)| *c == wanted)
                    .map(|(_, e)| e.clone())
                    .collect();
                let count = u64::try_from(examples.len()).unwrap_or(u64::MAX);
                let room = self.room(wanted);
                self.add(wanted, count, examples.into_iter().take(room).collect());
            }
        }
    }
}

/// The differences of two different tick lists compared in order (see the module docs):
/// `(category, example)` per differing list position, D23's excused stale-lava delays counted
/// as [`Category::TicksStaleLava`].
fn compare_ordered_list(
    left: &NormalizedChunk,
    right: &NormalizedChunk,
    key: &str,
    category: Category,
    left_list: &[SavedTickEntry],
    right_list: &[SavedTickEntry],
) -> Vec<(Category, Example)> {
    let reordered = same_entries(left_list, right_list);
    let mut found = Vec::new();
    for index in 0..left_list.len().max(right_list.len()) {
        let (ours, theirs) = (left_list.get(index), right_list.get(index));
        if ours == theirs {
            continue;
        }
        // The block under an excused stale lava tick (D23), if this entry is one.
        let stale_on = match (ours, theirs) {
            (Some(ours), Some(theirs)) if category == Category::TicksFluid => {
                let (on_left, on_right) = (left.block_at(ours.pos), right.block_at(theirs.pos));
                STALE_LAVA
                    .excuses(ours, theirs, on_left, on_right)
                    .then(|| on_left.unwrap_or(MISSING).to_owned())
            }
            _ => None,
        };
        let mut shown = tick_example(left.pos, ours, theirs);
        shown.note = Some(match &stale_on {
            Some(block) => format!("{key}[{index}]: stale lava tick on {block} (D23)"),
            None if reordered => {
                format!("{key}[{index}]: both lists hold the same entries in another order")
            }
            None => format!("{key}[{index}]"),
        });
        let counted = if stale_on.is_some() {
            Category::TicksStaleLava
        } else {
            category
        };
        found.push((counted, shown));
    }
    found
}

/// A tick type, position and priority: what pairs random-delay entries.
type DelayKey<'a> = (&'a str, [i32; 3], i32);

/// A tick list split into its fixed-delay entries (sorted) and its random-delay entries per
/// [`DelayKey`] (each group sorted by delay).
type SplitList<'a> = (
    Vec<&'a SavedTickEntry>,
    BTreeMap<DelayKey<'a>, Vec<&'a SavedTickEntry>>,
);

/// Splits a tick list for [`compare_random_delay_list`].
fn split_random_delays(list: &[SavedTickEntry]) -> SplitList<'_> {
    let mut fixed: Vec<&SavedTickEntry> = Vec::new();
    let mut random: BTreeMap<DelayKey<'_>, Vec<&SavedTickEntry>> = BTreeMap::new();
    for tick in list {
        if RANDOM_DELAY.applies_to(&tick.id) {
            random
                .entry((tick.id.as_str(), tick.pos, tick.priority))
                .or_default()
                .push(tick);
        } else {
            fixed.push(tick);
        }
    }
    fixed.sort();
    for entries in random.values_mut() {
        entries.sort_by_key(|tick| tick.delay);
    }
    (fixed, random)
}

/// The differences of two different `block_ticks` lists of which one holds a random-delay
/// entry (M9b D3, see the module docs), compared as multisets: the other entries must match
/// exactly (an unmatched one is a [`Category::TicksBlock`] difference); the random-delay
/// entries are paired by type, position and priority in delay order, a pair whose delays
/// differ within the window counts as [`Category::TicksRandomDelay`], any other pair or an
/// unpaired entry as [`Category::TicksBlock`]. When nothing else differs, the order of the
/// lists counts once as [`Category::TicksRandomDelay`].
fn compare_random_delay_list(
    chunk: ChunkCoord,
    key: &str,
    left_list: &[SavedTickEntry],
    right_list: &[SavedTickEntry],
) -> Vec<(Category, Example)> {
    let (left_fixed, left_random) = split_random_delays(left_list);
    let (right_fixed, right_random) = split_random_delays(right_list);
    let mut found = Vec::new();
    let note =
        |what: &str| format!("{key} (random-delay ticks in the list, compared unordered): {what}");

    // The fixed entries: a sorted merge of both multisets.
    let (mut on_left, mut on_right) = (0, 0);
    while on_left < left_fixed.len() || on_right < right_fixed.len() {
        let ours = left_fixed.get(on_left).copied();
        let theirs = right_fixed.get(on_right).copied();
        let left_first = match (ours, theirs) {
            (Some(ours), Some(theirs)) if ours == theirs => {
                on_left += 1;
                on_right += 1;
                continue;
            }
            (Some(ours), Some(theirs)) => ours < theirs,
            (Some(_), None) => true,
            (None, _) => false,
        };
        let (side, mut shown) = if left_first {
            on_left += 1;
            ("left", tick_example(chunk, ours, None))
        } else {
            on_right += 1;
            ("right", tick_example(chunk, None, theirs))
        };
        shown.note = Some(note(&format!("only on the {side} side")));
        found.push((Category::TicksBlock, shown));
    }

    // The random-delay entries, paired per type, position and priority.
    let keys: BTreeSet<DelayKey<'_>> = left_random
        .keys()
        .chain(right_random.keys())
        .copied()
        .collect();
    for group in keys {
        let ours = left_random.get(&group).map_or(&[][..], Vec::as_slice);
        let theirs = right_random.get(&group).map_or(&[][..], Vec::as_slice);
        for rank in 0..ours.len().max(theirs.len()) {
            let pair = (ours.get(rank).copied(), theirs.get(rank).copied());
            let counted = match pair {
                (Some(paper), Some(plank)) if paper == plank => continue,
                (Some(paper), Some(plank)) if RANDOM_DELAY.excuses(paper, plank) => {
                    let what = RANDOM_DELAY.window(&paper.id).map_or("", |w| w.what);
                    let mut shown = tick_example(chunk, Some(paper), Some(plank));
                    shown.note = Some(note(&format!("delay within the window ({what}; D3)")));
                    (Category::TicksRandomDelay, shown)
                }
                (paper, plank) => {
                    let mut shown = tick_example(chunk, paper, plank);
                    shown.note = Some(note("not excused by the window"));
                    (Category::TicksBlock, shown)
                }
            };
            found.push(counted);
        }
    }

    if found.is_empty() {
        // Same entries in another order: the order of the saved queue follows the draws.
        let mut shown = example(
            chunk,
            None,
            None,
            &format!("{} entries", left_list.len()),
            &format!("{} entries", right_list.len()),
        );
        shown.note = Some(note("the same entries in another order"));
        found.push((Category::TicksRandomDelay, shown));
    }
    found
}

/// An example for a tick entry on either side (`<missing>` for the absent one).
fn tick_example(
    chunk: ChunkCoord,
    paper: Option<&SavedTickEntry>,
    plank: Option<&SavedTickEntry>,
) -> Example {
    example(
        chunk,
        paper.or(plank).map(|tick| tick.pos),
        None,
        &paper.map_or_else(|| MISSING.to_owned(), SavedTickEntry::describe),
        &plank.map_or_else(|| MISSING.to_owned(), SavedTickEntry::describe),
    )
}

/// Whether two tick lists hold the same entries (with the same multiplicities).
fn same_entries(left: &[SavedTickEntry], right: &[SavedTickEntry]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut a: Vec<&SavedTickEntry> = left.iter().collect();
    let mut b: Vec<&SavedTickEntry> = right.iter().collect();
    a.sort();
    b.sort();
    a == b
}

/// Block entities are matched by local position and type.
type EntityKey<'a> = (u8, i32, u8, &'a str);

/// The block entities of a chunk grouped by [`EntityKey`] (duplicates kept in order).
fn group_entities(chunk: &NormalizedChunk) -> BTreeMap<EntityKey<'_>, Vec<&NormalizedBlockEntity>> {
    let mut map: BTreeMap<EntityKey<'_>, Vec<&NormalizedBlockEntity>> = BTreeMap::new();
    for entity in &chunk.block_entities {
        map.entry((entity.x, entity.y, entity.z, entity.kind.as_str()))
            .or_default()
            .push(entity);
    }
    map
}

/// The entry count two biome containers are compared at: the grid of each side decides (64
/// cells or 4096 blocks). Two different grids are never compared unless the side on one of
/// them is uniform (a single palette entry fits either grid).
fn biome_size(left: &NormalizedSection, right: &NormalizedSection) -> Option<usize> {
    if left.biome_grid == right.biome_grid {
        return Some(left.biome_grid.size());
    }
    // Different grids: a uniform side fits the other grid, otherwise never compare.
    match (left.biomes.palette.len(), right.biomes.palette.len()) {
        (1, _) => Some(right.biome_grid.size()),
        (_, 1) => Some(left.biome_grid.size()),
        _ => None,
    }
}

/// Counts the differing values of two paletted containers of `size` values and builds up to
/// `room` examples with `make(index, left, right)`.
fn diff_paletted(
    left: &Paletted,
    right: &Paletted,
    size: usize,
    room: usize,
    make: impl Fn(usize, &str, &str) -> Example,
) -> (u64, Vec<Example>) {
    if left == right {
        return (0, Vec::new());
    }
    // Right palette text → its first slot, and every right slot → the first slot with the same
    // text, so duplicate palette entries (possible in a hand-edited dump) compare by text.
    let mut right_slots: HashMap<&str, usize> = HashMap::new();
    let right_first: Vec<usize> = right
        .palette
        .iter()
        .enumerate()
        .map(|(i, s)| *right_slots.entry(s.as_str()).or_insert(i))
        .collect();
    // Left palette slot → first right slot holding the same text.
    let same: Vec<Option<usize>> = left
        .palette
        .iter()
        .map(|s| right_slots.get(s.as_str()).copied())
        .collect();
    let mut count = 0;
    let mut examples = Vec::new();
    for index in 0..size {
        let (a, b) = (left.slot(index), right.slot(index));
        // A slot outside its palette never matches (`get` gives "" for it).
        if let (Some(Some(first)), Some(&b_first)) = (same.get(a), right_first.get(b))
            && *first == b_first
        {
            continue;
        }
        count += 1;
        if examples.len() < room {
            examples.push(make(index, left.get(index), right.get(index)));
        }
    }
    (count, examples)
}

/// The example of a chunk FULL on one side only.
fn one_sided(pos: ChunkCoord, left: &str, right: &str) -> Example {
    example(pos, None, None, left, right)
}

fn example(
    chunk: ChunkCoord,
    block: Option<[i32; 3]>,
    section: Option<i32>,
    left: &str,
    right: &str,
) -> Example {
    Example {
        chunk,
        block,
        section,
        left: left.to_owned(),
        right: right.to_owned(),
        note: None,
    }
}

/// A local coordinate (0–4095) as `i32`.
fn local(value: usize) -> i32 {
    i32::try_from(value).unwrap_or_default()
}

fn show<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| MISSING.to_owned(), |v| v.to_string())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::model::{ChunkLight, LIGHT_BYTES, SourceInfo, SourceKind};

    const MIN_SECTION_Y: i32 = -4;
    const SECTIONS: usize = 24;

    #[test]
    fn restricting_a_report_keeps_the_listed_categories_and_returns_the_rest() {
        let mut accumulator = DiffAccumulator::new(5);
        accumulator.add_only_left(ChunkCoord::new(1, 1));
        let mut report = accumulator.finish(
            Scope::Disk,
            "t",
            "paper",
            "plank",
            &DiffOptions::default(),
            &KnownDifferences::default(),
        );
        report.chunks_compared = 2;
        report.compared = vec![Category::OnlyLeft, Category::BlockState, Category::Biome];
        report.categories.push(CategoryDiff {
            category: Category::BlockState,
            count: 7,
            chunks_affected: 1,
            known: None,
            examples: Vec::new(),
        });
        report
            .chunk_map
            .push((ChunkCoord::new(0, 0), vec![Category::BlockState]));
        assert_eq!(report.verdict(), Verdict::Different);
        let dropped = report.restrict_to(&[Category::OnlyLeft, Category::Biome]);
        assert_eq!(dropped, [(Category::BlockState, 7)]);
        assert_eq!(report.compared, [Category::OnlyLeft, Category::Biome]);
        assert!(report.category(Category::BlockState).is_none());
        assert!(report.chunk_map.last().unwrap().1.is_empty());
        // The kept category still counts: a chunk only Paper has fails the run.
        assert_eq!(report.verdict(), Verdict::Different);
        assert_eq!(
            report.category(Category::OnlyLeft).map(|c| c.count),
            Some(1)
        );
    }

    fn flat_chunk(pos: ChunkCoord) -> NormalizedChunk {
        let sections = (0..SECTIONS)
            .map(|i| {
                let y = MIN_SECTION_Y + i32::try_from(i).unwrap();
                let blocks = if i == 0 {
                    Paletted::from_values((0..SECTION_BLOCKS).map(|b| match b >> 8 {
                        0 => "minecraft:bedrock",
                        1 | 2 => "minecraft:dirt",
                        3 => "minecraft:grass_block[snowy=false]",
                        _ => "minecraft:air",
                    }))
                } else {
                    Paletted::single("minecraft:air")
                };
                NormalizedSection {
                    y,
                    blocks,
                    biomes: Paletted::single("minecraft:plains"),
                    biome_grid: BiomeGrid::Cells,
                    noise_biomes: None,
                    non_air: Some(if i == 0 { 1024 } else { 0 }),
                    fluids: Some(0),
                }
            })
            .collect();
        let heightmaps = HeightmapType::CLIENT
            .into_iter()
            .map(|t| (t, vec![-60; COLUMNS]))
            .collect();
        let mut sky = vec![LightState::Null; SECTIONS + 2];
        sky[0] = LightState::Empty;
        let mut partial = vec![0u8; LIGHT_BYTES];
        partial[512..].fill(0xFF);
        sky[1] = LightState::Data(partial);
        sky[2] = LightState::Data(vec![0xFF; LIGHT_BYTES]);
        let mut block = vec![LightState::Null; SECTIONS + 2];
        block[..3].fill(LightState::Empty);
        NormalizedChunk {
            pos,
            status: "minecraft:full".to_owned(),
            min_section_y: MIN_SECTION_Y,
            sections,
            heightmaps,
            light: Some(ChunkLight { sky, block }),
            block_entities: Vec::new(),
            pending_post_processing: 0,
        }
    }

    fn world(kind: SourceKind, label: &str, positions: &[(i32, i32)]) -> NormalizedWorld {
        let mut world = NormalizedWorld::new(
            SourceInfo {
                kind,
                label: label.to_owned(),
                details: BTreeMap::new(),
            },
            "minecraft:overworld",
            MIN_SECTION_Y,
            SECTIONS,
        );
        for &(x, z) in positions {
            let pos = ChunkCoord::new(x, z);
            world.chunks.insert(pos, flat_chunk(pos));
        }
        world
    }

    fn square(radius: i32) -> Vec<(i32, i32)> {
        (-radius..=radius)
            .flat_map(|z| (-radius..=radius).map(move |x| (x, z)))
            .collect()
    }

    fn diff(left: &NormalizedWorld, right: &NormalizedWorld) -> DiffReport {
        diff_with(
            left,
            right,
            &DiffOptions::default(),
            &KnownDifferences::default(),
        )
    }

    fn diff_with(
        left: &NormalizedWorld,
        right: &NormalizedWorld,
        options: &DiffOptions,
        known: &KnownDifferences,
    ) -> DiffReport {
        diff_worlds(left, right, Scope::Disk, "test", options, known)
    }

    fn set_block(chunk: &mut NormalizedChunk, index: usize, value: &str) {
        let section = &mut chunk.sections[0];
        let mut values: Vec<String> = (0..SECTION_BLOCKS)
            .map(|i| section.blocks.get(i).to_owned())
            .collect();
        values[index] = value.to_owned();
        section.blocks = Paletted::from_values(values);
    }

    #[test]
    fn equal_worlds() {
        let left = world(SourceKind::PaperDisk, "paper", &square(2));
        let right = world(SourceKind::PlankInProcess, "plank", &square(2));
        let report = diff(&left, &right);
        assert_eq!(report.chunks_compared, 25);
        assert!(report.categories.is_empty());
        assert_eq!(report.verdict(), Verdict::Equal);
        assert_eq!(report.verdict_for(&Category::TERRAIN), Verdict::Equal);
        assert_eq!(report.chunk_map.len(), 25);
        assert!(report.chunk_map.iter().all(|(_, c)| c.is_empty()));
        // Without tick lists on either side the tick categories are not compared.
        assert_eq!(
            report.compared.len(),
            Category::ALL.len() - Category::TICKS.len() - Category::ADDED.len()
        );
        assert!(Category::TICKS.iter().all(|c| !report.compared.contains(c)));
        assert_eq!(
            (report.left_label.as_str(), report.right_label.as_str()),
            ("paper", "plank")
        );
        assert!(report.notes[0].contains("25 full chunks"));
    }

    #[test]
    fn palette_order_does_not_matter() {
        let left = world(SourceKind::PaperDisk, "paper", &[(0, 0)]);
        let mut right = world(SourceKind::PlankInProcess, "plank", &[(0, 0)]);
        let section = &mut right
            .chunks
            .get_mut(&ChunkCoord::new(0, 0))
            .unwrap()
            .sections[0];
        // Same values, reversed palette.
        let n = section.blocks.palette.len();
        section.blocks.palette.reverse();
        for index in &mut section.blocks.indices {
            *index = u16::try_from(n - 1).unwrap() - *index;
        }
        assert_eq!(diff(&left, &right).verdict(), Verdict::Equal);
    }

    #[test]
    fn one_block_difference() {
        let left = world(SourceKind::PaperDisk, "paper", &square(1));
        let mut right = world(SourceKind::PlankInProcess, "plank", &square(1));
        let chunk = right.chunks.get_mut(&ChunkCoord::new(-1, 1)).unwrap();
        // Local x 3, y 5, z 2 of section -4: index 5 << 8 | 2 << 4 | 3.
        set_block(chunk, (5 << 8) | (2 << 4) | 3, "minecraft:stone");
        let report = diff(&left, &right);
        assert_eq!(report.categories.len(), 1);
        let blocks = report.category(Category::BlockState).unwrap();
        assert_eq!((blocks.count, blocks.chunks_affected), (1, 1));
        let e = &blocks.examples[0];
        assert_eq!(e.chunk, ChunkCoord::new(-1, 1));
        assert_eq!(e.block, Some([-16 + 3, -64 + 5, 16 + 2]));
        assert_eq!(e.section, Some(-4));
        assert_eq!(
            (e.left.as_str(), e.right.as_str()),
            ("minecraft:air", "minecraft:stone")
        );
        assert_eq!(report.verdict(), Verdict::Different);
        assert_eq!(report.verdict_for(&[Category::Biome]), Verdict::Equal);
        let map: BTreeMap<_, _> = report.chunk_map.iter().cloned().collect();
        assert_eq!(map[&ChunkCoord::new(-1, 1)], [Category::BlockState]);
        assert!(map[&ChunkCoord::new(0, 0)].is_empty());
    }

    #[test]
    fn one_biome_heightmap_and_count_difference() {
        let left = world(SourceKind::PaperDisk, "paper", &[(2, 3)]);
        let mut right = world(SourceKind::PlankInProcess, "plank", &[(2, 3)]);
        let chunk = right.chunks.get_mut(&ChunkCoord::new(2, 3)).unwrap();
        // Biome cell x 1, y 2, z 3 of section 0 (index 2 << 4 | 3 << 2 | 1).
        let mut biomes = vec!["minecraft:plains"; SECTION_BIOMES];
        biomes[(2 << 4) | (3 << 2) | 1] = "minecraft:desert";
        chunk.sections[4].biomes = Paletted::from_values(biomes);
        // Column x 5, z 7 of MOTION_BLOCKING one block higher.
        chunk
            .heightmaps
            .get_mut(&HeightmapType::MotionBlocking)
            .unwrap()[5 + 7 * 16] = -59;
        chunk.sections[0].non_air = Some(1000);
        let report = diff(&left, &right);
        let biome = report.category(Category::Biome).unwrap();
        assert_eq!(biome.count, 1);
        assert_eq!(biome.examples[0].block, Some([32 + 4, 2 * 4, 48 + 12]));
        assert_eq!(biome.examples[0].section, Some(0));
        let hm = report
            .category(Category::Heightmap(HeightmapType::MotionBlocking))
            .unwrap();
        assert_eq!(hm.count, 1);
        assert_eq!(hm.examples[0].block, Some([32 + 5, -60, 48 + 7]));
        assert_eq!(
            (hm.examples[0].left.as_str(), hm.examples[0].right.as_str()),
            ("-60", "-59")
        );
        let count = report.category(Category::NonAirCount).unwrap();
        assert_eq!((count.count, count.examples[0].section), (1, Some(-4)));
        assert!(
            report
                .category(Category::Heightmap(HeightmapType::WorldSurface))
                .is_none()
        );
        // A missing heightmap differs in every column.
        right
            .chunks
            .get_mut(&ChunkCoord::new(2, 3))
            .unwrap()
            .heightmaps
            .remove(&HeightmapType::WorldSurface);
        let report = diff(&left, &right);
        let ws = report
            .category(Category::Heightmap(HeightmapType::WorldSurface))
            .unwrap();
        assert_eq!(ws.count, 256);
        assert_eq!(ws.examples[0].right, MISSING);
    }

    #[test]
    fn light_differences() {
        let left = world(SourceKind::PaperDisk, "paper", &[(0, 0)]);
        let mut right = world(SourceKind::PlankInProcess, "plank", &[(0, 0)]);
        let light = right
            .chunks
            .get_mut(&ChunkCoord::new(0, 0))
            .unwrap()
            .light
            .as_mut()
            .unwrap();
        // Sky light section 2 (Y -3): one level different at x 1, y 0, z 0.
        let mut bytes = vec![0xFF; LIGHT_BYTES];
        bytes[0] = 0x0F;
        light.sky[2] = LightState::Data(bytes);
        // Block light section 3 (Y -2): null vs empty (state only, no levels).
        light.block[3] = LightState::Empty;
        // Block light section 0: empty vs all-zero data (state differs, levels equal).
        light.block[0] = LightState::Data(vec![0; LIGHT_BYTES]);
        let report = diff(&left, &right);
        let level = report.category(Category::SkyLightLevel).unwrap();
        assert_eq!(level.count, 1);
        assert_eq!(level.examples[0].block, Some([1, -48, 0]));
        assert_eq!(level.examples[0].section, Some(-3));
        assert_eq!(
            (
                level.examples[0].left.as_str(),
                level.examples[0].right.as_str()
            ),
            ("15", "0")
        );
        assert!(report.category(Category::SkyLightState).is_none());
        let state = report.category(Category::BlockLightState).unwrap();
        assert_eq!(state.count, 2);
        assert_eq!(state.examples[0].section, Some(-5));
        assert_eq!(
            (
                state.examples[0].left.as_str(),
                state.examples[0].right.as_str()
            ),
            ("empty", "data")
        );
        assert_eq!(state.examples[1].section, Some(-2));
        assert!(report.category(Category::BlockLightLevel).is_none());

        // Light compared only when asked.
        let options = DiffOptions {
            expected_blocks: Vec::new(),
            expected_biomes: Vec::new(),
            compare_light: false,
            ..DiffOptions::default()
        };
        let report = diff_with(&left, &right, &options, &KnownDifferences::default());
        assert_eq!(report.verdict(), Verdict::Equal);
        assert!(!report.compared.contains(&Category::SkyLightLevel));

        // Unknown light on one side.
        right.chunks.get_mut(&ChunkCoord::new(0, 0)).unwrap().light = None;
        let report = diff(&left, &right);
        let unknown = report.category(Category::LightUnknown).unwrap();
        assert_eq!(unknown.count, 1);
        assert_eq!(unknown.examples[0].right, "unknown");
    }

    #[test]
    fn block_entities() {
        let entity = |x: u8, kind: &str, nbt: Option<&str>| NormalizedBlockEntity {
            x,
            y: -60,
            z: 4,
            kind: kind.to_owned(),
            nbt: nbt.map(str::to_owned),
        };
        let mut left = world(SourceKind::PaperDisk, "paper", &[(1, 0)]);
        let mut right = world(SourceKind::PlankAnvil, "plank", &[(1, 0)]);
        let pos = ChunkCoord::new(1, 0);
        left.chunks.get_mut(&pos).unwrap().block_entities = vec![
            entity(0, "minecraft:chest", Some("{Items:[]}")),
            entity(1, "minecraft:sign", Some("{is_waxed:0b}")),
        ];
        right.chunks.get_mut(&pos).unwrap().block_entities = vec![
            entity(0, "minecraft:chest", Some("{Items:[{Slot:0b}]}")),
            entity(2, "minecraft:barrel", None),
        ];
        let report = diff(&left, &right);
        let be = report.category(Category::BlockEntity).unwrap();
        // NBT of the chest, the sign only left, the barrel only right.
        assert_eq!(be.count, 3);
        assert_eq!(be.examples[0].block, Some([16, -60, 4]));
        assert!(be.examples[0].note.as_deref().unwrap().contains("NBT"));
        assert_eq!(be.examples[1].left, "minecraft:sign");
        assert_eq!(be.examples[2].right, "minecraft:barrel");
        // Between families the NBT is not compared.
        right.source.kind = SourceKind::PlankNet;
        let report = diff(&left, &right);
        assert_eq!(report.category(Category::BlockEntity).unwrap().count, 2);
        assert!(report.notes.iter().any(|n| n.contains("NBT not compared")));
        let options = DiffOptions {
            expected_blocks: Vec::new(),
            expected_biomes: Vec::new(),
            compare_block_entities: false,
            ..DiffOptions::default()
        };
        let report = diff_with(&left, &right, &options, &KnownDifferences::default());
        assert!(report.category(Category::BlockEntity).is_none());
        assert!(!report.compared.contains(&Category::BlockEntity));
    }

    #[test]
    fn one_sided_chunks_and_known_labels() {
        let left = world(SourceKind::PaperNet, "paper", &square(2));
        let right = world(SourceKind::PlankNet, "plank", &[(0, 0), (5, 5)]);
        let report = diff_worlds(
            &left,
            &right,
            Scope::Net,
            "net",
            &DiffOptions::default(),
            &KnownDifferences::default(),
        );
        assert_eq!(report.chunks_compared, 1);
        assert_eq!(report.only_left.len(), 24);
        assert_eq!(report.only_right, [ChunkCoord::new(5, 5)]);
        let only_left = report.category(Category::OnlyLeft).unwrap();
        assert_eq!((only_left.count, only_left.chunks_affected), (24, 24));
        assert_eq!(only_left.examples.len(), 20);
        assert_eq!(only_left.examples[0].chunk, ChunkCoord::new(-2, -2));
        assert_eq!(report.verdict(), Verdict::Different);
        assert_eq!(report.verdict_for(&Category::TERRAIN), Verdict::Equal);
        let map: BTreeMap<_, _> = report.chunk_map.iter().cloned().collect();
        assert_eq!(map.len(), 26);
        assert_eq!(map[&ChunkCoord::new(5, 5)], [Category::OnlyRight]);

        let known = KnownDifferences::parse(
            "## World lab\n| Scope | Category | Reason | Status |\n|---|---|---|---|\n\
             | net | `chunk.only_left` | loader | M3 |\n| * | `chunk.only_right` | loader | M3 |\n",
        );
        let report = diff_worlds(
            &left,
            &right,
            Scope::Net,
            "net",
            &DiffOptions::default(),
            &known,
        );
        assert_eq!(report.verdict(), Verdict::KnownOnly);
        assert_eq!(
            report
                .category(Category::OnlyLeft)
                .unwrap()
                .known
                .as_ref()
                .unwrap()
                .reason,
            "loader"
        );
        // The same rows do not apply to another scope.
        let disk = diff_worlds(
            &left,
            &right,
            Scope::Disk,
            "disk",
            &DiffOptions::default(),
            &known,
        );
        assert_eq!(disk.verdict(), Verdict::Different);
        assert!(disk.category(Category::OnlyRight).unwrap().known.is_some());
    }

    #[test]
    fn max_examples_and_counts() {
        let left = world(SourceKind::PaperDisk, "paper", &square(1));
        let mut right = world(SourceKind::PlankInProcess, "plank", &square(1));
        for chunk in right.chunks.values_mut() {
            chunk.sections[0].blocks = Paletted::single("minecraft:stone");
        }
        let options = DiffOptions {
            expected_blocks: Vec::new(),
            expected_biomes: Vec::new(),
            max_examples: 3,
            ..DiffOptions::default()
        };
        let report = diff_with(&left, &right, &options, &KnownDifferences::default());
        let blocks = report.category(Category::BlockState).unwrap();
        assert_eq!(blocks.count, 9 * 4096);
        assert_eq!(blocks.chunks_affected, 9);
        assert_eq!(blocks.examples.len(), 3);
        // First found, in position order: chunk (-1, -1), indices 0, 1, 2.
        assert_eq!(blocks.examples[2].block, Some([-16 + 2, -64, -16]));
        let none = DiffOptions {
            expected_blocks: Vec::new(),
            expected_biomes: Vec::new(),
            max_examples: 0,
            ..DiffOptions::default()
        };
        let report = diff_with(&left, &right, &none, &KnownDifferences::default());
        assert!(
            report
                .category(Category::BlockState)
                .unwrap()
                .examples
                .is_empty()
        );
    }

    #[test]
    fn verdicts() {
        let empty = world(SourceKind::PaperDisk, "paper", &[]);
        let report = diff(&empty, &empty);
        assert_eq!(report.verdict(), Verdict::NotCompared);
        assert_eq!(report.verdict_for(&Category::TERRAIN), Verdict::NotCompared);
        let some = world(SourceKind::PlankInProcess, "plank", &[(0, 0)]);
        assert_eq!(diff(&empty, &some).verdict(), Verdict::Different);
        assert_eq!(
            diff(&empty, &some).verdict_for(&Category::TERRAIN),
            Verdict::NotCompared
        );
        assert_eq!(Verdict::KnownOnly.token(), "KNOWN_ONLY");
        assert_eq!(
            Category::from_token("light.sky.level"),
            Some(Category::SkyLightLevel)
        );
        assert_eq!(Category::from_token("nope"), None);
        let json =
            serde_json::to_string(&Category::Heightmap(HeightmapType::MotionBlocking)).unwrap();
        assert_eq!(json, "\"heightmap.motion_blocking\"");
    }

    #[test]
    fn report_round_trips_through_json() {
        let left = world(SourceKind::PaperDisk, "paper", &square(1));
        let mut right = world(SourceKind::PlankInProcess, "plank", &square(1));
        right.chunks.remove(&ChunkCoord::new(0, 0));
        let report = diff(&left, &right);
        let json = serde_json::to_string(&report).unwrap();
        assert_eq!(serde_json::from_str::<DiffReport>(&json).unwrap(), report);
    }

    #[test]
    fn radius_32_is_fast() {
        let left = world(SourceKind::PaperDisk, "paper", &square(32));
        let right = world(SourceKind::PlankInProcess, "plank", &square(32));
        let start = std::time::Instant::now();
        let report = diff(&left, &right);
        assert_eq!(report.chunks_compared, 65 * 65);
        assert_eq!(report.verdict(), Verdict::Equal);
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    }

    // --- Guards against false negatives: one changed value is always reported. ---

    /// The only category of a report, with its count and first example.
    fn single_category(report: &DiffReport) -> (Category, u64, &Example) {
        assert_eq!(report.categories.len(), 1, "{:#?}", report.categories);
        let diff = &report.categories[0];
        (diff.category, diff.count, &diff.examples[0])
    }

    /// Block `index` of section `section` (0 = bottom) becomes `value`.
    fn set_section_block(chunk: &mut NormalizedChunk, section: usize, index: usize, value: &str) {
        let blocks = &mut chunk.sections[section].blocks;
        let mut values: Vec<String> = (0..SECTION_BLOCKS)
            .map(|i| blocks.get(i).to_owned())
            .collect();
        values[index] = value.to_owned();
        *blocks = Paletted::from_values(values);
    }

    /// Every section, the corners and edges of a section, and both a value that already exists
    /// in both palettes and a new one: the palette short-cuts must never hide the change.
    #[test]
    fn every_single_block_change_is_reported() {
        let pos = ChunkCoord::new(3, -2);
        let left = world(SourceKind::PaperDisk, "paper", &[(3, -2)]);
        let indices = [
            0x000, 0x00F, 0x0F0, 0x0FF, 0xF00, 0xF0F, 0xFF0, 0xFFF, 0x8A5, 0x2FF, 0x300,
        ];
        for section in 0..SECTIONS {
            for index in indices {
                let current = left.chunks[&pos].sections[section].blocks.get(index);
                let present = if current == "minecraft:dirt" {
                    "minecraft:bedrock"
                } else {
                    "minecraft:dirt"
                };
                for value in [present, "minecraft:stone"] {
                    let mut right = world(SourceKind::PlankInProcess, "plank", &[(3, -2)]);
                    set_section_block(right.chunks.get_mut(&pos).unwrap(), section, index, value);
                    let report = diff(&left, &right);
                    let (category, count, example) = single_category(&report);
                    let y = MIN_SECTION_Y + i32::try_from(section).unwrap();
                    assert_eq!((category, count), (Category::BlockState, 1));
                    assert_eq!(
                        example.block,
                        Some([
                            48 + local(index & 15),
                            y * 16 + local(index >> 8),
                            -32 + local((index >> 4) & 15)
                        ]),
                        "section {section}, index {index:#x}"
                    );
                    assert_eq!(
                        (example.left.as_str(), example.right.as_str()),
                        (current, value)
                    );
                    assert_eq!(report.verdict(), Verdict::Different);
                }
            }
        }
    }

    /// Every biome cell of one section, and one cell in every section.
    #[test]
    fn every_single_biome_change_is_reported() {
        let pos = ChunkCoord::new(-1, 0);
        let left = world(SourceKind::PaperDisk, "paper", &[(-1, 0)]);
        let cases = (0..SECTION_BIOMES)
            .map(|cell| (7, cell))
            .chain((0..SECTIONS).map(|section| (section, SECTION_BIOMES - 1 - section)));
        for (section, cell) in cases {
            let mut right = world(SourceKind::PlankInProcess, "plank", &[(-1, 0)]);
            let mut biomes = vec!["minecraft:plains"; SECTION_BIOMES];
            biomes[cell] = "minecraft:desert";
            right.chunks.get_mut(&pos).unwrap().sections[section].biomes =
                Paletted::from_values(biomes);
            let report = diff(&left, &right);
            let (category, count, example) = single_category(&report);
            let y = MIN_SECTION_Y + i32::try_from(section).unwrap();
            assert_eq!((category, count), (Category::Biome, 1));
            assert_eq!(
                example.block,
                Some([
                    -16 + local(cell & 3) * 4,
                    y * 16 + local(cell >> 4) * 4,
                    local((cell >> 2) & 3) * 4
                ]),
                "section {section}, cell {cell}"
            );
            assert_eq!(example.right, "minecraft:desert");
        }
    }

    /// The 26.4 per-block container is compared at every block, not only its first 64.
    #[test]
    fn every_block_biome_change_is_reported() {
        let pos = ChunkCoord::new(0, 0);
        let left = world(SourceKind::PaperDisk, "paper", &[(0, 0)]);
        for index in [0, 63, 64, 4000, SECTION_BLOCKS - 1] {
            let mut right = world(SourceKind::PlankInProcess, "plank", &[(0, 0)]);
            let mut values = vec!["minecraft:plains"; SECTION_BLOCKS];
            values[index] = "minecraft:desert";
            let section = &mut right.chunks.get_mut(&pos).unwrap().sections[0];
            section.biomes = Paletted::from_values(values);
            section.biome_grid = BiomeGrid::Blocks;
            let report = diff(&left, &right);
            let (category, count, example) = single_category(&report);
            assert_eq!((category, count), (Category::Biome, 1), "index {index}");
            assert_eq!(
                example.block,
                Some([
                    local(index & 15),
                    MIN_SECTION_Y * 16 + local(index >> 8),
                    local((index >> 4) & 15)
                ]),
                "index {index}"
            );
        }
    }

    /// A uniform side fits either grid, but 64 cells and 4096 blocks are never compared.
    #[test]
    fn cells_are_never_compared_with_blocks() {
        let pos = ChunkCoord::new(0, 0);
        let alternating = |count: usize| -> Vec<&str> {
            (0..count)
                .map(|i| {
                    if i % 2 == 0 {
                        "minecraft:plains"
                    } else {
                        "minecraft:desert"
                    }
                })
                .collect()
        };
        let section = |values: Vec<&str>, grid: BiomeGrid| {
            let mut world = world(SourceKind::PaperDisk, "paper", &[(0, 0)]);
            let section = &mut world.chunks.get_mut(&pos).unwrap().sections[0];
            section.biomes = Paletted::from_values(values);
            section.biome_grid = grid;
            world
        };

        // The left side is uniform: it fits the 4096-block grid of the right side.
        let left = world(SourceKind::PaperDisk, "paper", &[(0, 0)]);
        let right = section(alternating(SECTION_BLOCKS), BiomeGrid::Blocks);
        assert_eq!(single_category(&diff(&left, &right)).0, Category::Biome);

        // Both multi-entry, one grid each: nothing is compared.
        let left = section(alternating(SECTION_BIOMES), BiomeGrid::Cells);
        let right = section(alternating(SECTION_BLOCKS), BiomeGrid::Blocks);
        let report = diff(&left, &right);
        let (category, count, example) = single_category(&report);
        assert_eq!((category, count), (Category::BiomeGrid, 1));
        assert_eq!(example.left, "4x4x4 cells");
        assert_eq!(example.right, "16x16x16 blocks");
    }

    /// Noise biome cells are compared with cells, separately from the block container.
    #[test]
    fn noise_biomes_are_compared_as_cells() {
        let pos = ChunkCoord::new(0, 0);
        let noise = |changed: Option<usize>| {
            let mut values = vec!["minecraft:plains"; SECTION_BIOMES];
            if let Some(cell) = changed {
                values[cell] = "minecraft:desert";
            }
            Paletted::from_values(values)
        };
        let mut left = world(SourceKind::PaperDisk, "paper", &[(0, 0)]);
        let mut right = world(SourceKind::PlankInProcess, "plank", &[(0, 0)]);
        left.chunks.get_mut(&pos).unwrap().sections[0].noise_biomes = Some(noise(None));
        right.chunks.get_mut(&pos).unwrap().sections[0].noise_biomes = Some(noise(Some(5)));
        let report = diff(&left, &right);
        let (category, count, example) = single_category(&report);
        assert_eq!((category, count), (Category::NoiseBiome, 1));
        assert_eq!(example.block, Some([4, MIN_SECTION_Y * 16, 4]));

        // Only one side stores noise biomes: nothing to compare, and no error.
        right.chunks.get_mut(&pos).unwrap().sections[0].noise_biomes = None;
        assert!(diff(&left, &right).categories.is_empty());
    }

    /// Each client heightmap type on its own, at corner and middle columns, up and down.
    #[test]
    fn every_single_heightmap_change_is_reported() {
        let pos = ChunkCoord::new(0, 5);
        let left = world(SourceKind::PaperDisk, "paper", &[(0, 5)]);
        for kind in HeightmapType::CLIENT {
            for column in [0, 1, 15, 16, 128, 255] {
                for delta in [1, -1, 300] {
                    let mut right = world(SourceKind::PlankInProcess, "plank", &[(0, 5)]);
                    right
                        .chunks
                        .get_mut(&pos)
                        .unwrap()
                        .heightmaps
                        .get_mut(&kind)
                        .unwrap()[column] += delta;
                    let report = diff(&left, &right);
                    let (category, count, example) = single_category(&report);
                    assert_eq!((category, count), (Category::Heightmap(kind), 1));
                    assert_eq!(
                        example.block,
                        Some([
                            local(column % 16),
                            (-60 + delta).min(-60),
                            80 + local(column / 16)
                        ])
                    );
                    assert_eq!(example.right, (-60 + delta).to_string());
                }
            }
        }
    }

    /// Low and high nibbles anywhere in a light section, and a single lit block in a section
    /// the other side has as `empty`.
    #[test]
    fn every_single_light_nibble_change_is_reported() {
        fn light_of(world: &mut NormalizedWorld) -> &mut ChunkLight {
            let pos = ChunkCoord::new(0, 0);
            world.chunks.get_mut(&pos).unwrap().light.as_mut().unwrap()
        }
        let left = world(SourceKind::PaperDisk, "paper", &[(0, 0)]);
        let block_at = |index: usize, section_y: i32| {
            [
                local(index & 15),
                section_y * 16 + local(index >> 8),
                local((index >> 4) & 15),
            ]
        };
        for index in [0, 1, 2, 15, 16, 255, 256, 2047, 2048, 4094, 4095] {
            let (byte, shift) = (index >> 1, 4 * (index & 1));
            for level in [0u8, 14] {
                // Sky light section 2 (Y -3) is full data, level 15 everywhere.
                let mut right = world(SourceKind::PlankInProcess, "plank", &[(0, 0)]);
                let LightState::Data(bytes) = &mut light_of(&mut right).sky[2] else {
                    panic!("sky section 2 is data");
                };
                bytes[byte] = (bytes[byte] & !(0x0F << shift)) | (level << shift);
                let report = diff(&left, &right);
                let (category, count, example) = single_category(&report);
                assert_eq!((category, count), (Category::SkyLightLevel, 1));
                assert_eq!(example.block, Some(block_at(index, -3)), "index {index}");
                assert_eq!(
                    (example.left.as_str(), example.right.as_str()),
                    ("15", level.to_string().as_str())
                );
            }
            // Block light section 1 (Y -4) is empty on the left; data with one lit block on
            // the right: a state and a level difference.
            let mut right = world(SourceKind::PlankInProcess, "plank", &[(0, 0)]);
            let mut bytes = vec![0u8; LIGHT_BYTES];
            bytes[byte] = 1 << shift;
            light_of(&mut right).block[1] = LightState::Data(bytes);
            let report = diff(&left, &right);
            assert_eq!(report.categories.len(), 2, "{:#?}", report.categories);
            assert_eq!(report.category(Category::BlockLightState).unwrap().count, 1);
            let level = report.category(Category::BlockLightLevel).unwrap();
            assert_eq!(level.count, 1);
            assert_eq!(level.examples[0].block, Some(block_at(index, -4)));
            assert_eq!(level.examples[0].right, "1");
        }
    }

    /// Duplicate or unused palette entries and indices outside the palette can neither hide a
    /// difference nor invent one.
    #[test]
    fn palette_quirks_neither_hide_nor_invent_differences() {
        const AIR: &str = "minecraft:air";
        const STONE: &str = "minecraft:stone";
        let count = |a: &Paletted, b: &Paletted| {
            diff_paletted(a, b, SECTION_BLOCKS, 0, |_, l, r| {
                example(ChunkCoord::new(0, 0), None, None, l, r)
            })
            .0
        };
        let stone_at = |stones: &[usize]| {
            Paletted::from_values(
                (0..SECTION_BLOCKS).map(|i| if stones.contains(&i) { STONE } else { AIR }),
            )
        };
        let canonical = stone_at(&[9]);
        // The same values with duplicated entries (air in slots 0 and 2, stone in 1 and 3).
        let duplicated = Paletted {
            palette: vec![AIR.into(), STONE.into(), AIR.into(), STONE.into()],
            indices: (0..SECTION_BLOCKS)
                .map(|i| match i {
                    9 => 3,
                    i if i % 2 == 0 => 2,
                    _ => 0,
                })
                .collect(),
        };
        // The same values with an unused entry.
        let unused = Paletted {
            palette: vec![AIR.into(), "minecraft:dirt".into(), STONE.into()],
            indices: (0..SECTION_BLOCKS)
                .map(|i| if i == 9 { 2 } else { 0 })
                .collect(),
        };
        let same = [&canonical, &duplicated, &unused];
        for a in same {
            for b in same {
                assert_eq!(count(a, b), 0, "{a:?} vs {b:?}");
            }
        }
        // One more stone at 700 is found through every representation, on either side.
        let changed = stone_at(&[9, 700]);
        for other in same {
            assert_eq!(count(other, &changed), 1);
            assert_eq!(count(&changed, other), 1);
        }
        // An index outside its palette never equals a real value (identical containers are
        // still equal; `dump::read` rejects such containers anyway).
        let mut broken = canonical.clone();
        broken.indices[9] = 7;
        assert_eq!(count(&broken, &canonical), 1);
        assert_eq!(count(&canonical, &broken), 1);
        assert_eq!(count(&broken, &duplicated), 1);
    }

    #[test]
    fn missing_sections_counts_and_status_are_reported() {
        let pos = ChunkCoord::new(0, 0);
        let left = world(SourceKind::PaperDisk, "paper", &[(0, 0)]);
        let mut right = world(SourceKind::PlankInProcess, "plank", &[(0, 0)]);
        let chunk = right.chunks.get_mut(&pos).unwrap();
        chunk.status = "minecraft:features".to_owned();
        chunk.sections[0].fluids = Some(3);
        chunk.sections.remove(10);
        let report = diff(&left, &right);
        assert_eq!(report.category(Category::Status).unwrap().count, 1);
        assert_eq!(report.category(Category::FluidCount).unwrap().count, 1);
        let blocks = report.category(Category::BlockState).unwrap();
        assert_eq!(blocks.count, 4096);
        assert_eq!(blocks.examples[0].section, Some(MIN_SECTION_Y + 10));
        assert_eq!(blocks.examples[0].right, MISSING);
        assert_eq!(report.category(Category::Biome).unwrap().count, 64);
    }

    #[test]
    fn light_unknown_on_both_sides_is_noted() {
        let mut left = world(SourceKind::PaperDisk, "paper", &[(0, 0), (1, 0)]);
        let mut right = world(SourceKind::PlankInProcess, "plank", &[(0, 0), (1, 0)]);
        for side in [&mut left, &mut right] {
            side.chunks.get_mut(&ChunkCoord::new(1, 0)).unwrap().light = None;
        }
        let report = diff(&left, &right);
        assert_eq!(report.verdict(), Verdict::Equal);
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("light unknown on both sides in 1 of 2 compared chunks")),
            "{:?}",
            report.notes
        );
        let options = DiffOptions {
            expected_blocks: Vec::new(),
            expected_biomes: Vec::new(),
            compare_light: false,
            ..DiffOptions::default()
        };
        let report = diff_with(&left, &right, &options, &KnownDifferences::default());
        assert!(!report.notes.iter().any(|n| n.contains("light unknown")));
    }

    /// The `## World lab` rows of the repository: `chunk.only_*` known for `net`.
    fn net_known() -> KnownDifferences {
        KnownDifferences::parse(
            "## World lab\n| Scope | Category | Reason | Status |\n|---|---|---|---|\n\
             | net | `chunk.only_left` | loader | M3 |\n| net | `chunk.only_right` | loader | M3 |\n",
        )
    }

    fn skip(world: &mut NormalizedWorld, x: i32, z: i32, reason: &str) {
        let pos = ChunkCoord::new(x, z);
        world.chunks.remove(&pos);
        world.skipped.push(crate::model::SkippedChunk {
            pos,
            reason: reason.to_owned(),
            unfinished: false,
        });
    }

    /// A chunk a side could not decode always fails, even where `chunk.only_*` is known, and a
    /// chunk skipped on both sides is no longer invisible.
    #[test]
    fn skipped_chunks_are_never_known() {
        let left = world(SourceKind::PaperNet, "paper", &square(1));
        let mut right = world(SourceKind::PlankNet, "plank", &square(1));
        skip(&mut right, 0, 0, "malformed packet");
        let report = diff_worlds(
            &left,
            &right,
            Scope::Net,
            "net",
            &DiffOptions::default(),
            &net_known(),
        );
        assert_eq!(report.verdict(), Verdict::Different);
        assert_eq!(report.verdict_for(&Category::TERRAIN), Verdict::Equal);
        let skipped = report.category(Category::ChunkSkipped).unwrap();
        assert_eq!((skipped.count, skipped.chunks_affected), (1, 1));
        assert!(skipped.known.is_none());
        assert_eq!(skipped.examples[0].chunk, ChunkCoord::new(0, 0));
        assert_eq!(
            (
                skipped.examples[0].left.as_str(),
                skipped.examples[0].right.as_str()
            ),
            ("full", "skipped: malformed packet")
        );
        // Listed as FULL on the left only, but not excused as `chunk.only_left`.
        assert_eq!(report.only_left, [ChunkCoord::new(0, 0)]);
        assert!(report.category(Category::OnlyLeft).is_none());
        assert_eq!(report.chunks_compared, 8);

        // Skipped on both sides: one count per side, nothing compared there.
        let mut left = world(SourceKind::PaperDisk, "paper", &square(1));
        let mut right = world(SourceKind::PlankAnvil, "plank", &square(1));
        for side in [&mut left, &mut right] {
            for (x, z) in square(1) {
                skip(side, x, z, "a new field type");
            }
        }
        let report = diff(&left, &right);
        assert_eq!(report.chunks_compared, 0);
        let skipped = report.category(Category::ChunkSkipped).unwrap();
        assert_eq!((skipped.count, skipped.chunks_affected), (18, 9));
        assert_eq!(report.verdict(), Verdict::Different);
        assert_eq!(report.chunk_map.len(), 9);
    }

    /// Inside the required area (the awaited squares of compare-net) a chunk one side lacks
    /// is `chunk.missing`, not a known `chunk.only_*`; outside it the known rows still apply.
    #[test]
    fn required_chunks_must_be_on_both_sides() {
        let left = world(SourceKind::PaperNet, "paper", &square(3));
        let mut right = world(SourceKind::PlankNet, "plank", &square(3));
        // Plank lacks (0, 0) (required) and (3, 3) (outside the required square).
        right.chunks.remove(&ChunkCoord::new(0, 0));
        right.chunks.remove(&ChunkCoord::new(3, 3));
        let mut expect = Expectations {
            required: square(1)
                .into_iter()
                .map(|(x, z)| ChunkCoord::new(x, z))
                .collect(),
            ..Expectations::default()
        };
        // Neither side sent (1, 9), also required.
        expect.required.insert(ChunkCoord::new(1, 9));
        let report = diff_worlds_expecting(
            &left,
            &right,
            Scope::Net,
            "net",
            &DiffOptions::default(),
            &net_known(),
            &expect,
        );
        let missing = report.category(Category::ChunkMissing).unwrap();
        assert!(missing.known.is_none());
        // (0, 0) on the right; (1, 9) on both sides.
        assert_eq!((missing.count, missing.chunks_affected), (3, 2));
        assert_eq!(missing.examples[0].chunk, ChunkCoord::new(0, 0));
        assert_eq!(missing.examples[0].right, "-");
        let only_left = report.category(Category::OnlyLeft).unwrap();
        assert_eq!(only_left.count, 1);
        assert_eq!(only_left.examples[0].chunk, ChunkCoord::new(3, 3));
        assert!(only_left.known.is_some());
        assert_eq!(report.verdict(), Verdict::Different);

        // A chunk that arrived after its square timed out counts although it is there.
        let right = world(SourceKind::PlankNet, "plank", &square(3));
        let expect = Expectations {
            late_right: BTreeMap::from([(ChunkCoord::new(2, 2), "TIMEOUT".to_owned())]),
            ..Expectations::default()
        };
        let report = diff_worlds_expecting(
            &left,
            &right,
            Scope::Net,
            "net",
            &DiffOptions::default(),
            &net_known(),
            &expect,
        );
        assert_eq!(report.chunks_compared, 49);
        let missing = report.category(Category::ChunkMissing).unwrap();
        assert_eq!(missing.count, 1);
        assert_eq!(
            missing.examples[0].note.as_deref(),
            Some("right side: TIMEOUT")
        );
        assert_eq!(report.verdict(), Verdict::Different);
        let map: BTreeMap<_, _> = report.chunk_map.iter().cloned().collect();
        assert_eq!(map[&ChunkCoord::new(2, 2)], [Category::ChunkMissing]);
        assert_eq!(map.len(), 49);

        // Nothing missing: the same expectations change nothing.
        let expect = Expectations {
            required: square(3)
                .into_iter()
                .map(|(x, z)| ChunkCoord::new(x, z))
                .collect(),
            ..Expectations::default()
        };
        let report = diff_worlds_expecting(
            &left,
            &right,
            Scope::Net,
            "net",
            &DiffOptions::default(),
            &net_known(),
            &expect,
        );
        assert_eq!(report.verdict(), Verdict::Equal);
    }

    /// A block entity sent without a tag on one side and with content on the other differs;
    /// no tag and an empty compound are the same to the client.
    #[test]
    fn missing_block_entity_nbt_is_an_empty_compound() {
        let entity = |nbt: Option<&str>| NormalizedBlockEntity {
            x: 3,
            y: -60,
            z: 4,
            kind: "minecraft:sign".to_owned(),
            nbt: nbt.map(str::to_owned),
        };
        let pos = ChunkCoord::new(0, 0);
        let sign = "{back_text:{},front_text:{messages:[\"a\"]},is_waxed:0b}";
        let pair = |left_nbt: Option<&str>, right_nbt: Option<&str>, right_kind: SourceKind| {
            let mut left = world(SourceKind::PaperNet, "paper", &[(0, 0)]);
            let mut right = world(right_kind, "plank", &[(0, 0)]);
            left.chunks.get_mut(&pos).unwrap().block_entities = vec![entity(left_nbt)];
            right.chunks.get_mut(&pos).unwrap().block_entities = vec![entity(right_nbt)];
            diff(&left, &right)
        };
        let report = pair(Some(sign), None, SourceKind::PlankNet);
        let be = report.category(Category::BlockEntity).unwrap();
        assert_eq!(be.count, 1);
        assert_eq!(
            (be.examples[0].left.as_str(), be.examples[0].right.as_str()),
            (sign, "{}")
        );
        assert_eq!(
            pair(None, Some(sign), SourceKind::PlankNet).verdict(),
            Verdict::Different
        );
        assert_eq!(
            pair(None, Some("{}"), SourceKind::PlankNet).verdict(),
            Verdict::Equal
        );
        assert_eq!(
            pair(None, None, SourceKind::PlankNet).verdict(),
            Verdict::Equal
        );
        // Between families NBT is still not compared.
        assert_eq!(
            pair(Some(sign), None, SourceKind::PlankAnvil).verdict(),
            Verdict::Equal
        );
    }

    fn entry(id: &str, pos: [i32; 3], delay: i32) -> SavedTickEntry {
        SavedTickEntry {
            id: id.to_owned(),
            pos,
            delay,
            priority: 0,
        }
    }

    /// Paper's and Plank's worlds with the given tick lists in chunk (0, 0).
    fn tick_worlds(left: ChunkTicks, right: ChunkTicks) -> (NormalizedWorld, NormalizedWorld) {
        let mut l = world(SourceKind::PaperDisk, "paper", &square(1));
        let mut r = world(SourceKind::PlankAnvil, "plank", &square(1));
        l.ticks = Some(BTreeMap::from([(ChunkCoord::new(0, 0), left)]));
        r.ticks = Some(BTreeMap::from([(ChunkCoord::new(0, 0), right)]));
        (l, r)
    }

    #[test]
    fn equal_tick_lists() {
        let ticks = ChunkTicks {
            block: vec![entry("minecraft:repeater", [1, -60, 2], 2)],
            fluid: vec![entry("minecraft:water", [3, -60, 4], 5)],
        };
        let (left, right) = tick_worlds(ticks.clone(), ticks);
        let report = diff(&left, &right);
        assert_eq!(report.verdict(), Verdict::Equal);
        assert_eq!(
            report.compared.len(),
            Category::ALL.len() - Category::ADDED.len()
        );
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("paper 1 block ticks and 1 fluid ticks in 1 chunks"))
        );
        // A chunk without an entry has empty lists: equal to an empty entry.
        let (mut left, right) = tick_worlds(ChunkTicks::default(), ChunkTicks::default());
        left.ticks = Some(BTreeMap::new());
        assert_eq!(diff(&left, &right).verdict(), Verdict::Equal);
    }

    #[test]
    fn one_tick_difference_per_field() {
        let base = entry("minecraft:water", [3, -60, 4], 5);
        let changed = [
            entry("minecraft:flowing_water", [3, -60, 4], 5),
            entry("minecraft:water", [3, -59, 4], 5),
            entry("minecraft:water", [3, -60, 4], 4),
            SavedTickEntry {
                priority: -1,
                ..base.clone()
            },
        ];
        for other in changed {
            let (left, right) = tick_worlds(
                ChunkTicks {
                    block: Vec::new(),
                    fluid: vec![base.clone()],
                },
                ChunkTicks {
                    block: Vec::new(),
                    fluid: vec![other.clone()],
                },
            );
            let report = diff(&left, &right);
            assert_eq!(report.categories.len(), 1, "{other:?}");
            let ticks = report.category(Category::TicksFluid).unwrap();
            assert_eq!((ticks.count, ticks.chunks_affected), (1, 1));
            let e = &ticks.examples[0];
            assert_eq!(e.chunk, ChunkCoord::new(0, 0));
            assert_eq!(e.block, Some([3, -60, 4]));
            assert_eq!(e.left, "minecraft:water (3, -60, 4) t=5 p=0");
            assert_eq!(e.right, other.describe());
            assert_eq!(e.note.as_deref(), Some("fluid_ticks[0]"));
            assert_eq!(report.verdict(), Verdict::Different);
            let map: BTreeMap<_, _> = report.chunk_map.iter().cloned().collect();
            assert_eq!(map[&ChunkCoord::new(0, 0)], [Category::TicksFluid]);
        }
    }

    #[test]
    fn tick_lists_are_ordered() {
        let a = entry("minecraft:repeater", [1, -60, 2], 2);
        let b = entry("minecraft:comparator", [2, -60, 2], 2);
        let (left, right) = tick_worlds(
            ChunkTicks {
                block: vec![a.clone(), b.clone()],
                fluid: Vec::new(),
            },
            ChunkTicks {
                block: vec![b.clone(), a.clone()],
                fluid: Vec::new(),
            },
        );
        let report = diff(&left, &right);
        let ticks = report.category(Category::TicksBlock).unwrap();
        assert_eq!(ticks.count, 2);
        assert!(
            ticks.examples[0]
                .note
                .as_deref()
                .unwrap()
                .contains("same entries in another order")
        );
        // A missing entry counts once, shown as missing.
        let (left, right) = tick_worlds(
            ChunkTicks {
                block: vec![a.clone(), b],
                fluid: Vec::new(),
            },
            ChunkTicks {
                block: vec![a],
                fluid: Vec::new(),
            },
        );
        let report = diff(&left, &right);
        let ticks = report.category(Category::TicksBlock).unwrap();
        assert_eq!(ticks.count, 1);
        assert_eq!(ticks.examples[0].right, MISSING);
        assert_eq!(ticks.examples[0].note.as_deref(), Some("block_ticks[1]"));
    }

    #[test]
    fn stale_lava_delay_is_known_only() {
        // The stale tick sits on cobblestone at local (2, 3, 4) of section -4 on both sides.
        let pos = [2, -64 + 3, 4];
        let index = (3 << 8) | (4 << 4) | 2;
        let stale = |delay| entry("minecraft:flowing_lava", pos, delay);
        let lists = |delay| ChunkTicks {
            block: Vec::new(),
            fluid: vec![stale(delay)],
        };
        let (mut left, mut right) = tick_worlds(lists(120), lists(30));
        for world in [&mut left, &mut right] {
            let chunk = world.chunks.get_mut(&ChunkCoord::new(0, 0)).unwrap();
            set_block(chunk, index, "minecraft:cobblestone");
            assert_eq!(chunk.block_at(pos), Some("minecraft:cobblestone"));
        }
        let report = diff(&left, &right);
        assert_eq!(report.categories.len(), 1);
        let excused = report.category(Category::TicksStaleLava).unwrap();
        assert_eq!(excused.count, 1);
        assert_eq!(
            excused.known.as_ref().unwrap().category,
            "ticks.fluid.stale_lava"
        );
        assert!(
            excused.examples[0]
                .note
                .as_deref()
                .unwrap()
                .contains("stale lava tick on minecraft:cobblestone")
        );
        assert_eq!(report.verdict(), Verdict::KnownOnly);

        // On a cell that was not converted (grass here): a real difference.
        let (left, right) = tick_worlds(lists(120), lists(30));
        let report = diff(&left, &right);
        assert!(report.category(Category::TicksFluid).is_some());
        assert!(report.category(Category::TicksStaleLava).is_none());
        assert_eq!(report.verdict(), Verdict::Different);
    }

    #[test]
    fn random_delays_are_known_by_window() {
        let repeater = entry("minecraft:repeater", [1, -60, 2], 2);
        let fire = |delay| entry("minecraft:fire", [5, -60, 5], delay);
        let coral = |delay| entry("minecraft:tube_coral", [6, -60, 5], delay);
        let lists = |block: Vec<SavedTickEntry>| ChunkTicks {
            block,
            fluid: Vec::new(),
        };
        // Different draws: other delays and another queue order; the repeater still matches.
        let (left, right) = tick_worlds(
            lists(vec![fire(31), repeater.clone(), coral(70)]),
            lists(vec![coral(95), repeater.clone(), fire(38)]),
        );
        let report = diff(&left, &right);
        assert_eq!(report.categories.len(), 1, "{:#?}", report.categories);
        let excused = report.category(Category::TicksRandomDelay).unwrap();
        assert_eq!(excused.count, 2);
        assert_eq!(
            excused.known.as_ref().unwrap().category,
            "ticks.block.random_delay"
        );
        assert!(
            excused.examples[0]
                .note
                .as_deref()
                .unwrap()
                .contains("within the window")
        );
        assert_eq!(report.verdict(), Verdict::KnownOnly);

        // The same entries in another order only: counted once, known.
        let (left, right) = tick_worlds(
            lists(vec![fire(31), repeater.clone()]),
            lists(vec![repeater.clone(), fire(31)]),
        );
        let report = diff(&left, &right);
        let excused = report.category(Category::TicksRandomDelay).unwrap();
        assert_eq!(excused.count, 1);
        assert_eq!(report.verdict(), Verdict::KnownOnly);

        // A deterministic entry that differs, a delay past the window and a missing fire tick
        // are real differences.
        let (left, right) = tick_worlds(
            lists(vec![fire(31), repeater.clone(), coral(70)]),
            lists(vec![fire(40), entry("minecraft:repeater", [1, -60, 2], 3)]),
        );
        let report = diff(&left, &right);
        let real = report.category(Category::TicksBlock).unwrap();
        // The repeater on each side, the fire past the window, the coral on the left only.
        assert_eq!(real.count, 4, "{:#?}", real.examples);
        assert!(report.category(Category::TicksRandomDelay).is_none());
        assert_eq!(report.verdict(), Verdict::Different);

        // Without a random-delay entry the list stays ordered.
        let (left, right) = tick_worlds(
            lists(vec![
                repeater.clone(),
                entry("minecraft:comparator", [2, -60, 2], 2),
            ]),
            lists(vec![
                entry("minecraft:comparator", [2, -60, 2], 2),
                repeater,
            ]),
        );
        let report = diff(&left, &right);
        assert_eq!(report.category(Category::TicksBlock).unwrap().count, 2);
        assert!(report.category(Category::TicksRandomDelay).is_none());
    }

    #[test]
    fn ticks_on_one_side_only_are_not_compared() {
        let (left, mut right) = tick_worlds(
            ChunkTicks {
                block: vec![entry("minecraft:repeater", [1, -60, 2], 2)],
                fluid: Vec::new(),
            },
            ChunkTicks::default(),
        );
        right.ticks = None;
        let report = diff(&left, &right);
        assert_eq!(report.verdict(), Verdict::Equal);
        assert!(Category::TICKS.iter().all(|c| !report.compared.contains(c)));
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("saved tick lists not compared: only paper"))
        );
    }

    /// M10: an added category is listed as compared, inserted in report order and labelled
    /// from its pin; a second call merges into the same entry.
    #[test]
    fn added_categories() {
        let left = world(SourceKind::PaperDisk, "paper", &square(0));
        let right = world(SourceKind::PlankAnvil, "plank", &square(0));
        let mut report = diff(&left, &right);
        assert!(!report.compared.contains(&Category::AnvilDamage));
        let options = DiffOptions::default();
        let known = KnownDifferences::default();
        let mut found = AddedDifferences::default();
        found.push(example(
            ChunkCoord::new(0, 0),
            Some([1, -60, 1]),
            None,
            "minecraft:anvil[facing=north]",
            "minecraft:chipped_anvil[facing=north]",
        ));
        add_category(
            &mut report,
            Category::AnvilDamage,
            found.clone(),
            &options,
            &known,
        );
        add_category(
            &mut report,
            Category::EntityCount,
            AddedDifferences::default(),
            &options,
            &known,
        );
        assert!(report.compared.contains(&Category::AnvilDamage));
        assert!(report.compared.contains(&Category::EntityCount));
        let anvil = report.category(Category::AnvilDamage).unwrap();
        assert_eq!(anvil.count, 1);
        assert!(anvil.known.is_some(), "the anvil pin labels it");
        assert_eq!(report.verdict(), Verdict::KnownOnly);
        add_category(&mut report, Category::AnvilDamage, found, &options, &known);
        assert_eq!(report.category(Category::AnvilDamage).unwrap().count, 2);
        let mut position = AddedDifferences::default();
        position.push(example(ChunkCoord::new(0, 0), None, None, "item", "-"));
        add_category(
            &mut report,
            Category::EntityPosition,
            position,
            &options,
            &known,
        );
        assert_eq!(report.verdict(), Verdict::Different);
        let empty = empty_report(Scope::Disk, "x", ("paper", "plank"), 0);
        assert_eq!(empty.verdict(), Verdict::NotCompared);
        for category in Category::ADDED {
            assert_eq!(Category::from_token(category.token()), Some(category));
        }
    }
}
