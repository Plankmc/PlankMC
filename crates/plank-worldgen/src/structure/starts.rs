//! Structure starts: the set walk for a chunk (`ChunkGenerator.createStructures`), the
//! weighted selection inside a set, references for the chunks around a start
//! (`createReferences`), and the thread-safe start cache.
//!
//! Starts depend only on the seed, the biome source and the noise without the beardifier, so
//! a chunk's starts can be computed at any time and in any order. [`StartCache`] computes
//! each chunk's starts once (the first thread to ask computes them, the others wait) and
//! shares them between every chunk that references them.
//!
//! # Use from the decoration step
//!
//! * [`StartCache::references`] gives a chunk's `References` (structure starts within ±8
//!   chunks whose box intersects the chunk's column), per structure in registry order, each
//!   list of start chunks in the iteration order of vanilla's per-structure `LongOpenHashSet`.
//!   That order is the order `StructureManager.startsForStructure` places them in, and the
//!   order of the `long[]` written into the chunk's `References`.
//! * [`StartCache::start`] gives the shared start of a structure at a start chunk, to run
//!   [`StructureStart::place_in_chunk`] on.
//! * [`StartCache::starts`] gives a start chunk's own starts (its `starts` NBT).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

use plank_game::loot::random::RandomSource;
use plank_types::ChunkPos;

use super::placement::PlacementState;
use super::ring_cache::RingStore;
use super::rings::{PrefetchedRings, RingCache};
use super::types::{Structure, StructureSelection, StructureSet, StructureStart};
use super::{StructureEnv, large_feature_random};

/// A start shared between the chunks that reference it. Pieces may change while they are
/// post-processed, so the start is behind a lock.
pub type SharedStart = Arc<Mutex<StructureStart>>;

/// How far (in chunks) `createReferences` looks for starts around a chunk.
pub const REFERENCE_RANGE: i32 = 8;

/// How many chunks without a valid start the cache keeps before it forgets the oldest.
/// Chunks with a valid start are always kept: their pieces can change while they are
/// post-processed, so recomputing them could lose that state.
const EMPTY_CHUNKS_KEPT: usize = 1 << 16;

/// The valid starts of one start chunk, in set walk order.
#[derive(Debug)]
pub struct ChunkStarts {
    /// The start chunk.
    pub chunk: ChunkPos,
    /// The valid starts (`getAllStarts`, invalid starts are not stored).
    pub starts: Vec<SharedStart>,
    /// The registry index of each start's structure, parallel to `starts`.
    pub structures: Vec<usize>,
}

impl ChunkStarts {
    /// The start of structure `structure` (registry index), if this chunk has one.
    pub fn get(&self, structure: usize) -> Option<&SharedStart> {
        self.structures
            .iter()
            .position(|&index| index == structure)
            .map(|position| &self.starts[position])
    }

    /// Whether the chunk has no valid start.
    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }
}

/// One structure's references in a chunk.
#[derive(Debug, Clone)]
pub struct StructureReferences {
    /// The structure.
    pub structure: Arc<Structure>,
    /// The start chunks, in vanilla's `LongOpenHashSet` iteration order.
    pub chunks: Vec<ChunkPos>,
}

/// A chunk's `References` (`createReferences`), per structure in registry order.
#[derive(Debug, Clone, Default)]
pub struct ChunkReferences {
    /// The referenced structures, in registry order; none has an empty list.
    pub structures: Vec<StructureReferences>,
}

impl ChunkReferences {
    /// The start chunks of `structure` (registry index) this chunk references.
    pub fn chunks_of(&self, structure: usize) -> &[ChunkPos] {
        self.structures
            .iter()
            .find(|entry| entry.structure.index == structure)
            .map_or(&[], |entry| entry.chunks.as_slice())
    }

    /// Whether the chunk references no start.
    pub fn is_empty(&self) -> bool {
        self.structures.is_empty()
    }
}

