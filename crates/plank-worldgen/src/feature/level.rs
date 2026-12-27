//! The level that features read and write while a chunk is decorated (vanilla
//! `WorldGenRegion` over proto chunks).
//!
//! The decorated chunk's 3×3 neighbourhood is writable. Reads reach further: within eight
//! chunks vanilla hands out proto chunks that only hold structure starts, so blocks there read
//! as air and heightmaps as the bottom of the world. Writes outside the 3×3 area are refused
//! (`ensureCanWrite` is false) and the caller sees `false`, as in vanilla.
//!
//! Heightmaps: every chunk of the neighbourhood is at least at the terrain status, whose
//! heightmaps are the four final kinds. Those are primed before decoration and maintained by
//! every write (priming and maintenance agree, so this is what vanilla's lazy priming yields).
//! The two world-generation kinds stay as the terrain step left them.

use plank_data::blocks;
use plank_data::physics;
use plank_data::{GameVersion, game_data};
use plank_game::environment::biome_zoom::zoomed_cell;
use plank_game::world::{BlockWorld, Direction, WorldContext};
use plank_types::{BlockPos, ChunkPos};
use plank_world::{BlockEntity, Chunk, ContainerKind, HeightmapKind, SavedTick};
use rustc_hash::FxHashMap;

/// `Block.UPDATE_NEIGHBORS`.
pub const UPDATE_NEIGHBORS: u32 = 1;
/// `Block.UPDATE_CLIENTS`.
pub const UPDATE_CLIENTS: u32 = 2;
/// `Block.UPDATE_ALL` (neighbours and clients).
pub const UPDATE_ALL: u32 = 3;
/// `Block.UPDATE_KNOWN_SHAPE`: also suppresses the post-processing mark.
pub const UPDATE_KNOWN_SHAPE: u32 = 16;

/// A chunk being generated, with the scheduled ticks a proto chunk keeps beside its blocks.
#[derive(Debug, Clone)]
pub struct ProtoChunk {
    /// Blocks, biomes, heightmaps, block entities and post-processing marks.
    pub chunk: Chunk,
    /// `block_ticks` scheduled during generation (delay counted from generation time).
    pub block_ticks: Vec<SavedTick>,
    /// `fluid_ticks` scheduled during generation.
    pub fluid_ticks: Vec<SavedTick>,
    /// Whether this chunk has been decorated already (its features status is reached).
    pub decorated: bool,
    /// Entities spawned into this chunk during generation, as saved entity NBT
    /// (`ProtoChunk.getEntities`), in spawn order.
    pub entities: Vec<plank_nbt::Compound>,
    /// The distinct biome values stored in `chunk`, computed on first use. The biomes step
    /// fills a chunk before its proto chunk exists, and nothing afterwards writes biomes
    /// through a proto chunk (features write blocks only, and the stored-chunk biomes step
    /// runs on chunks that already passed features, outside any proto chunk), so the set is
    /// fixed for this proto chunk's lifetime: as long as it sits in a decoration window or
    /// the finished cache it is scanned once, however many neighbouring decorations ask.
    /// Sorted, so the same set extends any caller's set in the same order.
    biome_values: std::sync::OnceLock<Box<[u32]>>,
}

impl ProtoChunk {
    /// Wraps a chunk that has no scheduled ticks yet.
    pub fn new(chunk: Chunk) -> Self {
        Self {
            chunk,
            block_ticks: Vec::new(),
            fluid_ticks: Vec::new(),
            decorated: false,
            entities: Vec::new(),
            biome_values: std::sync::OnceLock::new(),
        }
    }
}

/// A rolling record of the writes of each placed feature, in the format of the official-jar
/// oracle: per feature, the number of accepted `setBlock` calls and a hash over their
/// positions and states.
#[derive(Debug, Clone, Default)]
pub struct Trace {
    /// `(label, feature, writes, hash)` per placed feature, in placement order.
    pub entries: Vec<(String, String, u32, i64)>,
    current: Option<(String, String, u32, u64)>,
    /// When set, the writes of the feature with this id are listed in `dumped`.
    pub dump: Option<String>,
    /// `(x, y, z, state)` of the dumped feature's writes.
    pub dumped: Vec<(i32, i32, i32, u16)>,
    /// Configured feature types that were skipped as not implemented.
    pub unsupported: std::collections::BTreeSet<&'static str>,
    /// When set, every entry also gets the hash of the whole 3×3 neighbourhood after the
    /// feature (catches writes that bypass the level, like ores).
    pub full_hash: bool,
    /// The neighbourhood hashes, one per entry, when `full_hash` is set.
    pub region_hashes: Vec<i64>,
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

/// One step of the oracle's hash: xor in a Java `int`, multiply by the FNV prime.
pub fn mix(hash: u64, value: i32) -> u64 {
    (hash ^ i64::from(value).cast_unsigned()).wrapping_mul(FNV_PRIME)
}

impl Trace {
    /// Starts recording the writes of `feature`, closing the previous one.
    pub fn begin(&mut self, label: &str, feature: &str) {
        self.finish();
        self.current = Some((label.to_owned(), feature.to_owned(), 0, FNV_OFFSET));
    }

    /// Closes the current feature.
    pub fn finish(&mut self) {
        if let Some((label, feature, writes, hash)) = self.current.take() {
            self.entries
                .push((label, feature, writes, hash.cast_signed()));
        }
    }

    fn record(&mut self, pos: BlockPos, state: u16) {
        if let Some((_, feature, writes, hash)) = &mut self.current {
            *writes += 1;
            *hash = mix(
                mix(mix(mix(*hash, pos.x), pos.y), pos.z),
                crate::pipeline::oracle_state(state),
            );
            if self.dump.as_deref() == Some(feature.as_str()) {
                self.dumped.push((pos.x, pos.y, pos.z, state));
            }
        }
    }
}

/// The 5×5 proto chunks around a chunk being decorated, in fixed array storage.
///
/// A decoration reads and writes the 5×5 around its chunk (and writes only the 3×3), so
/// the slot of a chunk is arithmetic from its offset to the centre instead of a hash
/// lookup. A position outside the 5×5, and an empty slot, answer exactly as a map holding
/// only these chunks answers: no chunk. Iterating the window yields its slots row by row
/// (north to south, west to east), never in hash order.
pub struct ChunkWindow {
    center: ChunkPos,
    slots: [Option<ProtoChunk>; 25],
}

impl ChunkWindow {
    /// An empty window centred on `center`.
    pub fn new(center: ChunkPos) -> Self {
        Self {
            center,
            slots: std::array::from_fn(|_| None),
        }
    }

    /// The chunk the window is centred on.
    pub const fn center(&self) -> ChunkPos {
        self.center
    }

    /// The slot of `pos` (row `z`, then column `x`), outside the 5×5 `None`.
    fn index(&self, pos: ChunkPos) -> Option<usize> {
        let dx = pos.x.checked_sub(self.center.x)?;
        let dz = pos.z.checked_sub(self.center.z)?;
        if !(-2..=2).contains(&dx) || !(-2..=2).contains(&dz) {
            return None;
        }
        let dx = usize::try_from(dx + 2).unwrap_or(0);
        let dz = usize::try_from(dz + 2).unwrap_or(0);
        Some(dz * 5 + dx)
    }

    /// Puts `proto` in the slot of its chunk (`proto.chunk.pos()` need not match `pos`
    /// for the callers that hand proto chunks out by position); whether the position is
    /// in the window. A position outside the window drops the proto chunk.
    pub fn insert(&mut self, pos: ChunkPos, proto: ProtoChunk) -> bool {
        let Some(index) = self.index(pos) else {
            return false;
        };
        self.slots[index] = Some(proto);
        true
    }

    /// The proto chunk at `pos`, if it is in the window and its slot is filled.
    pub fn get(&self, pos: ChunkPos) -> Option<&ProtoChunk> {
        self.index(pos).and_then(|index| self.slots[index].as_ref())
    }

