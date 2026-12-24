//! The key and the file of the stored ring positions. The generators' side (stored against
//! searched positions) is in `super::super::rings`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// A [`RingStore`] in memory.
#[derive(Debug, Default)]
pub(crate) struct MemoryStore {
    pub(crate) bytes: Mutex<Option<Vec<u8>>>,
    pub(crate) writes: AtomicUsize,
    pub(crate) damaged: AtomicUsize,
}

impl MemoryStore {
    pub(crate) fn bytes(&self) -> Option<Vec<u8>> {
        self.bytes.lock().unwrap().clone()
    }

    pub(crate) fn set(&self, bytes: Vec<u8>) {
        *self.bytes.lock().unwrap() = Some(bytes);
    }
}

impl RingStore for MemoryStore {
    fn read(&self, max_len: usize) -> Option<Vec<u8>> {
        self.bytes().map(|mut bytes| {
            bytes.truncate(max_len + 1);
            bytes
        })
    }

    fn write(&self, bytes: &[u8]) {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.set(bytes.to_vec());
    }

    fn damaged(&self) {
        self.damaged.fetch_add(1, Ordering::SeqCst);
    }
}

/// One change of one part of a key.
type Change = &'static dyn Fn(&mut KeyInputs<'_>);

fn entry(key: u64, len: i32) -> Entry {
    Entry {
        key,
        positions: (0..len).map(|i| ChunkPos::new(i, -i - 1)).collect(),
    }
}

#[test]
fn file_round_trips() {
    for entries in [vec![], vec![entry(1, 128)], vec![entry(1, 3), entry(2, 0)]] {
        assert_eq!(decode(&encode(&entries)), Some(entries));
    }
}