type StartCell = Arc<OnceLock<Arc<ChunkStarts>>>;

#[derive(Debug, Default)]
struct StartMap {
    chunks: HashMap<ChunkPos, StartCell>,
    /// Chunks whose starts turned out empty, oldest first, for eviction.
    empty: VecDeque<ChunkPos>,
}

/// The generator's structure state (`ChunkGeneratorStructureState` plus the starts vanilla
/// keeps in proto chunks): the possible sets, the stronghold rings and every chunk's starts,
/// computed on first use. Thread safe.
#[derive(Debug, Default)]
pub struct StartCache {
    starts: Mutex<StartMap>,
    rings: RingCache,
    possible_sets: OnceLock<Vec<usize>>,
}

impl StartCache {
    /// An empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty cache of a flat generator (`ChunkGeneratorStructureState.createForFlat`): the
    /// possible sets are `sets` (registry indices, already kept to the biome source's
    /// biomes) and the stronghold rings are seeded with 0.
    pub fn for_flat(sets: Vec<usize>) -> Self {
        Self {
            starts: Mutex::default(),
            rings: RingCache::with_seed(0),
            possible_sets: OnceLock::from(sets),
        }
    }

    /// The placement state over `env` and this cache's rings.
    pub const fn placement<'s>(&'s self, env: StructureEnv<'s>) -> PlacementState<'s> {
        PlacementState::new(env, &self.rings)
    }

    /// The stronghold ring cache.
    pub const fn rings(&self) -> &RingCache {
        &self.rings
    }

    /// Uses ring positions prefetched in the background ([`super::rings::prefetch_rings`])
    /// instead of computing them on first use. Call it before generating anything.
    pub fn install_prefetched_rings(&mut self, prefetched: PrefetchedRings) {
        self.rings.install_prefetched(prefetched);
    }

    /// Keeps the ring positions of the noise generator with settings `settings_id` in
    /// `store` ([`super::rings::RingCache::remember_in`]). Call it before generating
    /// anything.
    pub fn remember_rings(&mut self, store: Arc<dyn RingStore>, settings_id: &str) {
        self.rings.remember_in(store, settings_id);
    }

    /// `possibleStructureSets`: indices of the sets with a structure whose biomes the biome
    /// source can produce, in registry order.
    pub fn possible_sets(&self, env: &StructureEnv<'_>) -> &[usize] {
        self.possible_sets.get_or_init(|| possible_sets(env))
    }

    /// The valid starts of start chunk `chunk`, computing them on first use.
    pub fn starts(&self, env: &StructureEnv<'_>, chunk: ChunkPos) -> Arc<ChunkStarts> {
        let cell = match self.starts.lock() {
            Ok(mut map) => {
                // Fast path: the starts are already computed, clone only the inner Arc (the
                // outer cell Arc is the map's and needs no reference count change).
                if let Some(cell) = map.chunks.get(&chunk)
                    && let Some(starts) = cell.get()
                {
                    return Arc::clone(starts);
                }
                Arc::clone(map.chunks.entry(chunk).or_default())
            }
            Err(_) => Arc::new(OnceLock::new()),
        };
        let mut computed = false;
        let starts = Arc::clone(cell.get_or_init(|| {
            computed = true;
            let placement = self.placement(*env);
            let starts = create_starts(&placement, self.possible_sets(env), chunk);
            let (structures, starts): (Vec<_>, Vec<_>) = starts
                .into_iter()
                .map(|start| {
                    let index = start.structure.as_ref().map_or(usize::MAX, |s| s.index);
                    (index, Arc::new(Mutex::new(start)))
                })
                .unzip();
            Arc::new(ChunkStarts {
                chunk,
                starts,
                structures,
            })
        }));
        if computed
            && starts.is_empty()
            && let Ok(mut map) = self.starts.lock()
        {
            map.empty.push_back(chunk);
            while map.empty.len() > EMPTY_CHUNKS_KEPT {
                if let Some(oldest) = map.empty.pop_front() {
                    map.chunks.remove(&oldest);
                }
            }
        }
        starts
    }