    /// The proto chunk at `pos`, mutably, as [`ChunkWindow::get`].
    pub fn get_mut(&mut self, pos: ChunkPos) -> Option<&mut ProtoChunk> {
        self.index(pos).and_then(|index| self.slots[index].as_mut())
    }
}

impl IntoIterator for ChunkWindow {
    type Item = (ChunkPos, ProtoChunk);
    type IntoIter = ChunkWindowIter;

    fn into_iter(self) -> Self::IntoIter {
        ChunkWindowIter {
            center: self.center,
            slots: self.slots.into_iter(),
            index: 0,
        }
    }
}

/// Rows of a [`ChunkWindow`] taken apart: `(pos, proto)` per filled slot, row by row.
pub struct ChunkWindowIter {
    center: ChunkPos,
    slots: std::array::IntoIter<Option<ProtoChunk>, 25>,
    index: usize,
}

impl Iterator for ChunkWindowIter {
    type Item = (ChunkPos, ProtoChunk);

    fn next(&mut self) -> Option<Self::Item> {
        for slot in self.slots.by_ref() {
            let at = self.index;
            self.index += 1;
            if let Some(proto) = slot {
                let dx = i32::try_from(at % 5).unwrap_or(0) - 2;
                let dz = i32::try_from(at / 5).unwrap_or(0) - 2;
                return Some((ChunkPos::new(self.center.x + dx, self.center.z + dz), proto));
            }
        }
        None
    }
}

/// Where a [`FeatureLevel`] finds its proto chunks: the map it was handed, or the fixed
/// 5×5 window of the chunk being decorated. Both answer a position outside their chunks
/// with no chunk, exactly as the map did.
enum ChunkStorage<'a> {
    Map(&'a mut FxHashMap<ChunkPos, ProtoChunk>),
    Window(&'a mut ChunkWindow),
}

/// The level features see (vanilla `WorldGenRegion` during the features step).
pub struct FeatureLevel<'a> {
    chunks: ChunkStorage<'a>,
    center: ChunkPos,
    /// The writable chunk rectangle (inclusive); the centre's 3×3 by default, wider for a
    /// live placement that writes straight to the level over a whole template.
    write_min: ChunkPos,
    write_max: ChunkPos,
    seed: i64,
    zoom_seed: i64,
    sea_level: i32,
    min_y: i32,
    height: i32,
    biome_fallback: &'a dyn Fn(i32, i32, i32) -> u32,
    trace: Option<&'a mut Trace>,
    context: WorldContext,
    unsupported: std::collections::BTreeSet<&'static str>,
    region_random: crate::random::Random,
    /// Every accepted `setBlock` as `(pos, state, flags)`, when recording (live placement).
    writes: Option<&'a mut Vec<(BlockPos, u16, u32)>>,
    /// Live placement: writes create and remove no block entities (Paper's tree capture keeps
    /// them out of the world until the replay).
    live: bool,
    /// The entities a live placement added, each with the number of writes made before it.
    live_entities: Vec<(usize, plank_nbt::Compound)>,
    /// The ticks the block behaviours schedule while [`FeatureLevel::capturing_ticks`] runs
    /// (`ScheduledTickAccess` of a `WorldGenRegion`); no ticks are taken otherwise.
    captured_ticks: Option<plank_world::ScheduledTicks>,
    /// The live level's facts (difficulty, clocks, moon) the region delegates to.
    facts: plank_ports::GenerationFacts,
    /// Reused scratch of ore placement: the visited-position bitset (words), the vein
    /// data and the per-axis normalized offsets, so each ore feature allocates nothing.
    ore_tested: Vec<u64>,
    ore_data: Vec<f64>,
    ore_axis: Vec<f64>,
    /// Reused scratch of placed-feature placement: the depth-first stack and its output.
    placement_stack: Vec<(BlockPos, usize)>,
    placement_produced: Vec<BlockPos>,
    /// Last biome query: the position and its zoomed biome. Placement asks for the same
    /// origin once per placed feature of a chunk.
    last_biome: std::cell::Cell<Option<(BlockPos, u32)>>,
}

/// The context of a generation region: a new world's generation facts (easy, game time 0,
/// so the first night's full moon) until the generator supplies the level's own
/// ([`FeatureLevel::with_facts`]).
fn generation_context(seed: i64) -> WorldContext {
    let mut context = WorldContext::new(512, seed);
    mirror_facts(&mut context, plank_ports::GenerationFacts::default());
    context
}

/// Writes `facts` into the region's environment, so the game code that reads the level's
/// difficulty, clock and moon from it sees the facts the region delegates to.
fn mirror_facts(context: &mut WorldContext, facts: plank_ports::GenerationFacts) {
    context.environment.difficulty = facts.difficulty;
    context.environment.day_time = facts.day_time;
    context.environment.moon_brightness = facts.moon_brightness;
}

impl std::fmt::Debug for FeatureLevel<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FeatureLevel")
            .field("center", &self.center)
            .field("seed", &self.seed)
            .finish_non_exhaustive()
    }
}

/// Air, the state of blocks in chunks outside the generated neighbourhood.
fn air() -> u16 {
    0
}

fn void_air() -> u16 {
    use std::sync::OnceLock;
    static STATE: OnceLock<u16> = OnceLock::new();
    *STATE.get_or_init(|| blocks::default_state("minecraft:void_air").unwrap_or(0))
}

/// The position `(dx, dy, dz)` away from `pos`.
pub const fn offset(pos: BlockPos, dx: i32, dy: i32, dz: i32) -> BlockPos {
    BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz)
}

/// The position next to `pos` towards `direction`.
pub const fn step(pos: BlockPos, direction: Direction) -> BlockPos {
    plank_game::world::relative(pos, direction)
}

impl<'a> FeatureLevel<'a> {
    /// A level centred on `center`, whose 3×3 neighbourhood must be in `chunks`.
    /// `biome_fallback` answers noise-biome reads (quart coordinates) outside the
    /// neighbourhood from the biome source.
    pub fn new(
        chunks: &'a mut FxHashMap<ChunkPos, ProtoChunk>,
        center: ChunkPos,
        seed: i64,
        sea_level: i32,
        biome_fallback: &'a dyn Fn(i32, i32, i32) -> u32,
    ) -> Self {
        let (min_y, height) = chunks.get(&center).map_or((-64, 384), |proto| {
            (
                proto.chunk.min_y(),
                i32::try_from(proto.chunk.height()).unwrap_or(384),
            )
        });
        Self::assemble(
            ChunkStorage::Map(chunks),
            center,
            seed,
            sea_level,
            biome_fallback,
            min_y,
            height,
        )
    }

    /// A level centred on `center` over the fixed 5×5 `window` around it (the window's
    /// centre is `center`): every read or write finds its proto chunk by offset, and a
    /// chunk outside the window answers exactly as a map without it did.
    pub fn in_window(
        window: &'a mut ChunkWindow,
        center: ChunkPos,
        seed: i64,
        sea_level: i32,
        biome_fallback: &'a dyn Fn(i32, i32, i32) -> u32,
    ) -> Self {
        let (min_y, height) = window.get(center).map_or((-64, 384), |proto| {
            (
                proto.chunk.min_y(),
                i32::try_from(proto.chunk.height()).unwrap_or(384),
            )
        });
        Self::assemble(
            ChunkStorage::Window(window),
            center,
            seed,
            sea_level,
            biome_fallback,
            min_y,
            height,
        )
    }