#[test]
fn damaged_truncated_empty_and_foreign_files_are_rejected() {
    let bytes = encode(&[entry(7, 128), entry(8, 2)]);
    for len in 0..bytes.len() {
        assert_eq!(decode(&bytes[..len]), None, "truncated to {len}");
    }
    for at in 0..bytes.len() {
        let mut damaged = bytes.clone();
        damaged[at] ^= 0x10;
        assert_eq!(decode(&damaged), None, "flipped at {at}");
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert_eq!(decode(&longer), None);
    assert_eq!(decode(b"{\"not\": \"a ring file\"}"), None);
    assert_eq!(decode(&vec![0; MAX_FILE_LEN + 1]), None);
}

/// A file with a right checksum and wrong contents is rejected too.
#[test]
fn well_summed_wrong_contents_are_rejected() {
    let sealed = |body: &[u8]| {
        let mut bytes = body.to_vec();
        bytes.extend_from_slice(&checksum(body).to_le_bytes());
        bytes
    };
    let body = |magic: &[u8], format: u32, count: u32, rest: &[u8]| {
        [magic, &format.to_le_bytes(), &count.to_le_bytes(), rest].concat()
    };
    assert_eq!(
        decode(&sealed(&body(MAGIC, FILE_FORMAT, 0, &[]))),
        Some(vec![])
    );
    let huge = [1u64.to_le_bytes().as_slice(), &u32::MAX.to_le_bytes()].concat();
    for wrong in [
        body(b"PLNKRINK", FILE_FORMAT, 0, &[]),
        body(MAGIC, FILE_FORMAT + 1, 0, &[]),
        body(MAGIC, FILE_FORMAT, u32::MAX, &[]),
        body(MAGIC, FILE_FORMAT, 1, &[]),
        body(MAGIC, FILE_FORMAT, 1, &huge),
        body(MAGIC, FILE_FORMAT, 0, &[0]),
    ] {
        assert_eq!(decode(&sealed(&wrong)), None, "{wrong:?}");
    }
}

fn memory() -> (std::sync::Arc<MemoryStore>, RingMemory) {
    let store = std::sync::Arc::new(MemoryStore::default());
    let memory = RingMemory::new(store.clone(), "minecraft:overworld".to_owned());
    (store, memory)
}

#[test]
fn the_file_keeps_the_newest_entries_only() {
    let (store, memory) = memory();
    let count = u64::try_from(MAX_ENTRIES).unwrap() + 3;
    for key in 0..count {
        memory.remember(key, &entry(key, 128).positions);
    }
    let entries = decode(&store.bytes().unwrap()).unwrap();
    let keys: Vec<u64> = entries.iter().map(|entry| entry.key).collect();
    assert_eq!(keys, (3..count).rev().collect::<Vec<_>>());
    assert_eq!(memory.lookup(0, 128), None);
    assert_eq!(memory.lookup(3, 128), Some(entry(3, 128).positions));
    assert_eq!(memory.lookup(3, 127), None, "another count");
}

#[test]
fn storing_what_is_stored_writes_nothing() {
    let (store, memory) = memory();
    memory.remember(1, &entry(1, 4).positions);
    memory.remember(1, &entry(1, 4).positions);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
}

#[test]
fn a_damaged_file_is_replaced() {
    let (store, memory) = memory();
    store.set(b"rubbish".to_vec());
    assert_eq!(memory.lookup(1, 4), None);
    assert_eq!(store.damaged.load(Ordering::SeqCst), 1);
    memory.remember(1, &entry(1, 4).positions);
    assert_eq!(memory.lookup(1, 4), Some(entry(1, 4).positions));
}

#[test]
fn every_part_of_the_key_counts() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let overworld = BiomeSource::multi_noise("minecraft:overworld").unwrap();
    let base = KeyInputs {
        format: FILE_FORMAT,
        plank_version: "1.0.0",
        game_version: "26.3",
        build: "a",
        rings_seed: 1,
        settings_id: "minecraft:overworld",
        settings: Some("{}"),
        density_functions: &[("a", "1")],
        noises: &[("b", "2")],
        biomes: &overworld,
        sets: vec![SetRules {
            id: "minecraft:strongholds",
            index: 1,
            distance: 32,
            spread: 3,
            count: 128,
            preferred_biomes: vec![1, 2],
            structure_biomes: vec![vec![3]],
        }],
        set_index: 1,
    };
    assert_eq!(base.digest(), base.clone().digest(), "stable");

    // The same biomes, with one climate point moved to another of them.
    let BiomeSource::MultiNoise(source) = &overworld else {
        unreachable!("multi noise");
    };
    let mut values = source.parameters().values().to_vec();
    let other = values
        .iter()
        .map(|(_, biome)| *biome)
        .find(|biome| *biome != values[0].1)
        .unwrap();
    values[0].1 = other;
    let moved = BiomeSource::MultiNoise(crate::biome::MultiNoiseBiomeSource::of(values).unwrap());
    let fixed = BiomeSource::fixed("minecraft:plains").unwrap();
    let nether = BiomeSource::multi_noise("minecraft:nether").unwrap();
    let end = BiomeSource::the_end().unwrap();

    let changes: [(&str, Change); 14] = [
        ("format", &|k| k.format += 1),
        ("plank version", &|k| k.plank_version = "1.0.1"),
        ("game version", &|k| k.game_version = "26.4"),
        ("build", &|k| k.build = "b"),
        ("seed", &|k| k.rings_seed = 2),
        ("settings id", &|k| k.settings_id = "minecraft:amplified"),
        ("settings", &|k| k.settings = Some("[]")),
        ("density functions", &|k| {
            k.density_functions = &[("a", "3")];
        }),
        ("noises", &|k| k.noises = &[("b", "3")]),
        ("distance", &|k| k.sets[0].distance += 1),
        ("spread", &|k| k.sets[0].spread += 1),
        ("count", &|k| k.sets[0].count += 1),
        ("preferred biomes", &|k| k.sets[0].preferred_biomes.push(4)),
        ("structure biomes", &|k| {
            k.sets[0].structure_biomes[0].push(4);
        }),
    ];
    for (what, change) in changes {
        let mut inputs = base.clone();
        change(&mut inputs);
        assert_ne!(inputs.digest(), base.digest(), "{what}");
    }
    for (what, biomes) in [
        ("one climate point", &moved),
        ("fixed biome", &fixed),
        ("nether preset", &nether),
        ("the end", &end),
    ] {
        let mut inputs = base.clone();
        inputs.biomes = biomes;
        assert_ne!(inputs.digest(), base.digest(), "{what}");
    }
    let mut other_set = base.clone();
    other_set.set_index = 2;
    assert_ne!(other_set.digest(), base.digest(), "set index");
}

/// What the store's owner puts into a key: the running game version, this build and this
/// Plank version, under each game version.
#[test]
fn a_key_is_filled_with_the_versions_and_the_build() {
    use crate::pipeline::{GeneratorSpec, NoiseChunkGenerator};
    use plank_data::GameVersion;
    plank_mojang::testing::install_templates().expect("official server jar");
    let (_, memory) = memory();
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || {
            let generator =
                NoiseChunkGenerator::new(1, GeneratorSpec::overworld().unwrap()).unwrap();
            let env = generator.structure_env();
            let inputs = memory.inputs(&env, 5, 7);
            assert_eq!(inputs.format, FILE_FORMAT);
            assert_eq!(inputs.plank_version, env!("CARGO_PKG_VERSION"));
            assert_eq!(inputs.game_version, version.family());
            assert_eq!(inputs.build, env!("PLANK_RING_SOURCE_HASH"));
            assert_eq!(inputs.build.len(), 16);
            assert_eq!((inputs.rings_seed, inputs.set_index), (5, 7));
            assert_eq!(memory.key(&env, 5, 7), inputs.digest());
        });
    }
}