    /// The starts of `chunk` if they were computed and are still cached.
    pub fn get(&self, chunk: ChunkPos) -> Option<Arc<ChunkStarts>> {
        let cell = self.starts.lock().ok()?.chunks.get(&chunk).cloned()?;
        cell.get().cloned()
    }

    /// The start of structure `structure` (registry index) at start chunk `chunk`, if valid
    /// (`getStartForStructure` on the start chunk).
    pub fn start(
        &self,
        env: &StructureEnv<'_>,
        chunk: ChunkPos,
        structure: usize,
    ) -> Option<SharedStart> {
        self.starts(env, chunk).get(structure).cloned()
    }

    /// `createReferences` for `chunk`: every valid start within ±[`REFERENCE_RANGE`] chunks
    /// whose box intersects the chunk's column.
    pub fn references(&self, env: &StructureEnv<'_>, chunk: ChunkPos) -> ChunkReferences {
        let min_x = chunk.x * 16;
        let min_z = chunk.z * 16;
        let mut by_structure: Vec<(Arc<Structure>, Vec<i64>)> = Vec::new();
        for source_x in chunk.x - REFERENCE_RANGE..=chunk.x + REFERENCE_RANGE {
            for source_z in chunk.z - REFERENCE_RANGE..=chunk.z + REFERENCE_RANGE {
                let source = ChunkPos::new(source_x, source_z);
                let starts = self.starts(env, source);
                for shared in &starts.starts {
                    let Ok(start) = shared.lock() else {
                        continue;
                    };
                    let (Some(structure), Some(bbox)) = (start.structure.as_ref(), start.bbox())
                    else {
                        continue;
                    };
                    if !start.is_valid()
                        || !bbox.intersects_xz(min_x, min_z, min_x + 15, min_z + 15)
                    {
                        continue;
                    }
                    let key = pack_chunk(source);
                    match by_structure
                        .iter_mut()
                        .find(|(known, _)| known.index == structure.index)
                    {
                        Some((_, keys)) => {
                            if !keys.contains(&key) {
                                keys.push(key);
                            }
                        }
                        None => by_structure.push((Arc::clone(structure), vec![key])),
                    }
                }
            }
        }
        by_structure.sort_by_key(|(structure, _)| structure.index);
        ChunkReferences {
            structures: by_structure
                .into_iter()
                .map(|(structure, keys)| StructureReferences {
                    structure,
                    chunks: long_open_hash_set_order(&keys)
                        .into_iter()
                        .map(unpack_chunk)
                        .collect(),
                })
                .collect(),
        }
    }

    /// The number of chunks whose starts are cached.
    pub fn len(&self) -> usize {
        self.starts.lock().map_or(0, |map| map.chunks.len())
    }