    fn assemble(
        chunks: ChunkStorage<'a>,
        center: ChunkPos,
        seed: i64,
        sea_level: i32,
        biome_fallback: &'a dyn Fn(i32, i32, i32) -> u32,
        min_y: i32,
        height: i32,
    ) -> Self {
        Self {
            chunks,
            write_min: ChunkPos::new(center.x - 1, center.z - 1),
            write_max: ChunkPos::new(center.x + 1, center.z + 1),
            center,
            seed,
            zoom_seed: plank_game::environment::biome_zoom::hashed_seed(seed),
            sea_level,
            min_y,
            height,
            biome_fallback,
            trace: None,
            context: generation_context(seed),
            unsupported: std::collections::BTreeSet::new(),
            region_random: region_random(seed, center),
            writes: None,
            live: false,
            live_entities: Vec::new(),
            captured_ticks: None,
            facts: plank_ports::GenerationFacts::default(),
            ore_tested: Vec::new(),
            ore_data: Vec::new(),
            ore_axis: Vec::new(),
            placement_stack: Vec::new(),
            placement_produced: Vec::new(),
            last_biome: std::cell::Cell::new(None),
        }
    }

    /// Takes the ore-placement scratch buffers ([`FeatureLevel::restore_ore_scratch`] puts
    /// them back): the visited-position bitset, the vein data and the per-axis offsets.
    pub(crate) fn take_ore_scratch(&mut self) -> (Vec<u64>, Vec<f64>, Vec<f64>) {
        (
            std::mem::take(&mut self.ore_tested),
            std::mem::take(&mut self.ore_data),
            std::mem::take(&mut self.ore_axis),
        )
    }

    /// Puts the ore-placement scratch buffers back.
    pub(crate) fn restore_ore_scratch(&mut self, tested: Vec<u64>, data: Vec<f64>, axis: Vec<f64>) {
        self.ore_tested = tested;
        self.ore_data = data;
        self.ore_axis = axis;
    }

    /// Takes the placed-feature scratch buffers ([`FeatureLevel::restore_placement_scratch`]
    /// puts them back): the depth-first stack and its output.
    pub(crate) fn take_placement_scratch(&mut self) -> (Vec<(BlockPos, usize)>, Vec<BlockPos>) {
        (
            std::mem::take(&mut self.placement_stack),
            std::mem::take(&mut self.placement_produced),
        )
    }

    /// Puts the placed-feature scratch buffers back.
    pub(crate) fn restore_placement_scratch(
        &mut self,
        stack: Vec<(BlockPos, usize)>,
        produced: Vec<BlockPos>,
    ) {
        self.placement_stack = stack;
        self.placement_produced = produced;
    }

    /// Widens the writable chunk rectangle to `min..=max` (inclusive): a live placement
    /// that writes straight to the level over a whole template, instead of the centre's
    /// 3×3 generation neighbourhood.
    #[must_use]
    pub fn with_write_area(mut self, min: ChunkPos, max: ChunkPos) -> Self {
        self.write_min = min;
        self.write_max = max;
        self
    }

    /// Sets the build height from the live level's own dimensions, for a placement whose
    /// centre chunk is not in the snapshot (an unloaded origin).
    #[must_use]
    pub fn with_dimensions(mut self, min_y: i32, height: i32) -> Self {
        self.min_y = min_y;
        self.height = height;
        self
    }

    /// Whether `chunk` is inside the writable rectangle.
    const fn in_write_area(&self, chunk: ChunkPos) -> bool {
        chunk.x >= self.write_min.x
            && chunk.x <= self.write_max.x
            && chunk.z >= self.write_min.z
            && chunk.z <= self.write_max.z
    }

    /// Reads `facts` as the live level's difficulty, clocks and moon (a new world's by
    /// default).
    #[must_use]
    pub fn with_facts(mut self, facts: plank_ports::GenerationFacts) -> Self {
        self.facts = facts;
        mirror_facts(&mut self.context, facts);
        self
    }

    /// The live level's facts this region reads.
    pub const fn facts(&self) -> plank_ports::GenerationFacts {
        self.facts
    }

    /// `WorldGenRegion.getCurrentDifficultyAt`: the level's difficulty at its overworld clock
    /// time under its moon, in a chunk never inhabited.
    pub fn difficulty(&self) -> plank_game::world::difficulty::DifficultyInstance {
        let facts = self.facts;
        plank_game::world::difficulty::DifficultyInstance::new(
            facts.difficulty,
            facts.day_time,
            0,
            facts.moon_brightness,
        )
    }

    /// Placement into the live world under Paper's tree capture: every accepted write is
    /// appended to `writes` with its flags, writes create and remove no block entities, the
    /// biome zoom uses the level's hashed seed `zoom_seed`, and `level.getRandom()` is
    /// `region_random`.
    #[must_use]
    pub fn live(
        mut self,
        writes: &'a mut Vec<(BlockPos, u16, u32)>,
        zoom_seed: i64,
        region_random: crate::random::Random,
    ) -> Self {
        self.writes = Some(writes);
        self.live = true;
        self.zoom_seed = zoom_seed;
        self.region_random = region_random;
        self
    }

    /// Gives a live placement the level's seed, which [`FeatureLevel::seed`] answers. The
    /// randoms the constructor derives from its own seed stay as they are: a live placement
    /// replaces those a feature draws from.
    #[must_use]
    pub const fn with_world_seed(mut self, seed: i64) -> Self {
        self.seed = seed;
        self
    }

    /// The entities a [`FeatureLevel::live`] placement added, in order, each with the number
    /// of writes recorded before it.
    pub(crate) fn take_live_entities(&mut self) -> Vec<(usize, plank_nbt::Compound)> {
        std::mem::take(&mut self.live_entities)
    }

    /// Placement that records every accepted write into `writes` with its flags while
    /// keeping the proto chunks' block entities (a command's `/place`, unlike the tree
    /// capture of [`FeatureLevel::live`]): the biome zoom uses `zoom_seed` and
    /// `level.getRandom()` is `region_random`.
    #[must_use]
    pub fn recording(
        mut self,
        writes: &'a mut Vec<(BlockPos, u16, u32)>,
        zoom_seed: i64,
        region_random: crate::random::Random,
    ) -> Self {
        self.writes = Some(writes);
        self.zoom_seed = zoom_seed;
        self.region_random = region_random;
        self
    }

    /// Reads the light and fire facts of dimension type `name` (its sky light and its
    /// `infiniburn` tag), as features in a level of that dimension do: without sky light,
    /// every block reads sky light 0. Unknown names keep the overworld's.
    #[must_use]
    pub fn in_dimension(mut self, name: &str) -> Self {
        if let Some(dimension) = plank_game::environment::attributes::dimension(name) {
            self.context.environment.has_skylight = dimension.has_skylight;
            self.context.environment.infiniburn = &dimension.infiniburn;
        }
        self
    }

    /// Records every accepted write into `trace`.
    #[must_use]
    pub fn with_trace(mut self, trace: &'a mut Trace) -> Self {
        self.trace = Some(trace);
        self
    }

    /// Starts a trace entry for the next placed feature.
    pub fn trace_begin(&mut self, label: &str, feature: &str) {
        self.trace_finish();
        if let Some(trace) = self.trace.as_deref_mut() {
            trace.begin(label, feature);
        }
    }

    /// Closes the current trace entry.
    pub fn trace_finish(&mut self) {
        let open = self
            .trace
            .as_deref()
            .is_some_and(|trace| trace.current.is_some());
        if !open {
            return;
        }
        let region = if self.trace.as_deref().is_some_and(|trace| trace.full_hash) {
            Some(self.region_hash())
        } else {
            None
        };
        if let Some(trace) = self.trace.as_deref_mut() {
            trace.finish();
            if let Some(hash) = region {
                trace.region_hashes.push(hash);
            }
        }
    }

    /// The oracle's neighbourhood hash: each 3×3 chunk's block hash, mixed as two `int`s.
    fn region_hash(&self) -> i64 {
        let mut hash = FNV_OFFSET;
        for dz in -1..=1 {
            for dx in -1..=1 {
                let pos = ChunkPos::new(self.center.x + dx, self.center.z + dz);
                let chunk_hash = self
                    .proto(pos)
                    .map_or(0, |proto| crate::pipeline::chunk_block_hash(&proto.chunk));
                #[allow(clippy::cast_possible_truncation)]
                {
                    hash = mix(hash, chunk_hash as i32);
                    hash = mix(hash, (chunk_hash.cast_unsigned() >> 32) as i32);
                }
            }
        }
        hash.cast_signed()
    }