/// The table with the text of one entry changed.
fn changed(table: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    let mut changed = table.to_vec();
    let last = changed.len() - 1;
    changed[last].1 = "0.5";
    assert_ne!(changed, table);
    changed
}

/// The worldgen tables are read from the server jar at start-up, so no hash of the sources
/// covers them: the key holds their text, and a changed installed table is another key.
#[test]
fn a_changed_installed_table_gives_another_key() {
    use crate::pipeline::{GeneratorSpec, NoiseChunkGenerator};
    plank_mojang::testing::install_templates().expect("official server jar");
    let (_, memory) = memory();
    let generator = NoiseChunkGenerator::new(1, GeneratorSpec::overworld().unwrap()).unwrap();
    let env = generator.structure_env();
    let inputs = memory.inputs(&env, 5, 7);
    let tables = plank_data::worldgen::current_tables();
    assert_eq!(inputs.density_functions, tables.density_functions);
    assert_eq!(inputs.noises, tables.noises);
    assert_eq!(
        inputs.settings,
        plank_data::worldgen::noise_settings("minecraft:overworld")
    );
    assert!(!inputs.density_functions.is_empty() && !inputs.noises.is_empty());
    let set = &inputs.sets[0];
    assert!(!set.preferred_biomes.is_empty() && !set.structure_biomes[0].is_empty());

    let density_functions = changed(tables.density_functions);
    let noises = changed(tables.noises);
    let mut other = inputs.clone();
    other.density_functions = &density_functions;
    assert_ne!(other.digest(), inputs.digest(), "density functions");
    let mut other = inputs.clone();
    other.noises = &noises;
    assert_ne!(other.digest(), inputs.digest(), "noises");
    let settings = inputs.settings.unwrap().replacen('"', "'", 1);
    let mut other = inputs.clone();
    other.settings = Some(&settings);
    assert_ne!(other.digest(), inputs.digest(), "noise settings");
}

include!(concat!(env!("CARGO_MANIFEST_DIR"), "/build_sources.rs"));

/// The files the searches run through, in this crate.
const SEARCH_CODE: [&str; 8] = [
    "src/biome.rs",
    "src/climate.rs",
    "src/density.rs",
    "src/density/sampler.rs",
    "src/noise.rs",
    "src/random.rs",
    "src/structure/rings.rs",
    "src/structure/ring_cache.rs",
];

/// Crates that code names without the searches running them (chunks and the generator
/// port, to write what is generated; the game jar, in tests only).
const NOT_ON_THE_SEARCH_PATH: [&str; 3] = ["world", "ports", "mojang"];

/// The modules of the path starting `rest`, as far as they are module names.
fn modules(rest: &str) -> Vec<&str> {
    rest.split("::")
        .map(|part| {
            let end = part
                .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
                .unwrap_or(part.len());
            &part[..end]
        })
        .take_while(|part| !part.is_empty())
        .collect()
}

/// Whether the module path `modules` of `plank-<krate>` is fingerprinted.
fn covered(krate: &str, modules: &[&str]) -> bool {
    let whole = format!("../plank-{krate}/src");
    SOURCES.contains(&whole.as_str())
        || (1..=modules.len()).any(|len| {
            let file = format!("{whole}/{}.rs", modules[..len].join("/"));
            SOURCES.contains(&file.as_str())
        })
}

/// A search that starts to use code outside the fingerprinted sources would let a
/// development build read positions of older code.
#[test]
fn the_build_hash_covers_what_the_search_code_names() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let read = |file: &str| std::fs::read_to_string(root.join(file)).expect(file);
    assert!(SOURCES.contains(&"src"), "this crate");
    for source in SOURCES {
        assert!(
            root.join(source).exists(),
            "{source} is listed and not there"
        );
    }
    let mut missing = Vec::new();
    // This crate's search code naming other crates.
    for file in SEARCH_CODE {
        for line in read(file).lines() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            for (at, _) in line.match_indices("plank_") {
                let Some((krate, rest)) = line[at + "plank_".len()..].split_once("::") else {
                    continue;
                };
                if krate.chars().all(|c| c.is_ascii_lowercase())
                    && !NOT_ON_THE_SEARCH_PATH.contains(&krate)
                    && !covered(krate, &modules(rest))
                {
                    missing.push(format!("{file}: {}", line.trim()));
                }
            }
        }
    }
    // The single files of other crates naming more of their own crate.
    for source in SOURCES
        .iter()
        .filter(|s| s.starts_with("../plank-game/src/"))
    {
        for line in read(source).lines() {
            if line.starts_with("#[cfg(test)]") {
                break;
            }
            if let Some(rest) = line.strip_prefix("use crate::")
                && !covered("game", &modules(rest))
            {
                missing.push(format!("{source}: {line}"));
            }
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}