    /// Whether the cache holds no chunk.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// `ChunkGeneratorStructureState.createForNormal`'s filter: the sets with at least one
/// structure whose biomes the biome source can produce, in registry order.
pub fn possible_sets(env: &StructureEnv<'_>) -> Vec<usize> {
    let possible = env.biomes.possible_biomes();
    env.registry
        .sets()
        .iter()
        .filter(|set| set_has_biomes(set, &possible))
        .map(|set| set.index)
        .collect()
}

/// `hasBiomesForStructureSet`: whether a structure of `set` may start in one of `possible`.
pub fn set_has_biomes(set: &StructureSet, possible: &[u32]) -> bool {
    set.structures.iter().any(|entry| {
        entry
            .structure
            .biomes
            .ids()
            .iter()
            .any(|biome| possible.contains(biome))
    })
}

/// `createStructures` for `chunk`: walks the possible sets in registry order and returns the
/// valid starts, in walk order. A set is skipped when the chunk already has a valid start of
/// one of its structures, or when its placement does not pick the chunk.
pub fn create_starts(
    placement: &PlacementState<'_>,
    possible_sets: &[usize],
    chunk: ChunkPos,
) -> Vec<StructureStart> {
    let env = placement.env;
    let mut starts: Vec<StructureStart> = Vec::new();
    for &set_index in possible_sets {
        let Some(set) = env.registry.sets().get(set_index) else {
            continue;
        };
        let already_started = set.structures.iter().any(|entry| {
            starts.iter().any(|start| {
                start
                    .structure
                    .as_ref()
                    .is_some_and(|s| s.index == entry.structure.index)
            })
        });
        if already_started || !placement.is_structure_chunk(set, chunk.x, chunk.z) {
            continue;
        }
        if let Some(start) = generate_set(&env, set, chunk) {
            starts.push(start);
        }
    }
    starts
}

/// The start a set generates in a chunk its placement picked: the single structure directly,
/// or a weighted draw (a legacy random seeded with `setLargeFeatureSeed(seed, x, z)`) that
/// removes each option whose start is invalid and draws again until one is valid.
pub fn generate_set(
    env: &StructureEnv<'_>,
    set: &StructureSet,
    chunk: ChunkPos,
) -> Option<StructureStart> {
    if let [only] = set.structures.as_slice() {
        return try_generate(env, only, chunk);
    }
    let mut options: Vec<&StructureSelection> = set.structures.iter().collect();
    let mut random = large_feature_random(env.seed, chunk);
    let mut total: i32 = options.iter().map(|option| option.weight).sum();
    while !options.is_empty() {
        let mut choice = random.next_int_bounded(total);
        let mut index = 0;
        for option in &options {
            choice -= option.weight;
            if choice < 0 {
                break;
            }
            index += 1;
        }
        let index = index.min(options.len() - 1);
        let selected = options[index];
        if let Some(start) = try_generate(env, selected, chunk) {
            return Some(start);
        }
        options.remove(index);
        total -= selected.weight;
    }
    None
}

/// `tryGenerateStructure`: the structure's start (generation point, biome check at it,
/// pieces) if valid. A fresh start has no references.
fn try_generate(
    env: &StructureEnv<'_>,
    selected: &StructureSelection,
    chunk: ChunkPos,
) -> Option<StructureStart> {
    let start = selected.structure.generate(env, chunk, 0);
    start.is_valid().then_some(start)
}

/// `ChunkPos.pack`.
pub fn pack_chunk(chunk: ChunkPos) -> i64 {
    (i64::from(chunk.x) & 0xFFFF_FFFF) | ((i64::from(chunk.z) & 0xFFFF_FFFF) << 32)
}

/// The inverse of [`pack_chunk`].
#[allow(
    clippy::cast_possible_truncation,
    reason = "the halves of a packed position"
)]
pub const fn unpack_chunk(packed: i64) -> ChunkPos {
    ChunkPos::new(packed as i32, (packed >> 32) as i32)
}

/// fastutil's `HashCommon.mix(long)`.
const fn mix(value: i64) -> i64 {
    let hash = value.wrapping_mul(0x9E37_79B9_7F4A_7C15_u64.cast_signed());
    let hash = hash ^ ((hash.cast_unsigned() >> 32).cast_signed());
    hash ^ ((hash.cast_unsigned() >> 16).cast_signed())
}

/// The home slot of `key` in a table with `mask`: `(int) mix(key) & mask`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's (int) cast, then the mask"
)]
const fn slot(key: i64, mask: usize) -> usize {
    ((mix(key) as i32).cast_unsigned() as usize) & mask
}

/// fastutil's `HashCommon.arraySize(expected, 0.75f)`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "fastutil's float arithmetic on small sizes"
)]
fn array_size(expected: usize) -> usize {
    let needed = (expected as f32 / 0.75f32).ceil() as usize;
    needed.next_power_of_two().max(2)
}