    /// Every biome stored in the chunk at `pos`, if it is in the level.
    pub fn chunk_biomes(&self, pos: ChunkPos) -> Option<std::collections::BTreeSet<u32>> {
        let mut biomes = std::collections::BTreeSet::new();
        self.extend_chunk_biomes(pos, &mut biomes).then_some(biomes)
    }

    /// Adds every biome stored in the chunk at `pos` to `biomes`; whether the chunk is in
    /// the level. The chunk's set is computed once, on its proto chunk (see
    /// [`ProtoChunk`]), and extended from on every later ask: a decoration scans the nine
    /// chunks around its centre, so without the cache each chunk was rescanned for every
    /// neighbouring centre (and again inside every rebuild of a neighbourhood).
    pub fn extend_chunk_biomes(
        &self,
        pos: ChunkPos,
        biomes: &mut std::collections::BTreeSet<u32>,
    ) -> bool {
        let Some(proto) = self.proto(pos) else {
            return false;
        };
        let chunk = &proto.chunk;
        let values = proto.biome_values.get_or_init(|| occurring_biomes(chunk));
        biomes.extend(values.iter().copied());
        true
    }

    /// Records a configured feature type that placed nothing because it is not implemented.
    pub fn note_unsupported(&mut self, kind: &'static str) {
        self.unsupported.insert(kind);
        if let Some(trace) = self.trace.as_deref_mut() {
            trace.unsupported.insert(kind);
        }
    }

