//! Stored stronghold ring positions: what a world setup found once, read again at its next
//! start so that the biome searches of [`super::rings`] do not run again.
//!
//! This module holds the key and the file format. It does no file access: the composition
//! root hands a [`RingStore`] to the generator. Everything doubtful reads as "no stored
//! positions", and the search runs as if there were no store.
//!
//! # File
//!
//! Little endian: the magic `PLNKRING`, the format number (`u32`), the number of entries
//! (`u32`, at most [`MAX_ENTRIES`]), each entry as its key (`u64`), the number of positions
//! (`u32`) and the positions (`i32` x, `i32` z, in generation order), and a checksum (`u64`)
//! of all the bytes before it. Entries are newest first; writing one more than the maximum
//! drops the oldest.
//!
//! # Key
//!
//! A hash of everything the positions of one set depend on ([`KeyInputs`]). Positions are
//! only ever read back under the same key.

use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use plank_types::ChunkPos;

use super::StructureEnv;
use super::types::StructurePlacement;
use crate::biome::BiomeSource;

/// The number of the file layout and of the way the key is built. Changing either one
/// changes this number.
pub const FILE_FORMAT: u32 = 1;

/// The most world setups the file keeps: worlds sharing a cache folder share the file, and it
/// must not grow without limit.
pub const MAX_ENTRIES: usize = 8;

/// The most positions of one entry. Vanilla's stronghold set has 128.
const MAX_POSITIONS: usize = 4096;

/// The largest file this format can produce; a longer one is not ours.
pub const MAX_FILE_LEN: usize = 24 + MAX_ENTRIES * (12 + MAX_POSITIONS * 8);

const MAGIC: &[u8; 8] = b"PLNKRING";

/// The hash of the sources the search runs (`build.rs`).
const BUILD: &str = env!("PLANK_RING_SOURCE_HASH");

/// Where the stored positions live. The implementation does the file access; nothing it
/// does may fail a caller.
pub trait RingStore: fmt::Debug + Send + Sync {
    /// The stored bytes, at most `max_len + 1` of them; `None` when there are none or they
    /// cannot be read.
    fn read(&self, max_len: usize) -> Option<Vec<u8>>;

    /// Replaces the stored bytes, all of them or none.
    fn write(&self, bytes: &[u8]);

    /// The stored bytes were not a ring file of this format; they are ignored.
    fn damaged(&self) {}
}

/// One stored set of positions.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    key: u64,
    positions: Vec<ChunkPos>,
}

fn checksum(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn encode(entries: &[Entry]) -> Vec<u8> {
    let mut bytes = MAGIC.to_vec();
    let mut put = |value: &[u8]| bytes.extend_from_slice(value);
    put(&FILE_FORMAT.to_le_bytes());
    put(&u32::try_from(entries.len()).unwrap_or(0).to_le_bytes());
    for entry in entries {
        put(&entry.key.to_le_bytes());
        put(&u32::try_from(entry.positions.len())
            .unwrap_or(0)
            .to_le_bytes());
        for pos in &entry.positions {
            put(&pos.x.to_le_bytes());
            put(&pos.z.to_le_bytes());
        }
    }
    let sum = checksum(&bytes);
    bytes.extend_from_slice(&sum.to_le_bytes());
    bytes
}

/// Takes the next `N` bytes of `rest`.
fn take<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
    let (head, tail) = rest.split_first_chunk::<N>()?;
    *rest = tail;
    Some(*head)
}

/// The entries of a ring file, or `None` when `bytes` are not exactly one.
fn decode(bytes: &[u8]) -> Option<Vec<Entry>> {
    if bytes.len() > MAX_FILE_LEN {
        return None;
    }
    let (body, sum) = bytes.split_last_chunk::<8>()?;
    if checksum(body) != u64::from_le_bytes(*sum) {
        return None;
    }
    let mut rest = body;
    if &take::<8>(&mut rest)? != MAGIC || u32::from_le_bytes(take(&mut rest)?) != FILE_FORMAT {
        return None;
    }
    let count = usize::try_from(u32::from_le_bytes(take(&mut rest)?)).ok()?;
    if count > MAX_ENTRIES {
        return None;
    }
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let key = u64::from_le_bytes(take(&mut rest)?);
        let len = usize::try_from(u32::from_le_bytes(take(&mut rest)?)).ok()?;
        if len > MAX_POSITIONS {
            return None;
        }
        let mut positions = Vec::with_capacity(len);
        for _ in 0..len {
            let x = i32::from_le_bytes(take(&mut rest)?);
            let z = i32::from_le_bytes(take(&mut rest)?);
            positions.push(ChunkPos::new(x, z));
        }
        entries.push(Entry { key, positions });
    }
    rest.is_empty().then_some(entries)
}

/// What one concentric set contributes to the key: its placement rule and the biomes that
/// make it placeable.
#[derive(Debug, Clone, Hash)]
struct SetRules<'a> {
    id: &'a str,
    index: usize,
    distance: i32,
    spread: i32,
    count: i32,
    preferred_biomes: Vec<u32>,
    structure_biomes: Vec<Vec<u32>>,
}