/// fastutil's `HashCommon.maxFill(n, 0.75f)`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "fastutil's float arithmetic on small sizes"
)]
fn max_fill(size: usize) -> usize {
    ((size as f32 * 0.75f32).ceil() as usize).min(size - 1)
}

/// The iteration order of a fastutil `LongOpenHashSet` (default capacity) after adding
/// `inserted` in order: the zero key first, then the table from the last slot down. Linear
/// probing and rehashes follow fastutil, so the order matches for any insertion sequence.
pub fn long_open_hash_set_order(inserted: &[i64]) -> Vec<i64> {
    let mut n = array_size(16);
    let mut table = vec![0i64; n];
    let mut fill = max_fill(n);
    let mut contains_zero = false;
    let mut size = 0usize;
    let place = |table: &mut [i64], n: usize, key: i64| {
        let mask = n - 1;
        let mut pos = slot(key, mask);
        while table[pos] != 0 {
            if table[pos] == key {
                return false;
            }
            pos = (pos + 1) & mask;
        }
        table[pos] = key;
        true
    };
    for &key in inserted {
        if key == 0 {
            if contains_zero {
                continue;
            }
            contains_zero = true;
        } else if !place(&mut table, n, key) {
            continue;
        }
        let before = size;
        size += 1;
        if before >= fill {
            // `rehash`: reinsert from the last slot down into the bigger table.
            let new_n = array_size(size + 1);
            let mut new_table = vec![0i64; new_n];
            for &old in table.iter().rev() {
                if old != 0 {
                    place(&mut new_table, new_n, old);
                }
            }
            table = new_table;
            n = new_n;
            fill = max_fill(n);
        }
    }
    let mut order = Vec::with_capacity(size);
    if contains_zero {
        order.push(0);
    }
    order.extend(table.iter().rev().copied().filter(|&key| key != 0));
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::bbox::BoundingBox;
    use crate::structure::types::{
        BiomeSet, GenerationContext, GenerationStep, GenerationStub, Piece, PieceHeader,
        PlacementCommon, PostProcessContext, SpreadType, StructureGenerator, StructurePlacement,
        StructureType, TerrainAdaptation,
    };
    use plank_types::BlockPos;

    #[derive(Debug)]
    struct BoxPiece(PieceHeader);

    impl Piece for BoxPiece {
        fn header(&self) -> &PieceHeader {
            &self.0
        }
        fn header_mut(&mut self) -> &mut PieceHeader {
            &mut self.0
        }
        fn post_process(&mut self, _context: &mut PostProcessContext<'_, '_>) {}
        fn save(&self, _tag: &mut plank_nbt::Compound) {}
    }

    /// Always valid (one 40×40 piece at the chunk corner) or never valid.
    #[derive(Debug)]
    struct Fixed(bool);

    impl StructureGenerator for Fixed {
        fn find_generation_point<'s>(
            &'s self,
            context: &mut GenerationContext<'_>,
        ) -> Option<GenerationStub<'s>> {
            if !self.0 {
                return None;
            }
            let x = context.chunk.x * 16;
            let z = context.chunk.z * 16;
            Some(GenerationStub {
                position: BlockPos::new(x, 64, z),
                generator: Box::new(move |builder, _| {
                    builder.add(Box::new(BoxPiece(PieceHeader::new(
                        "test",
                        0,
                        BoundingBox::new(x, 60, z, x + 39, 70, z + 39),
                    ))));
                }),
            })
        }
    }

    fn structure(index: usize, valid: bool) -> Arc<Structure> {
        Arc::new(Structure {
            id: format!("test:{index}"),
            index,
            kind: StructureType::Jigsaw,
            biomes: BiomeSet::new((0..256).collect()),
            step: GenerationStep::SurfaceStructures,
            terrain_adaptation: TerrainAdaptation::None,
            config: serde_json::Value::Null,
            generator: Some(Arc::new(Fixed(valid))),
        })
    }

    fn set(entries: &[(usize, bool, i32)]) -> StructureSet {
        StructureSet {
            id: "test:set".to_owned(),
            index: 0,
            structures: entries
                .iter()
                .map(|&(index, valid, weight)| StructureSelection {
                    structure: structure(index, valid),
                    weight,
                })
                .collect(),
            placement: StructurePlacement::RandomSpread {
                common: PlacementCommon {
                    locate_offset: (0, 0, 0),
                    frequency_reduction: crate::structure::types::FrequencyReduction::Default,
                    frequency: 1.0,
                    salt: 0,
                    exclusion_zone: None,
                },
                spacing: 1,
                separation: 0,
                spread_type: SpreadType::Linear,
            },
        }
    }

    #[test]
    fn weighted_selection_follows_the_large_feature_draw() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = crate::pipeline::OverworldGenerator::new(5).unwrap();
        let env = generator.structure_env();
        let entries = [(0, true, 2), (1, true, 3), (2, true, 1)];
        let set = set(&entries);
        for x in 0..8 {
            let chunk = ChunkPos::new(x, -x);
            let mut random = large_feature_random(5, chunk);
            let mut choice = random.next_int_bounded(6);
            let mut expected = 0;
            for (index, _, weight) in entries {
                choice -= weight;
                if choice < 0 {
                    expected = index;
                    break;
                }
            }
            let start = generate_set(&env, &set, chunk).unwrap();
            assert_eq!(start.structure.unwrap().index, expected, "{chunk:?}");
        }
    }

    #[test]
    fn weighted_selection_drops_invalid_options() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = crate::pipeline::OverworldGenerator::new(5).unwrap();
        let env = generator.structure_env();
        let set = set(&[(0, false, 5), (1, false, 1), (2, true, 1), (3, false, 9)]);
        for x in 0..8 {
            let start = generate_set(&env, &set, ChunkPos::new(x, 3)).unwrap();
            assert_eq!(start.structure.unwrap().index, 2);
        }
        let none = self::set(&[(0, false, 1), (1, false, 1)]);
        assert!(generate_set(&env, &none, ChunkPos::new(0, 0)).is_none());
    }

    #[test]
    fn packs_chunks_like_vanilla() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let chunk = ChunkPos::new(-3, 7);
        assert_eq!(pack_chunk(chunk), (7i64 << 32) | 0xFFFF_FFFD);
        assert_eq!(unpack_chunk(pack_chunk(chunk)), chunk);
        assert_eq!(
            unpack_chunk(pack_chunk(ChunkPos::new(5, -9))),
            ChunkPos::new(5, -9)
        );
    }

    #[test]
    fn hash_set_order_puts_zero_first_and_walks_slots_down() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let keys = [5i64, 0, pack_chunk(ChunkPos::new(-1, -1)), 77];
        let order = long_open_hash_set_order(&keys);
        assert_eq!(order[0], 0);
        assert_eq!(order.len(), 4);
        let slots: Vec<usize> = order[1..].iter().map(|&key| slot(key, 31)).collect();
        assert!(slots.windows(2).all(|pair| pair[0] >= pair[1]), "{slots:?}");
    }

    #[test]
    fn hash_set_order_survives_rehash() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let keys: Vec<i64> = (1..=100).map(|i| i * 7919).collect();
        let order = long_open_hash_set_order(&keys);
        assert_eq!(order.len(), 100);
        let mut sorted = order.clone();
        sorted.sort_unstable();
        let mut expected = keys.clone();
        expected.sort_unstable();
        assert_eq!(sorted, expected);
        // After growing to 256 slots, the order walks the final table down.
        let slots: Vec<usize> = order.iter().map(|&key| slot(key, 255)).collect();
        // Linear probing can push a key past its home slot, so only check the overall trend.
        assert!(slots.first() > slots.last());
    }
}