    /// The configured feature types that were skipped as not implemented.
    pub fn unsupported(&self) -> &std::collections::BTreeSet<&'static str> {
        &self.unsupported
    }

    /// The chunk being decorated.
    pub const fn center(&self) -> ChunkPos {
        self.center
    }

    /// The world seed.
    pub const fn seed(&self) -> i64 {
        self.seed
    }

    /// The generator's sea level.
    pub const fn sea_level(&self) -> i32 {
        self.sea_level
    }

    /// The lowest block Y.
    pub const fn min_y(&self) -> i32 {
        self.min_y
    }

    /// The world height in blocks.
    pub const fn height(&self) -> i32 {
        self.height
    }

    /// One above the highest block Y.
    pub const fn max_y(&self) -> i32 {
        self.min_y + self.height
    }

    /// `isOutsideBuildHeight(y)`.
    pub const fn is_outside_build_height(&self, y: i32) -> bool {
        y < self.min_y || y >= self.min_y + self.height
    }

    fn proto(&self, pos: ChunkPos) -> Option<&ProtoChunk> {
        match &self.chunks {
            ChunkStorage::Map(chunks) => chunks.get(&pos),
            ChunkStorage::Window(window) => window.get(pos),
        }
    }

    fn proto_mut(&mut self, pos: ChunkPos) -> Option<&mut ProtoChunk> {
        match &mut self.chunks {
            ChunkStorage::Map(chunks) => chunks.get_mut(&pos),
            ChunkStorage::Window(window) => window.get_mut(pos),
        }
    }

    fn has_chunk(&self, pos: ChunkPos) -> bool {
        match &self.chunks {
            ChunkStorage::Map(chunks) => chunks.contains_key(&pos),
            ChunkStorage::Window(window) => window.get(pos).is_some(),
        }
    }

    /// The block state at `pos` (`getBlockState`).
    pub fn block(&self, pos: BlockPos) -> u16 {
        if self.is_outside_build_height(pos.y) {
            return void_air();
        }
        match self.proto(pos.chunk()) {
            Some(proto) => proto.chunk.block(
                usize::try_from(pos.x & 15).unwrap_or(0),
                pos.y,
                usize::try_from(pos.z & 15).unwrap_or(0),
            ),
            None => air(),
        }
    }

    /// `isEmptyBlock`: the state at `pos` is air.
    pub fn is_empty(&self, pos: BlockPos) -> bool {
        blocks::is_air(self.block(pos))
    }

    /// The fluid of the state at `pos`.
    pub fn fluid(&self, pos: BlockPos) -> physics::Fluid {
        physics::state(self.block(pos)).map_or(physics::Fluid::Empty, |state| state.fluid)
    }

    /// `ensureCanWrite`: the chunk of `pos` is in the write zone (the centre's 3×3, or the
    /// wider rectangle of [`FeatureLevel::with_write_area`]).
    pub fn can_write(&self, pos: BlockPos) -> bool {
        self.in_write_area(pos.chunk())
    }

    /// `setBlock(pos, state, flags)`: whether the write was accepted (in the write zone).
    pub fn set_block(&mut self, pos: BlockPos, state: u16, flags: u32) -> bool {
        if !self.can_write(pos) {
            return false;
        }
        let outside = self.is_outside_build_height(pos.y);
        let live = self.live;
        let post_process = if let Some(proto) = self.proto_mut(pos.chunk())
            && !outside
        {
            let chunk = &mut proto.chunk;
            let (x, z) = (
                usize::try_from(pos.x & 15).unwrap_or(0),
                usize::try_from(pos.z & 15).unwrap_or(0),
            );
            let old = chunk.block(x, pos.y, z);
            let section_empty = chunk
                .sections()
                .get(usize::try_from((pos.y - chunk.min_y()) >> 4).unwrap_or(0))
                .is_some_and(|section| section.is_empty());
            let skip = section_empty && is_plain_air(state);
            if !skip && live {
                chunk.set_block(x, pos.y, z, state);
            } else if !skip {
                chunk.set_block(x, pos.y, z, state);
                let expected = plank_world::expected_block_entity(state);
                if let Some(kind) = expected {
                    let local = plank_world::LocalPos::from_block(pos.x, pos.y, pos.z);
                    let keep = chunk
                        .block_entities()
                        .get(local)
                        .is_some_and(|entity| entity.kind == kind);
                    if !keep
                        && let Some(mut entity) = BlockEntity::new_at(kind, pos.x, pos.y, pos.z)
                    {
                        let fields =
                            plank_game::blocks::families::block_entity::default_fields(kind);
                        for (key, value) in fields.iter() {
                            entity.nbt.insert(key, value.clone());
                        }
                        chunk.block_entities_mut().insert(local, entity);
                    }
                } else if plank_world::expected_block_entity(old).is_some() {
                    chunk
                        .block_entities_mut()
                        .remove(plank_world::LocalPos::from_block(pos.x, pos.y, pos.z));
                }
            }
            if flags & UPDATE_KNOWN_SHAPE == 0 {
                post_process_pos(state, pos)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(target) = post_process {
            self.mark_post_processing(target);
        }
        if let Some(trace) = self.trace.as_deref_mut() {
            trace.record(pos, state);
        }
        if let Some(writes) = self.writes.as_deref_mut() {
            writes.push((pos, state, flags));
        }
        true
    }

    /// Writes a block without the region's bookkeeping, like features writing straight into a
    /// chunk section (`BulkSectionAccess`): no heightmap update, no block entity, no trace.
    pub fn set_block_in_section(&mut self, pos: BlockPos, state: u16) {
        if self.is_outside_build_height(pos.y) {
            return;
        }
        if let Some(proto) = self.proto_mut(pos.chunk()) {
            let chunk = &mut proto.chunk;
            let index = usize::try_from((pos.y - chunk.min_y()) >> 4).unwrap_or(0);
            let local_y = usize::try_from(pos.y & 15).unwrap_or(0);
            if let Some(section) = chunk.section_mut(index) {
                section.set_block(
                    usize::try_from(pos.x & 15).unwrap_or(0),
                    local_y,
                    usize::try_from(pos.z & 15).unwrap_or(0),
                    state,
                );
            }
        }
    }

    /// `markPosForPostProcessing`.
    pub fn mark_post_processing(&mut self, pos: BlockPos) {
        if self.is_outside_build_height(pos.y) {
            return;
        }
        if let Some(proto) = self.proto_mut(pos.chunk()) {
            proto.chunk.mark_post_processing(
                usize::try_from(pos.x & 15).unwrap_or(0),
                pos.y,
                usize::try_from(pos.z & 15).unwrap_or(0),
            );
        }
    }

    /// `getHeight(type, x, z)`: the first free Y of the column.
    pub fn height_at(&self, kind: HeightmapKind, x: i32, z: i32) -> i32 {
        let Some(proto) = self.proto(ChunkPos::new(x >> 4, z >> 4)) else {
            return self.min_y;
        };
        let chunk = &proto.chunk;
        let column = usize::try_from((x & 15) + (z & 15) * 16).unwrap_or(0);
        let relative = chunk.heightmaps().get(kind).map_or_else(
            || chunk.primed_heightmap(kind).get(column),
            |map| map.get(column),
        );
        chunk
            .min_y()
            .saturating_add(i32::try_from(relative).unwrap_or(i32::MAX))
    }

    /// `getHeightmapPos(type, pos)`.
    pub fn heightmap_pos(&self, kind: HeightmapKind, pos: BlockPos) -> BlockPos {
        BlockPos::new(pos.x, self.height_at(kind, pos.x, pos.z), pos.z)
    }

    /// `getNoiseBiome(quartX, quartY, quartZ)`.
    ///
    /// A 26.4 chunk stores no noise biomes any more (its sections hold one biome per block),
    /// so the noise comes from the biome source, as 26.4's structure resolvers do
    /// (`Structure.GenerationContext` asks `BiomeSource.createResolver`). A noise section
    /// (26.3, and 26.4 while generating) answers its cell as before.
    pub fn noise_biome(&self, quart_x: i32, quart_y: i32, quart_z: i32) -> u32 {
        let chunk_pos = ChunkPos::new(quart_x >> 2, quart_z >> 2);
        let near = self.in_write_area(chunk_pos);
        match self.proto(chunk_pos) {
            Some(proto) if near => {
                let chunk = &proto.chunk;
                let min_quart = chunk.min_y() >> 2;
                let max_quart = min_quart + i32::try_from(chunk.height() / 4).unwrap_or(96) - 1;
                let y = quart_y.clamp(min_quart, max_quart) - min_quart;
                let section_index = usize::try_from(y >> 2).unwrap_or(0);
                let section = &chunk.sections()[section_index];
                if section.has_block_biomes() {
                    return (self.biome_fallback)(quart_x, quart_y, quart_z);
                }
                let index = ContainerKind::Biomes.index(
                    usize::try_from(quart_x & 3).unwrap_or(0),
                    usize::try_from(y & 3).unwrap_or(0),
                    usize::try_from(quart_z & 3).unwrap_or(0),
                );
                section.biomes().get(index)
            }
            _ => (self.biome_fallback)(quart_x, quart_y, quart_z),
        }
    }

    /// `getBiome(pos)`: the zoomed biome at a block position. The last answer is kept: the
    /// same origin is asked once per placed feature of a chunk, and decoration never changes
    /// a biome.
    pub fn biome(&self, pos: BlockPos) -> u32 {
        if let Some((cached, biome)) = self.last_biome.get()
            && cached == pos
        {
            return biome;
        }
        // 26.4 keeps a biome per block and reads the top or bottom one for a height outside
        // the world; 26.3 zooms at the height itself, which can pick another cell.
        let block_y = if game_data::current().at_least(GameVersion::V26_4) {
            let top = self.min_y().saturating_add(self.height()).saturating_sub(1);
            pos.y.clamp(self.min_y(), top)
        } else {
            pos.y
        };
        let biome = match self.proto(pos.chunk()) {
            Some(proto) if proto.chunk.has_block_biomes() => {
                proto.chunk.biome_at(pos.x, block_y, pos.z)
            }
            _ => {
                let (x, y, z) = zoomed_cell(self.zoom_seed, pos.x, block_y, pos.z);
                self.noise_biome(x, y, z)
            }
        };
        self.last_biome.set(Some((pos, biome)));
        biome
    }

    /// The block entity at `pos`, mutable.
    pub fn block_entity_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        self.proto_mut(pos.chunk())?
            .chunk
            .block_entities_mut()
            .get_mut(plank_world::LocalPos::from_block(pos.x, pos.y, pos.z))
    }

    /// Runs `f` with the ticks that block behaviours schedule through the level (such as the
    /// shape updates of `plank_game`'s block families) taken into the proto chunks holding
    /// their positions, as a `WorldGenRegion` passes them to its chunks.
    pub fn capturing_ticks<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let outer = self
            .captured_ticks
            .replace(plank_world::ScheduledTicks::new());
        let result = f(self);
        let captured = std::mem::replace(&mut self.captured_ticks, outer);
        if let Some(captured) = captured {
            // The queue is a heap; the chunk's list keeps the order of scheduling.
            let in_order = |ticks: &plank_world::TickList| {
                let mut ticks = ticks.scheduled().to_vec();
                ticks.sort_by_key(|tick| tick.sub_tick_order);
                ticks
            };
            for tick in in_order(&captured.blocks) {
                let delay = i32::try_from(tick.trigger_tick).unwrap_or(i32::MAX);
                self.schedule_block_tick(tick.pos, tick.kind, delay);
            }
            for tick in in_order(&captured.fluids) {
                let delay = i32::try_from(tick.trigger_tick).unwrap_or(i32::MAX);
                self.schedule_fluid_tick(tick.pos, tick.kind, delay);
            }
        }
        result
    }

    /// The delay a chunk saves for a tick scheduled with `delay`. A chunk being generated has no
    /// clock and stores 0 (`ProtoChunkTicks.schedule`, the same in 26.3 and 26.4); a placement
    /// in the live world keeps the delay for its replay.
    fn saved_delay(&self, delay: i32) -> i32 {
        if self.writes.is_some() { delay } else { 0 }
    }

    /// Schedules a block tick (`scheduleTick(pos, block, delay)`).
    pub fn schedule_block_tick(&mut self, pos: BlockPos, block: u32, delay: i32) {
        let delay = self.saved_delay(delay);
        if let Some(proto) = self.proto_mut(pos.chunk()) {
            push_tick(&mut proto.block_ticks, pos, block, delay);
        }
    }

    /// Schedules a fluid tick (`scheduleTick(pos, fluid, delay)`).
    pub fn schedule_fluid_tick(&mut self, pos: BlockPos, fluid: u32, delay: i32) {
        let delay = self.saved_delay(delay);
        if let Some(proto) = self.proto_mut(pos.chunk()) {
            push_tick(&mut proto.fluid_ticks, pos, fluid, delay);
        }
    }

    /// `addFreshEntity`: stores a saved entity in the chunk holding its block position
    /// (`Pos` floored), like `WorldGenRegion` does through `ProtoChunk.addEntity`. An entity
    /// without a usable `Pos`, or outside the generated neighbourhood, is dropped.
    pub fn add_entity(&mut self, entity: plank_nbt::Compound) {
        let written = self.writes.as_deref().map_or(0, Vec::len);
        let live = self.live;
        let Some(chunk) = entity_chunk(&entity) else {
            return;
        };
        if let Some(proto) = self.proto_mut(chunk) {
            if live {
                self.live_entities.push((written, entity));
            } else {
                proto.entities.push(entity);
            }
        }
    }

    /// `getRandom()`: the region's own random source, shared by every feature of this
    /// decoration (vanilla seeds it from the world seed and the centre chunk).
    pub fn region_random(&mut self) -> &mut crate::random::Random {
        &mut self.region_random
    }

    /// Whether this level records its writes (a command's `/place` capture): the
    /// placement random is then the live level random, against the generation
    /// region random of a plain decoration level.
    pub fn records_writes(&self) -> bool {
        self.writes.is_some()
    }

    /// `BlockState.canSurvive(level, pos)` through the game rules.
    pub fn can_survive(&self, state: u16, pos: BlockPos) -> bool {
        plank_game::blocks::families::can_survive(self, state, pos)
    }
}