/// Everything the positions of one set depend on.
#[derive(Debug, Clone)]
struct KeyInputs<'a> {
    /// The layout of the file and of this key.
    format: u32,
    /// A release may change the search.
    plank_version: &'a str,
    /// The game version selects the biome distance rule and the data tables.
    game_version: &'a str,
    /// The search code of this build, for builds whose version number stays the same. The
    /// data it reads is in the key by value.
    build: &'a str,
    /// The seed of the ring random and of the noise router.
    rings_seed: i64,
    /// Names the noise settings (normal, large biomes and amplified worlds differ here).
    settings_id: &'a str,
    /// The text of those settings, and of the density functions and noises they are
    /// compiled from: the climate the searches sample.
    settings: Option<&'a str>,
    density_functions: &'a [(&'a str, &'a str)],
    noises: &'a [(&'a str, &'a str)],
    /// The biome at every climate, not only the biomes there are.
    biomes: &'a BiomeSource,
    /// The rules of every concentric set.
    sets: Vec<SetRules<'a>>,
    /// The set whose positions these are.
    set_index: usize,
}

impl KeyInputs<'_> {
    fn digest(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        let state = &mut hasher;
        self.format.hash(state);
        self.plank_version.hash(state);
        self.game_version.hash(state);
        self.build.hash(state);
        self.rings_seed.hash(state);
        self.settings_id.hash(state);
        self.settings.hash(state);
        self.density_functions.hash(state);
        self.noises.hash(state);
        match self.biomes {
            BiomeSource::MultiNoise(source) => {
                0u8.hash(state);
                source.parameters().values().hash(state);
            }
            BiomeSource::Fixed(biome) => {
                1u8.hash(state);
                biome.hash(state);
            }
            BiomeSource::TheEnd(source) => {
                2u8.hash(state);
                source.possible_biomes().hash(state);
            }
        }
        self.sets.hash(state);
        self.set_index.hash(state);
        hasher.finish()
    }
}

/// The store of one noise generator.
#[derive(Debug)]
pub(crate) struct RingMemory {
    store: Arc<dyn RingStore>,
    settings_id: String,
}

impl RingMemory {
    pub(crate) fn new(store: Arc<dyn RingStore>, settings_id: String) -> Self {
        Self { store, settings_id }
    }

    /// The key of set `set_index` of `env` with ring seed `rings_seed`.
    pub(crate) fn key(&self, env: &StructureEnv<'_>, rings_seed: i64, set_index: usize) -> u64 {
        self.inputs(env, rings_seed, set_index).digest()
    }

    fn inputs<'a>(
        &'a self,
        env: &StructureEnv<'a>,
        rings_seed: i64,
        set_index: usize,
    ) -> KeyInputs<'a> {
        let tables = plank_data::worldgen::current_tables();
        let sets = env
            .registry
            .sets()
            .iter()
            .filter_map(|set| match &set.placement {
                StructurePlacement::ConcentricRings {
                    distance,
                    spread,
                    count,
                    preferred_biomes,
                    ..
                } => Some(SetRules {
                    id: &set.id,
                    index: set.index,
                    distance: *distance,
                    spread: *spread,
                    count: *count,
                    preferred_biomes: preferred_biomes.ids().to_vec(),
                    structure_biomes: set
                        .structures
                        .iter()
                        .map(|entry| entry.structure.biomes.ids().to_vec())
                        .collect(),
                }),
                StructurePlacement::RandomSpread { .. } => None,
            })
            .collect();
        KeyInputs {
            format: FILE_FORMAT,
            plank_version: env!("CARGO_PKG_VERSION"),
            game_version: plank_data::game_data::current().family(),
            build: BUILD,
            rings_seed,
            settings_id: &self.settings_id,
            settings: plank_data::worldgen::noise_settings(&self.settings_id),
            density_functions: tables.density_functions,
            noises: tables.noises,
            biomes: env.biomes,
            sets,
            set_index,
        }
    }

    fn entries(&self) -> Vec<Entry> {
        let Some(bytes) = self.store.read(MAX_FILE_LEN) else {
            return Vec::new();
        };
        decode(&bytes).unwrap_or_else(|| {
            self.store.damaged();
            Vec::new()
        })
    }

    /// The stored positions under `key`, when there are `count` of them.
    pub(crate) fn lookup(&self, key: u64, count: i32) -> Option<Vec<ChunkPos>> {
        let count = usize::try_from(count).ok()?;
        self.entries()
            .into_iter()
            .find(|entry| entry.key == key && entry.positions.len() == count)
            .map(|entry| entry.positions)
    }

    /// Stores `positions` under `key`, keeping the newest entries of other keys. Two writers
    /// at once: the later one wins, and the other setup searches once more.
    pub(crate) fn remember(&self, key: u64, positions: &[ChunkPos]) {
        if positions.len() > MAX_POSITIONS {
            return;
        }
        let mut entries = self.entries();
        if entries
            .iter()
            .any(|entry| entry.key == key && entry.positions == positions)
        {
            return;
        }
        entries.retain(|entry| entry.key != key);
        entries.insert(
            0,
            Entry {
                key,
                positions: positions.to_vec(),
            },
        );
        entries.truncate(MAX_ENTRIES);
        self.store.write(&encode(&entries));
    }
}

#[cfg(test)]
pub(crate) mod tests;
