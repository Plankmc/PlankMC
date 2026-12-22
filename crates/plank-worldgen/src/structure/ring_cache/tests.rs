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