/// The chunk of an entity's block position (`SectionPos.blockToSectionCoord(getBlockX())`).
#[allow(clippy::cast_possible_truncation)] // Java's `Mth.floor`
fn entity_chunk(entity: &plank_nbt::Compound) -> Option<ChunkPos> {
    let [x, _, z] = entity.list("Pos")? else {
        return None;
    };
    let (x, z) = (x.to_double()?, z.to_double()?);
    if !x.is_finite() || !z.is_finite() {
        return None;
    }
    Some(ChunkPos::new(
        (x.floor() as i32) >> 4,
        (z.floor() as i32) >> 4,
    ))
}

/// `WorldGenRegion`'s random: the `minecraft:worldgen_region_random` positional factory of the
/// world's random state, at the centre chunk's corner.
fn region_random(seed: i64, center: ChunkPos) -> crate::random::Random {
    crate::random::Random::xoroshiro(seed)
        .fork_positional()
        .from_hash_of("minecraft:worldgen_region_random")
        .fork_positional()
        .at(center.x * 16, 0, center.z * 16)
}

/// The distinct biome values stored in `chunk`, sorted. A section whose palette is a
/// single value holds it in every cell, so it is added once instead of read per cell.
/// Otherwise one pass over the packed storage marks the palette indices that occur (as
/// the official container's `getAll` goes through the storage, not the palette list), and
/// each marked index contributes its value once: a palette entry no cell uses, as a
/// disk-loaded palette can carry, never appears.
fn occurring_biomes(chunk: &Chunk) -> Box<[u32]> {
    let mut biomes = std::collections::BTreeSet::new();
    for section in chunk.sections() {
        let container = section.biomes();
        match container.palette() {
            plank_world::Palette::Single(value) => {
                biomes.insert(*value);
            }
            plank_world::Palette::Indirect(ids) => {
                occurring_indirect(ids, container.storage(), &mut biomes);
            }
            plank_world::Palette::Global => {
                occurring_global(container.storage(), &mut biomes);
            }
        }
    }
    biomes.into_iter().collect()
}

/// The occurring values of one indirect-palette container: mark the palette indices the
/// packed storage holds, then insert each marked index's value (and 0 for a stray, which
/// no constructor can leave behind; see the scan comment).
fn occurring_indirect(
    ids: &[u32],
    storage: &plank_world::BitStorage,
    biomes: &mut std::collections::BTreeSet<u32>,
) {
    // The marked palette indices: a 256-bit set on the stack covers every
    // indirect palette the configurations above produce; a longer palette
    // (none is built today) falls back to a heap bit set of its own size.
    let words = ids.len().div_ceil(64);
    let mut stack = [0u64; 4];
    let mut heap: Vec<u64> = Vec::new();
    let marks: &mut [u64] = if words <= 4 {
        &mut stack[..words]
    } else {
        heap.resize(words, 0);
        &mut heap
    };
    // Word by word over the packed storage (no iterator chain): once every
    // palette index is marked the set is complete. That early exit is exact
    // because no container constructor leaves a storage value past the
    // palette (pinned by the container tests), so a stray can never be
    // missed past the exit; one met before it still reads as 0, as `get`
    // answers for it.
    let mut stray = false;
    let bits = storage.bits();
    if bits == 0 || bits > 32 {
        for raw in storage.iter() {
            #[allow(clippy::cast_possible_truncation)]
            let index = raw as usize;
            if index >= ids.len() {
                stray = true;
                continue;
            }
            marks[index >> 6] |= 1u64 << (index & 63);
        }
    } else {
        let per_word = (64 / bits).max(1) as usize;
        let mask = (1u64 << bits) - 1;
        let mut marked = 0usize;
        'scan: for (word_at, &word) in storage.words().iter().enumerate() {
            let base = word_at * per_word;
            if base >= storage.size() {
                break;
            }
            let slots = per_word.min(storage.size() - base);
            for slot in 0..slots {
                // `slot < 64 / bits`, so the shift is below 64.
                #[allow(clippy::cast_possible_truncation)]
                let shift = (slot as u32) * bits;
                // Masked to at most `bits` (at most 32) bits.
                #[allow(clippy::cast_possible_truncation)]
                let index = ((word >> shift) & mask) as usize;
                if index >= ids.len() {
                    stray = true;
                    continue;
                }
                let bit = 1u64 << (index & 63);
                if marks[index >> 6] & bit == 0 {
                    marks[index >> 6] |= bit;
                    marked += 1;
                    if marked == ids.len() {
                        break 'scan;
                    }
                }
            }
        }
    }
    for (index, &id) in ids.iter().enumerate() {
        if marks[index >> 6] >> (index & 63) & 1 == 1 {
            biomes.insert(id);
        }
    }
    if stray {
        biomes.insert(0);
    }
}

/// The occurring values of one global-palette container: the storage values themselves.
fn occurring_global(
    storage: &plank_world::BitStorage,
    biomes: &mut std::collections::BTreeSet<u32>,
) {
    // Storage values are the biome ids themselves. They are few per section,
    // so a short remembered list replaces an insert per cell; past its
    // length the set itself answers whether the value is already in. The
    // values are read word by word over the packed storage, as above.
    let mut seen = [0u32; 64];
    let mut count = 0usize;
    let mut visit = |raw: u32| {
        if seen[..count].contains(&raw) {
            return;
        }
        if count < seen.len() {
            seen[count] = raw;
            count += 1;
        }
        biomes.insert(raw);
    };
    let bits = storage.bits();
    if bits == 0 || bits > 32 {
        for raw in storage.iter() {
            visit(raw);
        }
    } else {
        let per_word = (64 / bits).max(1) as usize;
        let mask = (1u64 << bits) - 1;
        for (word_at, &word) in storage.words().iter().enumerate() {
            let base = word_at * per_word;
            if base >= storage.size() {
                break;
            }
            let slots = per_word.min(storage.size() - base);
            for slot in 0..slots {
                // `slot < 64 / bits`, so the shift is below 64.
                #[allow(clippy::cast_possible_truncation)]
                let shift = (slot as u32) * bits;
                // Masked to at most `bits` (at most 32) bits.
                #[allow(clippy::cast_possible_truncation)]
                let raw = ((word >> shift) & mask) as u32;
                visit(raw);
            }
        }
    }
}

fn push_tick(ticks: &mut Vec<SavedTick>, pos: BlockPos, kind: u32, delay: i32) {
    if ticks
        .iter()
        .any(|tick| tick.pos == pos && tick.kind == kind)
    {
        return;
    }
    ticks.push(SavedTick {
        kind,
        pos,
        delay,
        priority: 0,
        flowing: false,
    });
}

fn is_plain_air(state: u16) -> bool {
    use std::sync::OnceLock;
    static AIR: OnceLock<u16> = OnceLock::new();
    state == *AIR.get_or_init(|| blocks::default_state("minecraft:air").unwrap_or(0))
}

/// `BlockState.getPostProcessPos`: mushrooms mark themselves, soul sand and magma blocks the
/// block above (their bubble columns).
fn post_process_pos(state: u16, pos: BlockPos) -> Option<BlockPos> {
    let name = blocks::block_of_state(state)?.name;
    match name {
        "minecraft:brown_mushroom" | "minecraft:red_mushroom" => Some(pos),
        "minecraft:soul_sand" | "minecraft:magma_block" => Some(offset(pos, 0, 1, 0)),
        _ => None,
    }
}

impl BlockWorld for FeatureLevel<'_> {
    fn as_dyn(&self) -> &dyn BlockWorld {
        self
    }

    fn as_dyn_mut(&mut self) -> &mut dyn BlockWorld {
        self
    }

    fn min_y(&self) -> i32 {
        self.min_y
    }

    fn height(&self) -> i32 {
        self.height
    }

    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.has_chunk(pos.chunk())
    }

    fn state(&self, pos: BlockPos) -> u16 {
        self.block(pos)
    }

    fn write_state(&mut self, pos: BlockPos, state: u16) -> Option<plank_world::BlockWrite> {
        let old = self.block(pos);
        if old == state || !self.set_block(pos, state, UPDATE_KNOWN_SHAPE) {
            return None;
        }
        Some(plank_world::BlockWrite {
            old,
            emptiness: None,
            light_changed: false,
        })
    }

    fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity> {
        self.proto(pos.chunk())?
            .chunk
            .block_entities()
            .get(plank_world::LocalPos::from_block(pos.x, pos.y, pos.z))
    }

    fn block_entity_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        FeatureLevel::block_entity_mut(self, pos)
    }

    fn block_entity_quiet_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        FeatureLevel::block_entity_mut(self, pos)
    }

    fn put_block_entity(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity> {
        self.proto_mut(pos.chunk())?
            .chunk
            .block_entities_mut()
            .insert(
                plank_world::LocalPos::from_block(pos.x, pos.y, pos.z),
                entity,
            )
    }

    fn take_block_entity(&mut self, pos: BlockPos) -> Option<BlockEntity> {
        self.proto_mut(pos.chunk())?
            .chunk
            .block_entities_mut()
            .remove(plank_world::LocalPos::from_block(pos.x, pos.y, pos.z))
    }

    fn block_changed(&mut self, _pos: BlockPos) {}

    fn obstructing(&self, _aabb: &plank_data::shapes::Aabb) -> bool {
        false
    }

    fn ticks(&self, _pos: BlockPos) -> Option<&plank_world::ScheduledTicks> {
        self.captured_ticks.as_ref()
    }

    fn ticks_mut(&mut self, pos: BlockPos) -> Option<&mut plank_world::ScheduledTicks> {
        if !self.has_chunk(pos.chunk()) {
            return None;
        }
        self.captured_ticks.as_mut()
    }

    fn game_time(&self) -> i64 {
        self.facts.game_time
    }

    fn context(&mut self) -> &mut WorldContext {
        &mut self.context
    }

    fn context_ref(&self) -> &WorldContext {
        &self.context
    }

    fn behaviour(&self) -> &'static dyn plank_game::blocks::BlockBehaviour {
        plank_game::blocks::vanilla()
    }

    fn chunk_at(&self, pos: ChunkPos) -> Option<&Chunk> {
        self.proto(pos).map(|proto| &proto.chunk)
    }

    fn is_block_ticking(&self, _pos: ChunkPos) -> bool {
        false
    }

    fn container_viewers(&self) -> &[plank_game::world::ContainerViewer] {
        &[]
    }

    fn players(&self) -> &[plank_game::world::PlayerFacts] {
        &[]
    }

    /// Generation has no POI index: a feature never needs a meeting point.
    fn meeting_point_near(&self, _center: BlockPos, _radius: i32) -> Option<BlockPos> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_world::{BitStorage, ChunkParts, PalettedContainer, Section};

    /// Packs palette `indices` at `bits` bits, for disk-form containers.
    fn pack_indices(bits: u32, indices: &[u32]) -> Vec<u64> {
        let mut storage = BitStorage::new(bits, indices.len());
        for (index, &raw) in indices.iter().enumerate() {
            storage.set(index, raw);
        }
        storage.into_words()
    }

    /// A chunk whose first sections hold `containers` as their biome containers and whose
    /// remaining sections are single-biome 10: the set `extend_chunk_biomes` must collect is
    /// every value any cell holds, plus 10.
    fn chunk_with_biome_sections(containers: Vec<PalettedContainer>) -> Chunk {
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let base = Chunk::empty(ChunkPos::new(0, 0), dimension, 10);
        let mut sections: Vec<Section> = base.sections().iter().map(|s| (**s).clone()).collect();
        for (section, biomes) in sections.iter_mut().zip(containers) {
            *section = Section::from_containers(
                PalettedContainer::filled(ContainerKind::BlockStates, 0),
                biomes,
            );
        }
        Chunk::from_parts(ChunkParts {
            pos: base.pos(),
            dimension,
            sections,
            light: base.light().clone(),
            heightmaps: base.heightmaps().clone(),
            block_entities: base.block_entities().clone(),
            inhabited_time: base.inhabited_time(),
            carried: base.carried().clone(),
            post_processing: base.post_processing().clone(),
        })
        .unwrap()
    }

    /// The set `extend_chunk_biomes` collects for a chunk holding `containers`.
    fn collected_biomes(containers: Vec<PalettedContainer>) -> std::collections::BTreeSet<u32> {
        let pos = ChunkPos::new(0, 0);
        let mut chunks = FxHashMap::default();
        chunks.insert(pos, ProtoChunk::new(chunk_with_biome_sections(containers)));
        let fallback = |_: i32, _: i32, _: i32| 0;
        let level = FeatureLevel::new(&mut chunks, pos, 1, 63, &fallback);
        let mut biomes = std::collections::BTreeSet::new();
        assert!(level.extend_chunk_biomes(pos, &mut biomes));
        biomes
    }

    /// The collected biomes are the values the cells hold (`PalettedContainer.getAll` goes
    /// through the storage): a palette entry no cell uses never appears, in both container
    /// sizes, and a single-valued section contributes its one value.
    #[test]
    fn extend_chunk_biomes_lists_only_the_biomes_that_occur() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let set = |values: &[u32]| {
            values
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<u32>>()
        };
        // Single-valued sections, on both grids.
        assert_eq!(
            collected_biomes(vec![PalettedContainer::filled(ContainerKind::Biomes, 7)]),
            set(&[7, 10])
        );
        assert_eq!(
            collected_biomes(vec![PalettedContainer::filled(
                ContainerKind::BlockBiomes,
                8
            )]),
            set(&[8, 10])
        );
        // An indirect palette whose third entry no cell uses, on the 64-entry grid.
        let indices: Vec<u32> = (0..64).map(|i| u32::try_from(i % 2).unwrap()).collect();
        let unused_64 = PalettedContainer::from_disk(
            ContainerKind::Biomes,
            vec![11, 22, 33],
            Some(pack_indices(2, &indices)),
        )
        .unwrap();
        assert_eq!(collected_biomes(vec![unused_64]), set(&[10, 11, 22]));
        // The same on the 4096-entry grid.
        let indices: Vec<u32> = (0..4096).map(|i| u32::try_from(i % 2).unwrap()).collect();
        let unused_4096 = PalettedContainer::from_disk(
            ContainerKind::BlockBiomes,
            vec![11, 22, 33],
            Some(pack_indices(2, &indices)),
        )
        .unwrap();
        assert_eq!(collected_biomes(vec![unused_4096]), set(&[10, 11, 22]));
        // A duplicated palette entry: both entries spell the same biome, used by some cells.
        let indices: Vec<u32> = (0..4096).map(|i| u32::try_from(i % 3).unwrap()).collect();
        let duplicated = PalettedContainer::from_disk(
            ContainerKind::BlockBiomes,
            vec![11, 11, 22],
            Some(pack_indices(2, &indices)),
        )
        .unwrap();
        assert_eq!(collected_biomes(vec![duplicated]), set(&[10, 11, 22]));
        // A global palette on the 64-entry grid: more distinct values than the indirect
        // limit, held as global ids.
        let mut global_64 = PalettedContainer::filled(ContainerKind::Biomes, 41);
        for i in 0..16u32 {
            global_64.set(i as usize, 100 + i);
        }
        assert_eq!(global_64.palette(), &plank_world::Palette::Global);
        let mut expected = set(&[10, 41]);
        expected.extend(100..116);
        assert_eq!(collected_biomes(vec![global_64]), expected);
        // A global palette on the 4096-entry grid, loaded from disk: the collected set is
        // exactly what the cells read back.
        let palette: Vec<u32> = (0..257).map(|i| i % 64).collect();
        let indices: Vec<u32> = (0..4096).map(|i| u32::try_from(i % 257).unwrap()).collect();
        let global_4096 = PalettedContainer::from_disk(
            ContainerKind::BlockBiomes,
            palette,
            Some(pack_indices(9, &indices)),
        )
        .unwrap();
        assert_eq!(global_4096.palette(), &plank_world::Palette::Global);
        let mut expected = set(&[10]);
        expected.extend((0..4096).map(|i| global_4096.get(i)));
        assert_eq!(collected_biomes(vec![global_4096]), expected);
    }

    /// A chunk's set is scanned once: a later ask returns the first scan even after the
    /// level wrote blocks into the chunk, and even if the stored biomes were changed
    /// behind the proto chunk's back afterwards (nothing may do that in generation: the
    /// biomes step fills the chunk before its proto chunk exists, and features never
    /// write biomes).
    #[test]
    fn extend_chunk_biomes_reuses_the_first_scan_for_a_chunk() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let indices: Vec<u32> = (0..4096).map(|i| u32::try_from(i % 2).unwrap()).collect();
        let container = PalettedContainer::from_disk(
            ContainerKind::BlockBiomes,
            vec![11, 22, 33],
            Some(pack_indices(2, &indices)),
        )
        .unwrap();
        let pos = ChunkPos::new(0, 0);
        let mut chunks = FxHashMap::default();
        chunks.insert(
            pos,
            ProtoChunk::new(chunk_with_biome_sections(vec![container])),
        );
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut chunks, pos, 1, 63, &fallback);
        let mut first = std::collections::BTreeSet::new();
        assert!(level.extend_chunk_biomes(pos, &mut first));
        // Block writes through the level do not change the chunk's biomes.
        assert!(level.set_block(BlockPos::new(0, -64, 0), 1, UPDATE_ALL));
        let mut second = std::collections::BTreeSet::new();
        assert!(level.extend_chunk_biomes(pos, &mut second));
        assert_eq!(second, first);
        drop(level);
        // A biome written after the first scan is outside the proto chunk's contract:
        // the remembered set still answers, which is what stops the rescans.
        chunks
            .get_mut(&pos)
            .unwrap()
            .chunk
            .section_mut(0)
            .unwrap()
            .set_biome(0, 0, 0, 55);
        let level = FeatureLevel::new(&mut chunks, pos, 1, 63, &fallback);
        let mut third = std::collections::BTreeSet::new();
        assert!(level.extend_chunk_biomes(pos, &mut third));
        assert_eq!(third, first);
        assert!(!third.contains(&55));
    }

    /// Above the world 26.4 reads the biome of the top block; 26.3 zooms at the height itself.
    #[test]
    fn a_biome_above_the_world_is_the_top_one_in_26_4() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let columns = |version| {
            game_data::with_version(version, || {
                let dimension =
                    plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
                let pos = ChunkPos::new(0, 0);
                let mut chunk = Chunk::empty(pos, dimension, 0);
                for section in 0..dimension.section_count() {
                    let section = chunk.section_mut(section).unwrap();
                    for (x, y, z) in (0..64).map(|cell| (cell & 3, cell >> 4, cell >> 2 & 3)) {
                        let biome = u32::try_from(x + 4 * z).unwrap();
                        section.set_biome(x, y, z, biome);
                    }
                }
                let mut chunks = FxHashMap::default();
                chunks.insert(pos, ProtoChunk::new(chunk));
                let fallback = |_: i32, _: i32, _: i32| 99;
                let level = FeatureLevel::new(&mut chunks, pos, 1, 63, &fallback);
                (0..256)
                    .filter(|at| {
                        let biome = |y| level.biome(BlockPos::new(at & 15, y, at >> 4));
                        biome(400) != biome(319)
                    })
                    .count()
            })
        };
        assert_eq!(columns(GameVersion::V26_4), 0);
        assert_ne!(columns(GameVersion::V26_3), 0);
    }

    /// A chunk being generated saves delay 0 and the order of scheduling, in both versions.
    #[test]
    fn generated_ticks_have_no_delay_and_keep_their_order() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            game_data::with_version(version, || {
                let dimension =
                    plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
                let pos = ChunkPos::new(0, 0);
                let mut chunks = FxHashMap::default();
                chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, 0)));
                let fallback = |_: i32, _: i32, _: i32| 0;
                let mut level = FeatureLevel::new(&mut chunks, pos, 1, 63, &fallback);
                let delays = [5i64, 1, 3, 2];
                level.capturing_ticks(|level| {
                    let ticks = level.ticks_mut(BlockPos::new(0, 0, 0)).unwrap();
                    for (x, delay) in (0i32..).zip(delays) {
                        ticks.blocks.schedule(plank_world::ScheduledTick {
                            kind: 1,
                            pos: BlockPos::new(x, 0, 0),
                            trigger_tick: delay,
                            priority: 0,
                            sub_tick_order: i64::from(x),
                            flowing: false,
                        });
                    }
                });
                let ticks = &chunks[&pos].block_ticks;
                let saved: Vec<_> = ticks.iter().map(|tick| (tick.pos.x, tick.delay)).collect();
                assert_eq!(saved, [(0, 0), (1, 0), (2, 0), (3, 0)], "{version}");
            });
        }
    }

    #[test]
    fn fresh_entities_go_to_the_chunk_of_their_floored_position() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let mut chunks = FxHashMap::default();
        for pos in [ChunkPos::new(0, 0), ChunkPos::new(-1, 0)] {
            chunks.insert(pos, ProtoChunk::new(Chunk::empty(pos, dimension, 0)));
        }
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut chunks, ChunkPos::new(0, 0), 1, 63, &fallback);
        let at = |x: f64, z: f64| {
            plank_nbt::Compound::new().with(
                "Pos",
                plank_nbt::Tag::List(vec![
                    plank_nbt::Tag::Double(x),
                    plank_nbt::Tag::Double(64.0),
                    plank_nbt::Tag::Double(z),
                ]),
            )
        };
        level.add_entity(at(0.5, 3.0));
        level.add_entity(at(-0.5, 3.0));
        // Outside the region, or without a position: dropped.
        level.add_entity(at(100.0, 3.0));
        level.add_entity(plank_nbt::Compound::new());
        assert_eq!(chunks[&ChunkPos::new(0, 0)].entities, [at(0.5, 3.0)]);
        assert_eq!(chunks[&ChunkPos::new(-1, 0)].entities, [at(-0.5, 3.0)]);
    }

    /// M11b D8: the region reads the live level's facts (a new world's until published): its
    /// game time, and the local difficulty of a never-inhabited chunk at the clock and moon.
    #[test]
    fn m11b_region_reads_the_published_generation_facts() {
        use plank_game::world::BlockWorld;
        plank_mojang::testing::install_templates().expect("official server jar");

        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let mut chunks = FxHashMap::default();
        let center = ChunkPos::new(0, 0);
        chunks.insert(center, ProtoChunk::new(Chunk::empty(center, dimension, 0)));
        let fallback = |_: i32, _: i32, _: i32| 0;
        let fresh = FeatureLevel::new(&mut chunks, center, 1, 63, &fallback);
        assert_eq!(fresh.game_time(), 0);
        assert_eq!(fresh.facts(), plank_ports::GenerationFacts::default());
        assert!((fresh.difficulty().effective_difficulty() - 0.75).abs() < f32::EPSILON);
        drop(fresh);
        let facts = plank_ports::GenerationFacts {
            difficulty: 3,
            day_time: 2_000_000,
            game_time: 1_234_567,
            moon_brightness: 0.25,
        };
        let level = FeatureLevel::new(&mut chunks, center, 1, 63, &fallback).with_facts(facts);
        assert_eq!(level.game_time(), 1_234_567);
        let expected =
            plank_game::world::difficulty::DifficultyInstance::new(3, 2_000_000, 0, 0.25);
        assert_eq!(level.difficulty(), expected);
    }
}
