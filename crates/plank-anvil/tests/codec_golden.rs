//! Golden tests of the chunk NBT codec against real Paper 26.3 chunks (`tests/fixtures/26.3`).
//!
//! * GP2: every FULL fixture survives `encode(decode(x), x.LastUpdate)` semantically
//!   unchanged (compounds as maps with exact tag types, lists in order, block entities as a set
//!   keyed by position; the comparison policy of `docs/testing.md`).
//! * GP7: Plank's own key order (R20, R21), for a generated chunk and a re-encoded fixture.
//! * GP8: a flat chunk replacing a proto adopts its `structures` and `InhabitedTime`.
//! * GP1 and GP6 at the domain level: the decoded Paper flat chunk equals a classic flat chunk
//!   built like `FlatGenerator::classic()` builds it (sections with palette order and longs,
//!   heightmaps, light states), and light states give Paper's packet masks (R32).
//! * Mutations of the flat chunk for every load rule (R10-R19, R30-R31) and a decode-never-
//!   panics property test over random mutations of every fixture.
//!
//! Records are decoded with the independent helpers of `tests/common` (compression ids 1-3).

// Test helpers outside `#[test]` functions unwrap too: a failure is a test failure.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use plank_anvil::codec::{CodecContext, decode_chunk, encode_chunk};
use plank_data::blocks;
use plank_data::dimension::{DimensionType, dimension_type};
use plank_nbt::{Compound, Tag};
use plank_ports::ChunkLoadResult;
use plank_types::ChunkPos;
use plank_world::{
    Chunk, ContainerKind, HeightmapKind, LightLayer, LightNibble, LightOrigin, LocalPos, Palette,
    ProtoCarry,
};

// --- helpers -------------------------------------------------------------------------------

fn overworld() -> &'static DimensionType {
    plank_mojang::testing::install_registries().expect("official server jar");
    dimension_type("minecraft:overworld").unwrap()
}

fn dimension_of(fixture: &str) -> &'static DimensionType {
    plank_mojang::testing::install_registries().expect("official server jar");
    let name = fixture.rsplit('/').next().unwrap();
    let id = if name.starts_with("nether.") {
        "minecraft:the_nether"
    } else if name.starts_with("end.") {
        "minecraft:the_end"
    } else {
        "minecraft:overworld"
    };
    dimension_type(id).unwrap()
}

fn ctx(dimension: &'static DimensionType) -> CodecContext<'static> {
    CodecContext {
        dimension,
        source: Path::new("r.0.0.mca"),
    }
}

/// The slot of a fixture named `<world>.<status>.<x>.<z>`.
fn slot_of(fixture: &str) -> ChunkPos {
    let mut parts = fixture.rsplit('.');
    let z = parts.next().unwrap().parse().unwrap();
    let x = parts.next().unwrap().parse().unwrap();
    ChunkPos::new(x, z)
}

/// The NBT root of a chunk fixture (path relative to `chunks/`).
fn fixture_root(fixture: &str) -> Compound {
    let record = common::read_fixture(&format!("chunks/{fixture}")).unwrap();
    common::record_nbt(&record).unwrap()
}

fn decode_as(root: Compound, fixture: &str) -> ChunkLoadResult {
    decode_chunk(root, slot_of(fixture), &ctx(dimension_of(fixture)))
}

fn loaded(result: ChunkLoadResult) -> Chunk {
    match result {
        ChunkLoadResult::Loaded(chunk) => *chunk,
        other => panic!("expected a loaded chunk, got {other:?}"),
    }
}

fn not_full(result: ChunkLoadResult) -> ProtoCarry {
    match result {
        ChunkLoadResult::NotFull(carry) => *carry,
        other => panic!("expected a proto chunk, got {other:?}"),
    }
}

fn corrupt(result: ChunkLoadResult) -> String {
    match result {
        ChunkLoadResult::Corrupt { reason } => reason,
        other => panic!("expected a corrupt chunk, got {other:?}"),
    }
}

fn load(fixture: &str) -> Chunk {
    loaded(decode_as(fixture_root(fixture), fixture))
}

fn encode(chunk: &Chunk, game_time: i64, dimension: &'static DimensionType) -> Compound {
    encode_chunk(chunk, game_time, &ctx(dimension)).unwrap()
}

fn state(name: &str) -> u16 {
    blocks::default_state(name).unwrap()
}

fn plains() -> u32 {
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .unwrap()
        .id_of("minecraft:plains")
        .unwrap()
}

/// A classic flat chunk built exactly like `FlatGenerator::classic()` builds one (bedrock,
/// two dirt, grass block, plains; primed heightmaps; simple light).
fn classic_flat(pos: ChunkPos) -> Chunk {
    let mut chunk = Chunk::empty(pos, overworld(), plains());
    let layers = [
        "minecraft:bedrock",
        "minecraft:dirt",
        "minecraft:dirt",
        "minecraft:grass_block",
    ];
    for (y, layer) in (-64..).zip(layers) {
        for z in 0..16 {
            for x in 0..16 {
                chunk.set_block(x, y, z, state(layer));
            }
        }
    }
    chunk.prime_heightmaps(&HeightmapKind::FINAL);
    chunk.fill_simple_light(true);
    chunk
}

fn keys(compound: &Compound) -> Vec<&str> {
    compound.iter().map(|(key, _)| key).collect()
}

fn sections(root: &Compound) -> Vec<&Compound> {
    root.list("sections")
        .unwrap()
        .iter()
        .map(|s| s.as_compound().unwrap())
        .collect()
}

/// The section with `Y == y` of an encoded or stored root.
fn section_with_y(root: &Compound, y: i8) -> &Compound {
    sections(root)
        .into_iter()
        .find(|s| s.byte("Y") == Some(y))
        .unwrap_or_else(|| panic!("no section {y}"))
}

fn section_with_y_mut(root: &mut Compound, y: i8) -> &mut Compound {
    let Some(Tag::List(items)) = root.get_mut("sections") else {
        panic!("no sections");
    };
    items
        .iter_mut()
        .filter_map(|item| match item {
            Tag::Compound(c) => Some(c),
            _ => None,
        })
        .find(|s| s.byte("Y") == Some(y))
        .unwrap_or_else(|| panic!("no section {y}"))
}

/// A short description of a tag for difference reports.
fn describe(tag: &Tag) -> String {
    match tag {
        Tag::ByteArray(v) => format!("ByteArray[{}]", v.len()),
        Tag::IntArray(v) => format!("IntArray[{}]", v.len()),
        Tag::LongArray(v) => format!("LongArray[{}]", v.len()),
        Tag::List(v) => format!("List[{}]", v.len()),
        Tag::Compound(c) => format!("Compound{:?}", keys(c)),
        other => format!("{other:?}"),
    }
}

/// Semantic differences between two tags under the comparison policy: compounds are maps with
/// exact tag types, lists are ordered (an empty list matches any empty list), block-entity
/// lists are sets keyed by `(x, y, z)`.
fn differences(path: &str, a: &Tag, b: &Tag, out: &mut Vec<String>) {
    match (a, b) {
        (Tag::Compound(a), Tag::Compound(b)) => {
            for (key, va) in a.iter() {
                let here = format!("{path}/{key}");
                match b.get(key) {
                    None => out.push(format!("{here}: only in the first")),
                    Some(vb) if key == "block_entities" => {
                        block_entity_differences(&here, va, vb, out);
                    }
                    Some(vb) => differences(&here, va, vb, out),
                }
            }
            for (key, _) in b.iter() {
                if a.get(key).is_none() {
                    out.push(format!("{path}/{key}: only in the second"));
                }
            }
        }
        (Tag::List(a), Tag::List(b)) => {
            if a.len() != b.len() {
                out.push(format!("{path}: {} elements vs {}", a.len(), b.len()));
                return;
            }
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                differences(&format!("{path}[{i}]"), x, y, out);
            }
        }
        _ if a == b => {}
        _ => out.push(format!("{path}: {} != {}", describe(a), describe(b))),
    }
}

fn block_entity_differences(path: &str, a: &Tag, b: &Tag, out: &mut Vec<String>) {
    let by_position = |tag: &Tag| -> BTreeMap<(i32, i32, i32), Tag> {
        let Tag::List(items) = tag else {
            return BTreeMap::new();
        };
        items
            .iter()
            .filter_map(Tag::as_compound)
            .map(|c| {
                let pos = (
                    c.int("x").unwrap_or(0),
                    c.int("y").unwrap_or(0),
                    c.int("z").unwrap_or(0),
                );
                (pos, Tag::Compound(c.clone()))
            })
            .collect()
    };
    let (a, b) = (by_position(a), by_position(b));
    for (pos, va) in &a {
        match b.get(pos) {
            Some(vb) => differences(&format!("{path}{pos:?}"), va, vb, out),
            None => out.push(format!("{path}{pos:?}: only in the first")),
        }
    }
    for pos in b.keys() {
        if !a.contains_key(pos) {
            out.push(format!("{path}{pos:?}: only in the second"));
        }
    }
}

fn assert_semantically_equal(a: &Compound, b: &Compound, what: &str) {
    let mut out = Vec::new();
    differences(
        "",
        &Tag::Compound(a.clone()),
        &Tag::Compound(b.clone()),
        &mut out,
    );
    assert!(
        out.is_empty(),
        "{what}: {} differences:\n{}",
        out.len(),
        out.join("\n")
    );
}

/// Packet light masks (R32): `Init` sets the mask bit, `Uninit` the empty bit, `Null` and
/// `Hidden` nothing.
fn masks(nibbles: &[LightNibble]) -> (Vec<usize>, Vec<usize>) {
    let mut mask = Vec::new();
    let mut empty = Vec::new();
    for (i, nibble) in nibbles.iter().enumerate() {
        match nibble {
            LightNibble::Init(_) => mask.push(i),
            LightNibble::Uninit => empty.push(i),
            LightNibble::Null | LightNibble::Hidden(_) => {}
        }
    }
    (mask, empty)
}

/// Every FULL chunk fixture the test helpers can decode (the LZ4 record needs the adapter's
/// own decompression and is covered by the region tests).
const FULL_FIXTURES: [&str; 13] = [
    "flat.full.0.0",
    "flat.full.0.-2",
    "nether.full.0.0",
    "end.full.0.0",
    "terrain.full.0.-8",
    "terrain.full.2.1",
    "terrain.full.9.-10",
    "terrain.full.-9.4",
    "probe_be.full.0.0",
    "probe_be.full.1.0",
    "compression/gzip.full.0.0",
    "compression/zlib.full.0.0",
    "compression/none.full.0.0",
];

const PROTO_FIXTURES: [&str; 5] = [
    "flat.initialize_light.13.0",
    "flat.biomes.15.0",
    "flat.structure_starts.16.0",
    "nether.proto.1.0",
    "terrain.proto_structures.10.-12",
];

// --- GP2: round trip of every FULL fixture -------------------------------------------------

#[test]
fn gp2_full_fixtures_round_trip_semantically() {
    for fixture in FULL_FIXTURES {
        let root = fixture_root(fixture);
        let last_update = root.long("LastUpdate").unwrap();
        let dimension = dimension_of(fixture);
        let chunk = load(fixture);
        assert!(!chunk.is_unsaved(), "{fixture}: a loaded chunk is saved");
        assert_eq!(
            chunk.light().origin(),
            LightOrigin::Trusted,
            "{fixture}: Paper's light is trusted"
        );
        let encoded = encode(&chunk, last_update, dimension);
        assert_semantically_equal(&encoded, &root, fixture);

        // The encoded root is valid NBT, and decoding it again gives the same chunk.
        let bytes = plank_nbt::to_file_bytes("", &encoded).unwrap();
        let (_, reparsed) = plank_nbt::from_file_bytes(&bytes).unwrap();
        let again = loaded(decode_as(reparsed, fixture));
        assert_eq!(again, chunk, "{fixture}: decode(encode(c)) == c");
    }
}

// --- flat (0,0) details --------------------------------------------------------------------

#[test]
fn flat_origin_chunk_details() {
    let chunk = load("flat.full.0.0");
    assert_eq!(chunk.pos(), ChunkPos::new(0, 0));
    assert_eq!(chunk.inhabited_time(), 922);
    assert!(!chunk.is_unsaved());
    assert!(!chunk.heightmaps_stale());

    // Trusted Starlight light: Y -5 states 1/1, Y -4 sky Init (partial), Y -3 sky Init (all 15),
    // block light Uninit in those three, nothing above.
    let light = chunk.light();
    assert_eq!(light.origin(), LightOrigin::Trusted);
    assert_eq!(light.len(), 26);
    assert_eq!(light.sky()[0], LightNibble::Uninit);
    let LightNibble::Init(surface) = &light.sky()[1] else {
        panic!("expected sky light at Y -4, got {:?}", light.sky()[1]);
    };
    assert_eq!(surface.get(0, 3, 0), 0);
    assert_eq!(surface.get(15, 4, 15), 15);
    assert_eq!(light.sky()[2], LightNibble::Init(LightLayer::filled(15)));
    assert!(light.sky()[3..].iter().all(|n| *n == LightNibble::Null));
    assert!(light.block()[..3].iter().all(|n| *n == LightNibble::Uninit));
    assert!(light.block()[3..].iter().all(|n| *n == LightNibble::Null));

    // Four FINAL heightmaps of 37 longs, every column 4 (first free block at y -60).
    let stored: Vec<HeightmapKind> = chunk.heightmaps().iter().map(|(k, _)| k).collect();
    assert_eq!(stored, HeightmapKind::FINAL);
    for (kind, map) in chunk.heightmaps().iter() {
        assert_eq!(map.words().len(), 37, "{kind:?}");
        assert!((0..256).all(|i| map.get(i) == 4), "{kind:?}");
    }

    // Carried root keys in disk order; nothing carried per section.
    assert_eq!(
        keys(chunk.carried().root()),
        ["block_ticks", "PostProcessing", "structures", "fluid_ticks"]
    );
    assert_eq!(chunk.carried().sections().count(), 0);
    assert!(chunk.block_entities().is_empty());

    // Blocks and counts.
    let name = |y| blocks::block_of_state(chunk.block(3, y, 7)).unwrap().name;
    assert_eq!(name(-64), "minecraft:bedrock");
    assert_eq!(name(-62), "minecraft:dirt");
    assert_eq!(name(-61), "minecraft:grass_block");
    assert_eq!(name(-60), "minecraft:air");
    assert_eq!(chunk.sections()[0].non_air_count(), 1024);
    assert_eq!(chunk.sections()[0].fluid_count(), 0);
}

#[test]
fn flat_chunk_with_player_edits_keeps_them() {
    let chunk = load("flat.full.0.-2");
    let dirt = state("minecraft:dirt");
    let grass = state("minecraft:grass_block");
    assert_eq!(chunk.block(9, -61, 4), dirt);
    assert_eq!(chunk.block(14, -61, 9), dirt);
    assert_eq!(chunk.block(10, -61, 4), grass);
}

// --- GP1 and GP6 at the domain level -------------------------------------------------------

#[test]
fn gp1_paper_flat_chunk_equals_the_generated_one() {
    let paper = load("flat.full.0.0");
    let generated = classic_flat(ChunkPos::new(0, 0));
    // Everything the chunk packet is made of: sections (palette in memory order, longs,
    // counts), the CLIENT heightmaps, light states and levels, block entities.
    assert_eq!(paper.sections(), generated.sections());
    let Palette::Indirect(ids) = paper.sections()[0].blocks().palette() else {
        panic!("expected an indirect palette");
    };
    let names: Vec<&str> = ids
        .iter()
        .map(|&id| {
            blocks::block_of_state(u16::try_from(id).unwrap())
                .unwrap()
                .name
        })
        .collect();
    assert_eq!(
        names,
        [
            "minecraft:air",
            "minecraft:bedrock",
            "minecraft:dirt",
            "minecraft:grass_block"
        ]
    );
    for kind in HeightmapKind::CLIENT {
        assert_eq!(
            paper.heightmaps().get(kind),
            generated.heightmaps().get(kind)
        );
    }
    assert_eq!(paper.light().sky(), generated.light().sky());
    assert_eq!(paper.light().block(), generated.light().block());
    assert_eq!(paper.block_entities(), generated.block_entities());
}

#[test]
fn gp6_light_masks_match_paper() {
    let flat = load("flat.full.0.0");
    assert_eq!(masks(flat.light().sky()), (vec![1, 2], vec![0]));
    assert_eq!(masks(flat.light().block()), (vec![], vec![0, 1, 2]));

    let nether = load("nether.full.0.0");
    assert_eq!(nether.light().len(), 18);
    assert_eq!(
        masks(nether.light().block()),
        ((1..=8).collect(), vec![0, 9])
    );
    assert_eq!(masks(nether.light().sky()), (vec![], vec![]));

    let end = load("end.full.0.0");
    assert_eq!(masks(end.light().sky()), (vec![4, 5], (0..=3).collect()));
    assert_eq!(masks(end.light().block()), (vec![], (0..=5).collect()));
}

// --- nether, terrain palettes, protos ------------------------------------------------------

#[test]
fn nether_chunk_keeps_lava_ticks_and_block_light() {
    let root = fixture_root("nether.full.0.0");
    let chunk = load("nether.full.0.0");
    let ticks = chunk.carried().root().list("fluid_ticks").unwrap();
    assert_eq!(ticks.len(), 10);
    for tick in ticks {
        let tick = tick.as_compound().unwrap();
        assert_eq!(tick.string("i"), Some("minecraft:lava"));
        assert_eq!(tick.get("t"), Some(&Tag::Int(0)));
    }
    // Block light Init in light sections 1..8 (Y 0..7), with the stored bytes.
    for index in 1..=8 {
        let LightNibble::Init(layer) = &chunk.light().block()[index] else {
            panic!("expected block light in light section {index}");
        };
        let y = i8::try_from(index).unwrap() - 1;
        let stored = section_with_y(&root, y).byte_array("BlockLight").unwrap();
        let stored: Vec<u8> = stored.iter().map(|b| b.cast_unsigned()).collect();
        assert_eq!(layer.bytes().as_ref(), stored.as_slice(), "Y {y}");
    }
    // Written back verbatim, in order, with their `t`.
    let encoded = encode(&chunk, 0, dimension_of("nether.full.0.0"));
    assert_eq!(encoded.get("fluid_ticks"), root.get("fluid_ticks"));
}

/// Amendment 4: 26.3 writes mixed palettes, `{id, properties}` compounds next to wrapped
/// Strings (`{"": "<id>"}`, which the NBT reader unwraps).
#[test]
fn terrain_mixed_palettes_resolve_both_entry_forms() {
    for fixture in ["terrain.full.2.1", "terrain.full.9.-10"] {
        let root = fixture_root(fixture);
        let chunk = load(fixture);
        let mut mixed = 0;
        for section in sections(&root) {
            let y = i32::from(section.byte("Y").unwrap());
            let Some(palette) = section
                .compound("block_states")
                .and_then(|c| c.list("palette"))
            else {
                continue;
            };
            let strings = palette
                .iter()
                .filter(|e| matches!(e, Tag::String(_)))
                .count();
            let compounds = palette
                .iter()
                .filter(|e| matches!(e, Tag::Compound(_)))
                .count();
            if strings == 0 || compounds == 0 {
                continue;
            }
            mixed += 1;
            let index = usize::try_from(y + 4).unwrap();
            let Palette::Indirect(ids) = chunk.sections()[index].blocks().palette() else {
                panic!("{fixture}: section {y} should keep its palette");
            };
            assert_eq!(ids.len(), palette.len());
            for (entry, &id) in palette.iter().zip(ids) {
                let state = u16::try_from(id).unwrap();
                let block = blocks::block_of_state(state).unwrap();
                match entry {
                    Tag::String(name) => {
                        assert_eq!(block.name, name);
                        assert_eq!(state, block.default_state, "{name}");
                    }
                    Tag::Compound(c) => {
                        assert_eq!(Some(block.name), c.string("id"));
                        let properties = c.compound("properties").unwrap();
                        for (key, value) in block.property_values(state).unwrap() {
                            assert_eq!(properties.string(key), Some(value), "{key}");
                        }
                    }
                    other => panic!("unexpected palette entry {other:?}"),
                }
            }
        }
        assert!(mixed > 0, "{fixture} should have mixed palettes");

        // Re-encoded mixed palettes are written as wrapped compound lists again.
        let encoded = encode(&chunk, 0, overworld());
        let bytes = plank_nbt::to_file_bytes("", &encoded).unwrap();
        let (_, reparsed) = plank_nbt::from_file_bytes(&bytes).unwrap();
        assert_semantically_equal(
            &reparsed.with("LastUpdate", root.long("LastUpdate").unwrap()),
            &root,
            fixture,
        );
    }
}

#[test]
fn proto_chunks_decode_as_not_full_with_their_structures() {
    for fixture in PROTO_FIXTURES {
        let root = fixture_root(fixture);
        let carry = not_full(decode_as(root.clone(), fixture));
        assert_eq!(
            Some(carry.status.as_str()),
            root.string("Status"),
            "{fixture}"
        );
        assert_ne!(carry.status, "minecraft:full");
        assert_eq!(Some(carry.inhabited_time), root.long("InhabitedTime"));
        assert_eq!(
            carry.keep.get("structures"),
            root.get("structures"),
            "{fixture}"
        );
        assert!(
            keys(&carry.keep)
                .iter()
                .all(|k| ["structures", "ChunkBukkitValues"].contains(k)),
            "{fixture}: {:?}",
            keys(&carry.keep)
        );
    }
    // The terrain proto has a real structure start and references (shipwreck).
    let carry = not_full(decode_as(
        fixture_root("terrain.proto_structures.10.-12"),
        "terrain.proto_structures.10.-12",
    ));
    let structures = carry.keep.compound("structures").unwrap();
    assert!(!structures.compound("starts").unwrap().is_empty());
    assert!(!structures.compound("References").unwrap().is_empty());
}

#[test]
fn proto_carry_keeps_bukkit_values_in_disk_order() {
    let fixture = "flat.structure_starts.16.0";
    let bukkit = Compound::new().with("plugin:key", "value");
    let mut root = Compound::new().with("ChunkBukkitValues", bukkit.clone());
    for (key, value) in fixture_root(fixture).iter() {
        root.insert(key, value.clone());
    }
    let carry = not_full(decode_as(root, fixture));
    assert_eq!(keys(&carry.keep), ["ChunkBukkitValues", "structures"]);
    assert_eq!(carry.keep.compound("ChunkBukkitValues"), Some(&bukkit));
}

// --- GP8: proto replacement ----------------------------------------------------------------

#[test]
fn gp8_flat_replacement_adopts_the_proto_structures() {
    let fixture = "terrain.proto_structures.10.-12";
    let proto = fixture_root(fixture);
    let mut carry = not_full(decode_as(proto.clone(), fixture));
    carry.inhabited_time = 4321; // the fixture's is 0; any stored value must be adopted
    let mut flat = classic_flat(slot_of(fixture));
    flat.mark_saved();
    flat.adopt_proto(&carry);
    assert!(flat.is_unsaved());
    let encoded = encode(&flat, 77, overworld());
    assert_eq!(encoded.string("Status"), Some("minecraft:full"));
    assert_eq!(encoded.get("structures"), proto.get("structures"));
    assert_eq!(encoded.long("InhabitedTime"), Some(4321));
    assert_eq!(encoded.int("xPos"), Some(10));
    assert_eq!(encoded.int("zPos"), Some(-12));
    // Nothing else of the proto survives: its entities and ticks belonged to the replaced
    // terrain (the proto has 7 block ticks and 30 fluid ticks).
    assert!(!proto.list("fluid_ticks").unwrap().is_empty());
    assert!(!encoded.contains_key("entities"));
    assert_eq!(encoded.list("block_ticks"), Some([].as_slice()));
    assert_eq!(encoded.list("fluid_ticks"), Some([].as_slice()));
    let reloaded = loaded(decode_as(encoded, fixture));
    assert_eq!(
        reloaded.carried().root().get("structures"),
        proto.get("structures")
    );
    assert_eq!(reloaded.inhabited_time(), 4321);
}

#[test]
fn a_chunk_structures_compound_round_trips() {
    let pos = ChunkPos::new(3, -4);
    let mut chunk = classic_flat(pos);
    assert!(chunk.structures().is_none());
    let structures = Compound::new()
        .with(
            "starts",
            Compound::new().with("minecraft:mineshaft", Compound::new().with("id", "INVALID")),
        )
        .with(
            "References",
            Compound::new().with("minecraft:village_plains", Tag::LongArray(vec![1, -2])),
        );
    chunk.set_structures(structures.clone());
    let encoded = encode(&chunk, 5, overworld());
    assert_eq!(encoded.compound("structures"), Some(&structures));
    let reloaded = loaded(decode_as_at(encoded, pos));
    assert_eq!(reloaded.structures(), Some(&structures));
}

// --- GP7: Plank's own key order ------------------------------------------------------------

#[test]
fn gp7_generated_chunk_key_order() {
    let chunk = classic_flat(ChunkPos::new(3, -2));
    let encoded = encode(&chunk, 5, overworld());
    assert_eq!(
        keys(&encoded),
        [
            "DataVersion",
            "xPos",
            "yPos",
            "zPos",
            "LastUpdate",
            "InhabitedTime",
            "Status",
            "sections",
            "block_entities",
            "block_ticks",
            "fluid_ticks",
            "PostProcessing",
            "Heightmaps",
            "structures"
        ]
    );
    let all = sections(&encoded);
    // Y -5 has nothing to write (Uninit light is not written for computed light).
    let ys: Vec<i8> = all.iter().map(|s| s.byte("Y").unwrap()).collect();
    assert_eq!(ys, (-4..=19).collect::<Vec<i8>>());
    assert_eq!(keys(all[0]), ["block_states", "biomes", "SkyLight", "Y"]);
    assert_eq!(keys(all[1]), ["block_states", "biomes", "SkyLight", "Y"]);
    assert_eq!(keys(all[2]), ["block_states", "biomes", "Y"]);
    assert_eq!(
        keys(encoded.compound("Heightmaps").unwrap()),
        [
            "WORLD_SURFACE",
            "OCEAN_FLOOR",
            "MOTION_BLOCKING",
            "MOTION_BLOCKING_NO_LEAVES"
        ]
    );
    assert_eq!(
        keys(encoded.compound("structures").unwrap()),
        ["starts", "References"]
    );
    assert_eq!(encoded.list("PostProcessing").unwrap().len(), 24);
    assert_eq!(
        encoded.get("Status"),
        Some(&Tag::String("minecraft:full".into()))
    );
    assert_eq!(encoded.get("DataVersion"), Some(&Tag::Int(5023)));
    assert_eq!(encoded.get("yPos"), Some(&Tag::Int(-4)));
    assert_eq!(encoded.get("LastUpdate"), Some(&Tag::Long(5)));
    assert_eq!(encoded.get("InhabitedTime"), Some(&Tag::Long(0)));
}

#[test]
fn gp7_reencoded_fixture_key_order() {
    let mut root = fixture_root("flat.full.0.0");
    // Carried keys with fixed positions and unknown keys, in a scrambled stored order.
    root.insert("zzz_plugin", Compound::new().with("a", 1i32));
    root.insert("UpgradeData", Compound::new().with("Sides", 1i8));
    root.insert("ChunkBukkitValues", Compound::new().with("k", "v"));
    root.insert("blending_data", Compound::new().with("min_section", -4i32));
    root.insert(
        "below_zero_retrogen",
        Compound::new().with("target_status", "minecraft:spawn"),
    );
    section_with_y_mut(&mut root, -4).insert("custom", 7i32);
    let chunk = loaded(decode_as(root, "flat.full.0.0"));
    let encoded = encode(&chunk, 1, overworld());
    assert_eq!(
        keys(&encoded),
        [
            "DataVersion",
            "xPos",
            "yPos",
            "zPos",
            "LastUpdate",
            "InhabitedTime",
            "Status",
            "blending_data",
            "below_zero_retrogen",
            "UpgradeData",
            "sections",
            "isLightOn",
            "block_entities",
            "block_ticks",
            "fluid_ticks",
            "PostProcessing",
            "Heightmaps",
            "structures",
            "starlight.light_version",
            "zzz_plugin",
            "ChunkBukkitValues"
        ]
    );
    let all = sections(&encoded);
    let ys: Vec<i8> = all.iter().map(|s| s.byte("Y").unwrap()).collect();
    assert_eq!(ys, (-5..=19).collect::<Vec<i8>>());
    assert_eq!(
        keys(all[0]),
        [
            "starlight.blocklight_state",
            "starlight.skylight_state",
            "Y"
        ]
    );
    assert_eq!(
        keys(all[1]),
        [
            "block_states",
            "biomes",
            "SkyLight",
            "starlight.blocklight_state",
            "starlight.skylight_state",
            "custom",
            "Y"
        ]
    );
    assert_eq!(keys(all[3]), ["block_states", "biomes", "Y"]);
    assert_eq!(encoded.get("isLightOn"), Some(&Tag::Byte(0)));
    assert_eq!(encoded.get("starlight.light_version"), Some(&Tag::Int(10)));
    assert_eq!(
        keys(all[1].compound("block_states").unwrap()),
        ["palette", "data"]
    );
}

// --- generated chunks ----------------------------------------------------------------------

#[test]
fn generated_chunks_round_trip_with_arrays_only_for_init_sections() {
    let generated = classic_flat(ChunkPos::new(-7, 12));
    let encoded = encode(&generated, 40, overworld());
    for section in sections(&encoded) {
        let y = section.byte("Y").unwrap();
        assert!(!section.contains_key("BlockLight"), "Y {y}");
        assert!(!section.contains_key("starlight.blocklight_state"), "Y {y}");
        assert!(!section.contains_key("starlight.skylight_state"), "Y {y}");
        assert_eq!(
            section.contains_key("SkyLight"),
            y == -4 || y == -3,
            "Y {y}"
        );
    }
    assert!(!encoded.contains_key("isLightOn"));
    assert!(!encoded.contains_key("starlight.light_version"));

    let decoded = loaded(decode_chunk(
        encoded.clone(),
        ChunkPos::new(-7, 12),
        &ctx(overworld()),
    ));
    assert_eq!(decoded.light().origin(), LightOrigin::Computed);
    assert_eq!(decoded.sections(), generated.sections());
    assert_eq!(decoded.heightmaps(), generated.heightmaps());
    // M8 D34: computed light is not trusted, so the chunk comes back unlit for the lighting
    // step; its arrays are not read.
    assert_eq!(decoded.light(), &unlit_light());
    // A second round writes the same compound without the arrays it no longer has, and the
    // round after that is identical.
    let again = encode(&decoded, 40, overworld());
    for section in sections(&again) {
        assert!(!section.contains_key("SkyLight"));
    }
    let mut without_arrays = encoded.clone();
    if let Some(Tag::List(items)) = without_arrays.get_mut("sections") {
        for item in items {
            if let Tag::Compound(section) = item {
                section.remove("SkyLight");
            }
        }
    }
    assert_eq!(again, without_arrays);
    let decoded = loaded(decode_chunk(
        again.clone(),
        ChunkPos::new(-7, 12),
        &ctx(overworld()),
    ));
    assert_eq!(encode(&decoded, 40, overworld()), again);
}

#[test]
fn stale_heightmaps_are_written_primed() {
    let mut chunk = classic_flat(ChunkPos::new(0, 0));
    chunk.mark_saved();
    chunk
        .section_mut(2)
        .unwrap()
        .set_block(0, 0, 0, state("minecraft:stone"));
    assert!(chunk.heightmaps_stale());
    // The stored value is still 4; the written one is primed: first free block above y -32.
    let stored = chunk.heightmaps().get(HeightmapKind::WorldSurface).unwrap();
    assert_eq!(stored.get(0), 4);
    let encoded = encode(&chunk, 0, overworld());
    let decoded = loaded(decode_chunk(
        encoded,
        ChunkPos::new(0, 0),
        &ctx(overworld()),
    ));
    for kind in HeightmapKind::FINAL {
        let map = decoded.heightmaps().get(kind).unwrap();
        assert_eq!(map.get(0), 33, "{kind:?}");
        assert_eq!(map.get(1), 4, "{kind:?}");
    }
    assert!(!decoded.heightmaps_stale());
}

// --- mutations: the gate, the status, the position ------------------------------------------

fn flat_root() -> Compound {
    fixture_root("flat.full.0.0")
}

fn decode_flat(root: Compound) -> ChunkLoadResult {
    decode_as(root, "flat.full.0.0")
}

#[test]
fn data_version_gate() {
    let mut root = flat_root();
    root.remove("DataVersion");
    assert_eq!(
        decode_flat(root),
        ChunkLoadResult::Refused { data_version: None }
    );
    for version in [5015, 5024, 4903] {
        let root = flat_root().with("DataVersion", version);
        assert_eq!(
            decode_flat(root),
            ChunkLoadResult::Refused {
                data_version: Some(version)
            }
        );
    }
    // Read leniently, like vanilla: any numeric type.
    loaded(decode_flat(flat_root().with("DataVersion", 5016i64)));
    loaded(decode_flat(flat_root().with("DataVersion", 5023i16)));
    assert_eq!(
        decode_flat(flat_root().with("DataVersion", "5023")),
        ChunkLoadResult::Refused { data_version: None }
    );
    // Nothing else is parsed: a refused chunk with broken sections is still `Refused`.
    let broken = flat_root().with("DataVersion", 5024).with("sections", 3i32);
    assert!(matches!(
        decode_flat(broken),
        ChunkLoadResult::Refused { .. }
    ));
}

#[test]
fn status_rules() {
    let mut root = flat_root();
    root.remove("Status");
    corrupt(decode_flat(root));
    corrupt(decode_flat(flat_root().with("Status", 1i32)));
    let chunk = loaded(decode_flat(flat_root().with("Status", "full")));
    assert_eq!(chunk.pos(), ChunkPos::new(0, 0));
    assert!(corrupt(decode_flat(flat_root().with("Status", "minecraft:bogus"))).contains("bogus"));
    corrupt(decode_flat(flat_root().with("Status", "FULL")));
    corrupt(decode_flat(flat_root().with("Status", "")));
    let carry = not_full(decode_flat(flat_root().with("Status", "structure_starts")));
    assert_eq!(carry.status, "structure_starts");
    assert_eq!(carry.inhabited_time, 922);
    for status in [
        "minecraft:empty",
        "minecraft:structure_references",
        "minecraft:features",
        "minecraft:initialize_light",
    ] {
        not_full(decode_flat(flat_root().with("Status", status)));
    }
}

/// M11b, R25: a chunk at `light` (complete, its creature pass not run: `SPAWN` is next, as
/// vanilla and Paper store it) loads as a chunk owing the pass, with the entities its proto
/// root kept; one at `spawn` loads as a chunk that owes nothing. A chunk still owing the pass
/// is written back at `light` (no Plank-only key), else FULL.
#[test]
fn light_and_spawn_chunks_load_complete() {
    let zombie = Compound::new().with("id", "minecraft:zombie");
    let root = flat_root()
        .with("Status", "minecraft:light")
        .with("entities", Tag::List(vec![Tag::Compound(zombie.clone())]));
    let mut chunk = loaded(decode_flat(root));
    assert!(chunk.creature_pass_pending());
    assert!(!chunk.is_unsaved());
    assert_eq!(chunk.generated_entities(), std::slice::from_ref(&zombie));
    let encoded = encode(&chunk, 0, overworld());
    assert_eq!(encoded.string("Status"), Some("minecraft:light"));
    assert!(!encoded.contains_key("Plank.CreaturePassPending"));
    assert!(!encoded.contains_key("entities"));
    let back = loaded(decode_flat(encoded));
    assert!(back.creature_pass_pending());
    chunk.set_creature_pass_pending(false);
    assert!(chunk.is_unsaved());
    let encoded = encode(&chunk, 0, overworld());
    assert_eq!(encoded.string("Status"), Some("minecraft:full"));
    assert!(!encoded.contains_key("Plank.CreaturePassPending"));
    assert!(!loaded(decode_flat(encoded)).creature_pass_pending());

    let chunk = loaded(decode_flat(flat_root().with("Status", "minecraft:spawn")));
    assert!(!chunk.creature_pass_pending());
    assert_eq!(
        encode(&chunk, 0, overworld()).string("Status"),
        Some("minecraft:full")
    );
    let chunk = loaded(decode_flat(flat_root().with("Status", "minecraft:full")));
    assert!(!chunk.creature_pass_pending());
}

/// A `DUMMY` block entity of a chunk stored before it was full waits for the chunk to load,
/// and stays waiting through a save: a full chunk keeps it packed. In a full chunk an unpacked
/// one is an unknown type.
#[test]
fn a_dummy_block_entity_of_an_unfinished_chunk_is_kept_through_a_save() {
    let dummy = Compound::new()
        .with("id", "DUMMY")
        .with("x", 3_i32)
        .with("y", -60_i32)
        .with("z", 3_i32);
    let decode = |status: &str| {
        let list = Tag::List(vec![Tag::Compound(dummy.clone())]);
        let root = flat_root()
            .with("Status", status)
            .with("block_entities", list);
        loaded(decode_flat(root))
    };
    let packed = dummy.clone().with("keepPacked", true);
    for (status, written_status, written) in [
        ("minecraft:light", "minecraft:light", &dummy),
        ("minecraft:spawn", "minecraft:full", &packed),
    ] {
        let chunk = decode(status);
        assert!(chunk.block_entities().live().is_empty(), "{status}");
        assert_eq!(
            chunk.block_entities().pending(),
            std::slice::from_ref(&dummy),
            "{status}"
        );
        let encoded = encode(&chunk, 0, overworld());
        assert_eq!(encoded.string("Status"), Some(written_status));
        assert_eq!(
            encoded.list("block_entities"),
            Some(&[Tag::Compound(written.clone())][..]),
            "{status}"
        );
        let back = loaded(decode_flat(encoded));
        assert_eq!(
            back.block_entities().pending(),
            std::slice::from_ref(written),
            "{status}"
        );
    }
    assert!(
        decode("minecraft:full")
            .block_entities()
            .pending()
            .is_empty()
    );
}

/// Vanilla skips the creature pass of a chunk that is still upgrading from 1.17. The chunk stops
/// upgrading when it reaches the target status, and a record vanilla cannot read does not count.
#[test]
fn a_light_chunk_still_upgrading_owes_no_creature_pass() {
    let light = |record: Tag| {
        let mut root = flat_root().with("Status", "minecraft:light");
        root.insert("below_zero_retrogen", record);
        loaded(decode_flat(root)).creature_pass_pending()
    };
    let target = |status: &str| Tag::Compound(Compound::new().with("target_status", status));
    assert!(!light(target("minecraft:spawn")));
    assert!(!light(target("spawn")));
    assert!(!light(target("minecraft:full")));
    assert!(light(target("minecraft:light")));
    assert!(light(target("minecraft:features")));
    assert!(light(target("minecraft:heightmaps")));
    assert!(light(Tag::Compound(Compound::new())));
    assert!(light(Tag::Int(7)));
}

#[test]
fn chunks_in_the_wrong_slot_are_relocated() {
    let root = flat_root().with("xPos", 5i32).with("zPos", -9i32);
    let chunk = loaded(decode_flat(root));
    assert_eq!(chunk.pos(), ChunkPos::new(0, 0));
    let encoded = encode(&chunk, 0, overworld());
    assert_eq!(encoded.int("xPos"), Some(0));
    assert_eq!(encoded.int("zPos"), Some(0));
    // A missing position reads as 0; another slot relocates it there.
    let mut root = flat_root();
    root.remove("xPos");
    let chunk = loaded(decode_chunk(root, ChunkPos::new(31, -1), &ctx(overworld())));
    assert_eq!(chunk.pos(), ChunkPos::new(31, -1));
}

// --- mutations: containers ------------------------------------------------------------------

fn block_states_mut(root: &mut Compound, y: i8) -> &mut Compound {
    section_with_y_mut(root, y)
        .compound_mut("block_states")
        .unwrap()
}

#[test]
fn unreadable_containers_make_the_chunk_corrupt() {
    // Wrong data length.
    let mut root = flat_root();
    let Some(Tag::LongArray(data)) = block_states_mut(&mut root, -4).get_mut("data") else {
        panic!("no data");
    };
    data.pop();
    let reason = corrupt(decode_flat(root));
    assert!(
        reason.contains("block_states") && reason.contains("256"),
        "{reason}"
    );

    // Data of another type counts as missing.
    let mut root = flat_root();
    block_states_mut(&mut root, -4).insert("data", Tag::IntArray(vec![0; 512]));
    corrupt(decode_flat(root));

    // An index outside the palette.
    let mut root = flat_root();
    let Some(Tag::List(palette)) = block_states_mut(&mut root, -4).get_mut("palette") else {
        panic!("no palette");
    };
    palette.truncate(3);
    corrupt(decode_flat(root));

    // An empty or missing palette.
    let mut root = flat_root();
    block_states_mut(&mut root, -3).insert("palette", Tag::List(vec![]));
    corrupt(decode_flat(root));
    let mut root = flat_root();
    block_states_mut(&mut root, -3).remove("palette");
    corrupt(decode_flat(root));
    let mut root = flat_root();
    section_with_y_mut(&mut root, 0)
        .compound_mut("biomes")
        .unwrap()
        .insert("palette", "minecraft:plains");
    corrupt(decode_flat(root));
}

#[test]
fn unknown_blocks_become_air_and_unknown_biomes_plains() {
    let mut root = flat_root();
    let Some(Tag::List(palette)) = block_states_mut(&mut root, -4).get_mut("palette") else {
        panic!("no palette");
    };
    assert_eq!(palette[2], Tag::String("minecraft:dirt".into()));
    palette[2] = Tag::String("minecraft:unobtainium".into());
    palette[3] = Tag::Int(3); // grass_block: not a block state at all
    section_with_y_mut(&mut root, 0).insert(
        "biomes",
        Compound::new().with("palette", Tag::List(vec!["minecraft:moon".into()])),
    );
    let chunk = loaded(decode_flat(root));
    assert_eq!(chunk.block(0, -64, 0), state("minecraft:bedrock"));
    assert_eq!(chunk.block(0, -63, 0), 0);
    assert_eq!(chunk.block(0, -61, 0), 0);
    assert_eq!(
        chunk.sections()[0].non_air_count(),
        256,
        "counts are recomputed"
    );
    assert_eq!(chunk.sections()[4].biomes().get(0), plains());
    // Missing containers are air and plains.
    let mut root = flat_root();
    section_with_y_mut(&mut root, -4).remove("block_states");
    section_with_y_mut(&mut root, -4).remove("biomes");
    let chunk = loaded(decode_flat(root));
    assert!(chunk.sections()[0].is_empty());
    assert_eq!(chunk.sections()[0].biomes().get(5), plains());
}

fn biome_id(name: &str) -> u32 {
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .unwrap()
        .id_of(name)
        .unwrap()
}

/// A biome container of two entries: `data` packs one bit per cell, cell `i` holding entry
/// `i % 2`.
fn two_biomes(first: &str, second: &str) -> Compound {
    Compound::new()
        .with("palette", Tag::List(vec![first.into(), second.into()]))
        .with(
            "data",
            Tag::LongArray(vec![0xAAAA_AAAA_AAAA_AAAAu64.cast_signed()]),
        )
}

fn biomes_of(root: &Compound, y: i8) -> &Compound {
    section_with_y(root, y).compound("biomes").unwrap()
}

#[test]
fn unknown_biome_names_round_trip() {
    // A datapack biome Plank does not know, alone and next to a known one.
    let mut root = flat_root();
    let single = Compound::new().with(
        "palette",
        Tag::List(vec!["terralith:moonlight_grove".into()]),
    );
    let mixed = two_biomes("minecraft:forest", "terralith:moonlight_grove");
    section_with_y_mut(&mut root, 0).insert("biomes", single.clone());
    section_with_y_mut(&mut root, 1).insert("biomes", mixed.clone());
    let chunk = loaded(decode_flat(root));
    // In memory (and on the wire) the unknown biome is plains: clients only know synced ids.
    assert_eq!(chunk.sections()[4].biomes().get(0), plains());
    assert_eq!(
        chunk.sections()[5].biomes().get(0),
        biome_id("minecraft:forest")
    );
    assert_eq!(chunk.sections()[5].biomes().get(1), plains());

    // An unedited save writes both containers back verbatim.
    let encoded = encode(&chunk, 0, overworld());
    assert_eq!(biomes_of(&encoded, 0), &single);
    assert_eq!(biomes_of(&encoded, 1), &mixed);
    // The raw container is the codec's own: no carried key leaks into the section.
    assert_eq!(
        keys(section_with_y(&encoded, 0))
            .iter()
            .filter(|k| **k == "biomes")
            .count(),
        1
    );
    // A section with only known biomes is written as usual.
    assert_eq!(
        biomes_of(&encoded, 2).list("palette").unwrap(),
        &vec![Tag::String("minecraft:plains".into())]
    );
    // And the next load sees the same chunk, so the names survive any number of saves.
    let again = loaded(decode_flat(encoded.clone()));
    assert_eq!(biomes_of(&encode(&again, 0, overworld()), 1), &mixed);

    // Block edits leave the biomes untouched.
    let mut edited = again.clone();
    edited.set_block(0, 0, 0, state("minecraft:stone"));
    assert_eq!(biomes_of(&encode(&edited, 0, overworld()), 1), &mixed);
}

#[test]
fn edited_biomes_keep_the_untouched_unknown_cells() {
    let mut root = flat_root();
    section_with_y_mut(&mut root, 1).insert(
        "biomes",
        two_biomes("minecraft:forest", "terralith:moonlight_grove"),
    );
    let mut chunk = loaded(decode_flat(root));
    let desert = biome_id("minecraft:desert");
    let section = chunk.section_mut(5).unwrap();
    // Cell 0 held forest, cell 1 the unknown biome (x = 1).
    section.set_biome(0, 0, 0, desert);
    section.set_biome(1, 0, 0, desert);
    let encoded = encode(&chunk, 0, overworld());
    let written = biomes_of(&encoded, 1);
    let palette = written.list("palette").unwrap();
    assert_eq!(
        palette,
        &vec![
            Tag::String("minecraft:desert".into()),
            Tag::String("minecraft:forest".into()),
            Tag::String("terralith:moonlight_grove".into()),
        ]
    );
    // Reading it back: desert in the two edited cells, forest in the even cells, the unknown
    // biome (plains in memory) in the odd ones.
    let again = loaded(decode_flat(encoded.clone()));
    let biomes = again.sections()[5].biomes();
    assert_eq!(biomes.get(0), desert);
    assert_eq!(biomes.get(1), desert);
    assert_eq!(biomes.get(2), biome_id("minecraft:forest"));
    assert_eq!(biomes.get(3), plains());
    // The unknown name is still on disk after a second save.
    let twice = encode(&again, 0, overworld());
    assert!(
        biomes_of(&twice, 1)
            .list("palette")
            .unwrap()
            .contains(&Tag::String("terralith:moonlight_grove".into()))
    );

    // Every unknown cell overwritten: nothing unknown is left to keep.
    let mut root = flat_root();
    section_with_y_mut(&mut root, 0).insert(
        "biomes",
        Compound::new().with(
            "palette",
            Tag::List(vec!["terralith:moonlight_grove".into()]),
        ),
    );
    let mut chunk = loaded(decode_flat(root));
    *chunk.section_mut(4).unwrap() = plank_world::Section::filled(0, desert);
    let encoded = encode(&chunk, 0, overworld());
    assert_eq!(
        biomes_of(&encoded, 0).list("palette").unwrap(),
        &vec![Tag::String("minecraft:desert".into())]
    );
}

#[test]
fn a_duplicate_section_with_known_biomes_drops_the_raw_container() {
    let mut root = flat_root();
    section_with_y_mut(&mut root, 0).insert(
        "biomes",
        Compound::new().with(
            "palette",
            Tag::List(vec!["terralith:moonlight_grove".into()]),
        ),
    );
    let Some(Tag::List(items)) = root.get_mut("sections") else {
        panic!("no sections");
    };
    items.push(Tag::Compound(Compound::new().with("Y", 0i8).with(
        "biomes",
        Compound::new().with("palette", Tag::List(vec!["minecraft:desert".into()])),
    )));
    let chunk = loaded(decode_flat(root));
    let encoded = encode(&chunk, 0, overworld());
    assert_eq!(
        biomes_of(&encoded, 0).list("palette").unwrap(),
        &vec![Tag::String("minecraft:desert".into())]
    );
}

#[test]
fn compound_palette_entries_read_leniently() {
    let mut root = flat_root();
    let Some(Tag::List(palette)) = block_states_mut(&mut root, -4).get_mut("palette") else {
        panic!("no palette");
    };
    // grass_block snowy=true (state 8), with an unknown property ignored.
    palette[3] = Tag::Compound(Compound::new().with("id", "minecraft:grass_block").with(
        "properties",
        Compound::new().with("snowy", "true").with("color", "red"),
    ));
    // dirt as a compound without properties: its default state.
    palette[2] = Tag::Compound(Compound::new().with("id", "dirt"));
    let chunk = loaded(decode_flat(root));
    assert_eq!(chunk.block(0, -61, 0), 8);
    assert_eq!(chunk.block(0, -63, 0), state("minecraft:dirt"));
    // Written back in the canonical form: a compound only for the non-default state.
    let encoded = encode(&chunk, 0, overworld());
    let palette = section_with_y(&encoded, -4)
        .compound("block_states")
        .unwrap()
        .list("palette")
        .unwrap();
    assert_eq!(palette[2], Tag::String("minecraft:dirt".into()));
    let snowy = palette[3].as_compound().unwrap();
    assert_eq!(snowy.string("id"), Some("minecraft:grass_block"));
    assert_eq!(
        snowy.compound("properties"),
        Some(&Compound::new().with("snowy", "true"))
    );
}

#[test]
fn duplicate_sections_last_one_wins() {
    let mut root = flat_root();
    let stone_section = Compound::new().with("Y", -2i8).with(
        "block_states",
        Compound::new().with("palette", Tag::List(vec!["minecraft:stone".into()])),
    );
    let Some(Tag::List(items)) = root.get_mut("sections") else {
        panic!("no sections");
    };
    items.push(Tag::Compound(stone_section));
    items.push(Tag::Int(4)); // not a compound: skipped
    let chunk = loaded(decode_flat(root));
    assert_eq!(chunk.block(5, -32, 5), state("minecraft:stone"));
    assert_eq!(chunk.sections()[2].non_air_count(), 4096);
}

// --- mutations: heightmaps ------------------------------------------------------------------

/// The 5138 fix drops a chunk's four stored heightmaps; the loaded chunk recomputes each one
/// (here the flat world's surface at y = 4 above the bottom), and the ones below the full
/// status are never read from the file at all.
#[test]
fn a_chunk_whose_heightmaps_the_upgrade_dropped_recomputes_them() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    with_version(GameVersion::V26_4, || {
        let mut root = flat_root_26_4();
        plank_anvil::upgrade::clear_heightmaps(&mut root);
        assert!(HeightmapKind::FINAL.iter().all(|kind| {
            root.compound("Heightmaps")
                .unwrap()
                .get(kind.nbt_name())
                .is_none()
        }));
        let chunk = loaded(decode_flat(root));
        for kind in HeightmapKind::FINAL {
            let map = chunk.heightmaps().get(kind).unwrap();
            assert_eq!(map.words().len(), 37, "{kind:?}");
            assert!((0..256).all(|i| map.get(i) == 4), "{kind:?}");
        }
        // Written back, the four are there again, freshly computed.
        let encoded = encode(&chunk, 0, overworld());
        for kind in HeightmapKind::FINAL {
            assert!(
                encoded
                    .compound("Heightmaps")
                    .unwrap()
                    .long_array(kind.nbt_name())
                    .is_some()
            );
        }
        // Below the full status the stored heightmaps are not kept: the terrain is replaced.
        let carry = not_full(decode_flat(
            flat_root_26_4().with("status", "minecraft:noise_biomes"),
        ));
        assert!(!carry.keep.contains_key("Heightmaps"));
    });
}

/// A world the official server upgraded lazily has a 26.4.1 `level.dat` and 26.4 chunks nobody
/// touched. Such a chunk loads, its stored final heightmaps (possibly wrong, which is what the
/// 5138 fix is about) are ignored and primed again, and a 26.3 chunk in that world is refused.
#[test]
fn a_5136_chunk_loads_with_recomputed_heightmaps_and_a_5023_chunk_is_refused() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    with_version(GameVersion::V26_4, || {
        let wrong = |root: &mut Compound| {
            let maps = root.compound_mut("Heightmaps").unwrap();
            for kind in HeightmapKind::FINAL {
                maps.insert(kind.nbt_name(), Tag::LongArray(vec![-1; 37]));
            }
            maps.insert("WORLD_SURFACE_WG", Tag::LongArray(vec![7; 37]));
        };
        let mut root = flat_root_26_4().with("DataVersion", 5136);
        wrong(&mut root);
        let chunk = loaded(decode_flat(root));
        for kind in HeightmapKind::FINAL {
            let map = chunk.heightmaps().get(kind).unwrap();
            assert!((0..256).all(|i| map.get(i) == 4), "{kind:?}");
        }
        // The `_WG` kinds are not touched by the fix and stay as stored.
        let wg = chunk
            .heightmaps()
            .get(HeightmapKind::WorldSurfaceWg)
            .unwrap();
        assert_eq!(wg.words(), [7u64; 37].as_slice());
        // Nothing changed, so nothing is saved; saving it later writes the right maps.
        assert!(!chunk.is_unsaved());
        let encoded = encode(&chunk, 0, overworld());
        assert_eq!(encoded.int("DataVersion"), Some(5141));
        assert!(
            encoded
                .compound("Heightmaps")
                .unwrap()
                .long_array("MOTION_BLOCKING")
                .is_some()
        );
        // From 5138 on the stored maps are trusted as they are.
        let mut current = flat_root_26_4().with("DataVersion", 5141);
        wrong(&mut current);
        let chunk = loaded(decode_flat(current));
        assert!(
            chunk
                .heightmaps()
                .get(HeightmapKind::MotionBlocking)
                .unwrap()
                .words()
                .iter()
                .all(|&word| word == u64::MAX)
        );
        // A 26.3 chunk, or one older than 26.4, is still refused.
        for version in [5023, 5135] {
            assert_eq!(
                decode_flat(flat_root_26_4().with("DataVersion", version)),
                ChunkLoadResult::Refused {
                    data_version: Some(version)
                }
            );
        }
    });
}

#[test]
fn heightmaps_of_the_wrong_length_are_reprimed() {
    let mut root = flat_root();
    let heightmaps = root.compound_mut("Heightmaps").unwrap();
    heightmaps.insert("MOTION_BLOCKING", Tag::LongArray(vec![-1; 36]));
    heightmaps.insert("OCEAN_FLOOR", Tag::IntArray(vec![0; 74]));
    heightmaps.remove("WORLD_SURFACE");
    heightmaps.insert("WORLD_SURFACE_WG", Tag::LongArray(vec![7; 37]));
    heightmaps.insert("NOT_A_HEIGHTMAP", Tag::LongArray(vec![1; 37]));
    let chunk = loaded(decode_flat(root));
    for kind in HeightmapKind::FINAL {
        let map = chunk.heightmaps().get(kind).unwrap();
        assert_eq!(map.words().len(), 37, "{kind:?}");
        assert!((0..256).all(|i| map.get(i) == 4), "{kind:?}");
    }
    // `_WG` kinds of the right length are kept verbatim; unknown names are dropped.
    let wg = chunk
        .heightmaps()
        .get(HeightmapKind::WorldSurfaceWg)
        .unwrap();
    assert_eq!(wg.words(), [7u64; 37].as_slice());
    let encoded = encode(&chunk, 0, overworld());
    let written = encoded.compound("Heightmaps").unwrap();
    assert_eq!(
        keys(written),
        [
            "WORLD_SURFACE_WG",
            "WORLD_SURFACE",
            "OCEAN_FLOOR",
            "MOTION_BLOCKING",
            "MOTION_BLOCKING_NO_LEAVES"
        ]
    );
    assert_eq!(
        written.long_array("WORLD_SURFACE_WG"),
        Some([7i64; 37].as_slice())
    );

    // A `_WG` kind of the wrong length is re-primed like vanilla does.
    let mut root = flat_root();
    root.compound_mut("Heightmaps")
        .unwrap()
        .insert("OCEAN_FLOOR_WG", Tag::LongArray(vec![7; 3]));
    let chunk = loaded(decode_flat(root));
    let wg = chunk.heightmaps().get(HeightmapKind::OceanFloorWg).unwrap();
    assert!((0..256).all(|i| wg.get(i) == 4));
    // No heightmaps at all: the FINAL kinds are primed.
    let mut root = flat_root();
    root.insert("Heightmaps", 5i32);
    let chunk = loaded(decode_flat(root));
    let stored: Vec<HeightmapKind> = chunk.heightmaps().iter().map(|(k, _)| k).collect();
    assert_eq!(stored, HeightmapKind::FINAL);
}

// --- mutations: block entities --------------------------------------------------------------

#[test]
fn block_entities_are_relocated_validated_and_packed_ones_kept() {
    let chest = |x: i32, y: i32, z: i32, name: &str| {
        Compound::new()
            .with("id", "minecraft:chest")
            .with("x", x)
            .with("y", y)
            .with("z", z)
            .with("CustomName", name)
    };
    let unknown = Compound::new()
        .with("id", "plugin:thing")
        .with("x", 1i32)
        .with("y", -60i32)
        .with("z", 1i32)
        .with("custom", 7i32);
    let no_id = Compound::new()
        .with("x", 2i32)
        .with("y", -60i32)
        .with("z", 2i32);
    let packed = chest(3, -60, 3, "packed").with("keepPacked", true);
    let list = vec![
        Tag::Compound(chest(20, -60, 3, "moved")),
        Tag::Compound(unknown),
        Tag::Compound(chest(4, -59, 3, "first")),
        Tag::Compound(chest(4, -59, 3, "second")),
        Tag::Compound(no_id),
        Tag::Compound(packed.clone()),
        Tag::Compound(chest(0, -60, 0, "short id").with("id", "chest")),
        // A chest on a barrel and a chest in the air: their blocks have no chest entity.
        Tag::Compound(chest(5, -60, 5, "on a barrel")),
        Tag::Compound(chest(6, -60, 6, "in the air")),
        Tag::Int(9),
    ];
    // The flat chunk with chests (and one barrel) where the live entities are.
    let mut chunk = classic_flat(ChunkPos::new(0, 0));
    for (x, y, z) in [
        (4, -60, 3),
        (4, -59, 3),
        (0, -60, 0),
        (1, -60, 1),
        (2, -60, 2),
    ] {
        chunk.set_block(x, y, z, state("minecraft:chest"));
    }
    chunk.set_block(5, -60, 5, state("minecraft:barrel"));
    let root = encode(&chunk, 0, overworld()).with("block_entities", Tag::List(list));
    let chunk = loaded(decode_flat(root));
    assert!(!chunk.is_unsaved(), "validation is what every load does");
    let entities = chunk.block_entities();
    assert_eq!(entities.live().len(), 3);
    let moved = entities.get(LocalPos { y: -60, z: 3, x: 4 }).unwrap();
    assert_eq!(moved.nbt.string("CustomName"), Some("moved"));
    let duplicate = entities.get(LocalPos { y: -59, z: 3, x: 4 }).unwrap();
    assert_eq!(duplicate.nbt.string("CustomName"), Some("second"));
    assert!(entities.get(LocalPos { y: -60, z: 0, x: 0 }).is_some());
    // Unknown and missing ids are dropped, like vanilla; packed compounds stay pending.
    assert_eq!(entities.pending(), std::slice::from_ref(&packed));

    let encoded = encode(&chunk, 0, overworld());
    let written: Vec<&Compound> = encoded
        .list("block_entities")
        .unwrap()
        .iter()
        .map(|t| t.as_compound().unwrap())
        .collect();
    assert_eq!(written.len(), 4);
    // Live first, in (y, z, x) order, with absolute coordinates in this chunk.
    let positions: Vec<(i32, i32, i32)> = written[..3]
        .iter()
        .map(|c| {
            (
                c.int("x").unwrap(),
                c.int("y").unwrap(),
                c.int("z").unwrap(),
            )
        })
        .collect();
    assert_eq!(positions, [(0, -60, 0), (4, -60, 3), (4, -59, 3)]);
    assert!(
        written[..3]
            .iter()
            .all(|c| c.get("keepPacked") == Some(&Tag::Byte(0)))
    );
    assert!(
        written[..3]
            .iter()
            .all(|c| c.string("id") == Some("minecraft:chest"))
    );
    // Every live entity saves its components, an empty compound when it has none (vanilla's
    // `saveWithoutMetadata`, M9b D23).
    assert!(
        written[..3]
            .iter()
            .all(|c| c.compound("components").is_some_and(Compound::is_empty))
    );
    // Then the pending one, verbatim.
    assert_eq!(written[3], &packed);
}

/// Block entity names resolve through the running version's registry: a known type loads
/// in both versions and an unknown one is dropped in both, as vanilla does.
#[test]
fn block_entity_types_follow_the_running_version() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        with_version(version, || {
            let mut chunk = classic_flat(ChunkPos::new(0, 0));
            chunk.set_block(4, -60, 3, state("minecraft:chest"));
            let list = vec![
                Tag::Compound(
                    Compound::new()
                        .with("id", "minecraft:chest")
                        .with("x", 4i32)
                        .with("y", -60i32)
                        .with("z", 3i32),
                ),
                Tag::Compound(
                    Compound::new()
                        .with("id", "plugin:thing")
                        .with("x", 1i32)
                        .with("y", -60i32)
                        .with("z", 1i32),
                ),
            ];
            let root = encode(&chunk, 0, overworld()).with("block_entities", Tag::List(list));
            let chunk = loaded(decode_flat(root));
            assert_eq!(chunk.block_entities().live().len(), 1, "{version:?}");
        });
    }
}

#[test]
fn paper_block_entities_all_pass_validation() {
    // Every block entity Paper saved sits on a block that has one of its type.
    for fixture in [
        "probe_be.full.0.0",
        "probe_be.full.1.0",
        "terrain.full.0.-8",
    ] {
        let root = fixture_root(fixture);
        let stored = root.list("block_entities").map_or(0, <[Tag]>::len);
        let chunk = load(fixture);
        let kept = chunk.block_entities().live().len() + chunk.block_entities().pending().len();
        assert_eq!(kept, stored, "{fixture}");
        assert!(stored > 0, "{fixture}");
    }
}

// --- mutations: light ------------------------------------------------------------------------

/// What an untrusted overworld chunk gets: no light at all, for the server's lighting step
/// (M8 D34).
fn unlit_light() -> plank_world::ChunkLight {
    plank_world::ChunkLight::null(overworld().section_count() + 2)
}

fn assert_untrusted_and_written_without_light_keys(root: Compound) {
    let chunk = loaded(decode_flat(root));
    assert_eq!(chunk.light().origin(), LightOrigin::Computed);
    assert_eq!(chunk.light(), &unlit_light());
    assert!(!chunk.is_unsaved());
    let encoded = encode(&chunk, 0, overworld());
    assert!(!encoded.contains_key("isLightOn"));
    assert!(!encoded.contains_key("starlight.light_version"));
    for section in sections(&encoded) {
        let y = section.byte("Y").unwrap();
        assert!(!section.contains_key("starlight.blocklight_state"), "Y {y}");
        assert!(!section.contains_key("starlight.skylight_state"), "Y {y}");
        assert!(!section.contains_key("BlockLight"), "Y {y}");
        assert!(!section.contains_key("SkyLight"), "Y {y}");
    }
}

#[test]
fn chunks_without_is_light_on_come_back_unlit() {
    let mut root = flat_root();
    root.remove("isLightOn");
    assert_untrusted_and_written_without_light_keys(root);
    let mut root = flat_root();
    root.insert("starlight.light_version", 9i32);
    assert_untrusted_and_written_without_light_keys(root);
}

#[test]
fn invalid_starlight_data_makes_the_light_untrusted() {
    // State 2 without its array.
    let mut root = flat_root();
    section_with_y_mut(&mut root, -4).remove("SkyLight");
    assert_untrusted_and_written_without_light_keys(root);
    // State 7.
    let mut root = flat_root();
    section_with_y_mut(&mut root, -3).insert("starlight.skylight_state", 7i32);
    assert_untrusted_and_written_without_light_keys(root);
    // An array of the wrong length.
    let mut root = flat_root();
    section_with_y_mut(&mut root, -3).insert("SkyLight", Tag::ByteArray(vec![0; 2047]));
    assert_untrusted_and_written_without_light_keys(root);
    // A section beyond the light sections that states light (Paper indexes its nibble arrays
    // with it and fails); one without states, or with a negative one, is harmless.
    let far_section = |state: i32| {
        let mut root = flat_root();
        let Some(Tag::List(items)) = root.get_mut("sections") else {
            panic!("no sections");
        };
        items.push(Tag::Compound(
            Compound::new()
                .with("Y", 30i8)
                .with("starlight.blocklight_state", state)
                .with("BlockLight", Tag::ByteArray(vec![0x11; 2048])),
        ));
        root
    };
    assert_untrusted_and_written_without_light_keys(far_section(2));
    let chunk = loaded(decode_flat(far_section(-1)));
    assert_eq!(chunk.light().origin(), LightOrigin::Trusted);
}

// --- carry-through ---------------------------------------------------------------------------

#[test]
fn unknown_root_and_section_keys_survive() {
    let plugin = Compound::new().with("nested", Tag::List(vec![Tag::Int(1), Tag::Int(2)]));
    let mut root = flat_root().with("zzz_plugin", plugin.clone());
    section_with_y_mut(&mut root, -4).insert("custom_key", "kept");
    section_with_y_mut(&mut root, -5).insert("below", 1i8);
    let Some(Tag::List(items)) = root.get_mut("sections") else {
        panic!("no sections");
    };
    // A section outside the light range with only unknown keys.
    items.push(Tag::Compound(
        Compound::new().with("Y", 40i8).with("far", 2i32),
    ));
    let chunk = loaded(decode_flat(root));
    assert_eq!(chunk.carried().root().compound("zzz_plugin"), Some(&plugin));
    assert_eq!(
        chunk.carried().section(-4),
        Some(&Compound::new().with("custom_key", "kept"))
    );
    let encoded = encode(&chunk, 0, overworld());
    assert_eq!(encoded.compound("zzz_plugin"), Some(&plugin));
    assert_eq!(
        section_with_y(&encoded, -4).string("custom_key"),
        Some("kept")
    );
    assert_eq!(section_with_y(&encoded, -5).byte("below"), Some(1));
    assert_eq!(
        section_with_y(&encoded, 40),
        &Compound::new().with("far", 2i32).with("Y", 40i8)
    );
    // Sections stay in ascending Y order.
    let ys: Vec<i8> = sections(&encoded)
        .iter()
        .map(|s| s.byte("Y").unwrap())
        .collect();
    assert!(ys.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn owned_keys_in_carried_data_never_override_the_codec() {
    // A chunk whose carried data claims owned keys (only possible when built by hand).
    let mut chunk = classic_flat(ChunkPos::new(1, 1));
    let carry = ProtoCarry {
        status: "minecraft:empty".to_owned(),
        inhabited_time: 0,
        keep: Compound::new()
            .with("DataVersion", 1i32)
            .with("isLightOn", true)
            .with("Status", "minecraft:empty"),
    };
    chunk.adopt_proto(&carry);
    let encoded = encode(&chunk, 0, overworld());
    assert_eq!(encoded.int("DataVersion"), Some(5023));
    assert_eq!(encoded.string("Status"), Some("minecraft:full"));
    assert!(!encoded.contains_key("isLightOn"));
}

// --- decode never panics ---------------------------------------------------------------------

/// A small deterministic generator (xorshift64*), so failures reproduce from the seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        let n = u64::try_from(n.max(1)).unwrap();
        usize::try_from(self.next() % n).unwrap()
    }

    fn pick<T: Clone>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())].clone()
    }

    fn int(&mut self) -> i32 {
        let interesting = [
            0,
            1,
            -1,
            2,
            3,
            4,
            7,
            10,
            15,
            16,
            -5,
            -4,
            19,
            20,
            255,
            256,
            5015,
            5016,
            5023,
            5024,
            i32::MIN,
            i32::MAX,
        ];
        if self.below(3) == 0 {
            i32::from_ne_bytes(self.next().to_ne_bytes()[..4].try_into().unwrap())
        } else {
            self.pick(&interesting)
        }
    }
}

const KEYS: [&str; 34] = [
    "DataVersion",
    "xPos",
    "zPos",
    "Status",
    "sections",
    "isLightOn",
    "starlight.light_version",
    "block_entities",
    "Heightmaps",
    "InhabitedTime",
    "structures",
    "Y",
    "block_states",
    "biomes",
    "palette",
    "data",
    "BlockLight",
    "SkyLight",
    "starlight.blocklight_state",
    "starlight.skylight_state",
    "id",
    "x",
    "y",
    "z",
    "keepPacked",
    "properties",
    "WORLD_SURFACE",
    "MOTION_BLOCKING",
    "OCEAN_FLOOR_WG",
    "ChunkBukkitValues",
    "PostProcessing",
    "",
    "unknown",
    "snowy",
];

const STRINGS: [&str; 14] = [
    "minecraft:full",
    "full",
    "FULL",
    "minecraft:terrain",
    "minecraft:stone",
    "minecraft:air",
    "minecraft:plains",
    "minecraft:chest",
    "minecraft:grass_block",
    "true",
    "",
    "x:y:z",
    "minecraft:unknown_thing",
    "\u{0}\u{FFFF}",
];

fn random_tag(rng: &mut Rng, depth: usize) -> Tag {
    let kind = if depth > 3 {
        rng.below(8)
    } else {
        rng.below(12)
    };
    match kind {
        0 => Tag::Byte(i8::from_ne_bytes([rng.next().to_ne_bytes()[0]])),
        1 => Tag::Short(i16::from_ne_bytes(
            rng.next().to_ne_bytes()[..2].try_into().unwrap(),
        )),
        2 => Tag::Int(rng.int()),
        3 => Tag::Long(i64::from(rng.int())),
        4 => Tag::Float(rng.pick(&[0.0, -1.5, f32::NAN, f32::INFINITY, 1e30])),
        5 => Tag::Double(rng.pick(&[0.0, 2.5, f64::NAN, f64::NEG_INFINITY])),
        6 => Tag::String(rng.pick(&STRINGS).to_owned()),
        7 => {
            let len = rng.pick(&[0usize, 1, 2047, 2048, 2049, 7]);
            Tag::ByteArray((0..len).map(|i| i8::try_from(i % 100).unwrap()).collect())
        }
        8 => {
            let len = rng.below(4);
            Tag::List((0..len).map(|_| random_tag(rng, depth + 1)).collect())
        }
        9 => {
            let mut compound = Compound::new();
            for _ in 0..rng.below(4) {
                compound.insert(rng.pick(&KEYS), random_tag(rng, depth + 1));
            }
            Tag::Compound(compound)
        }
        10 => Tag::IntArray((0..rng.below(5)).map(|_| rng.int()).collect()),
        _ => {
            let len = rng.pick(&[0usize, 1, 2, 4, 36, 37, 255, 256, 342, 7]);
            let fill = i64::from_ne_bytes(rng.next().to_ne_bytes());
            Tag::LongArray(vec![fill; len])
        }
    }
}

/// Applies one random change somewhere inside `tag`.
fn mutate(tag: &mut Tag, rng: &mut Rng, depth: usize) {
    let descend = depth < 8 && rng.below(3) != 0;
    match tag {
        Tag::Compound(compound) => {
            let keys: Vec<String> = compound.iter().map(|(k, _)| k.to_owned()).collect();
            if descend && !keys.is_empty() {
                let key = rng.pick(&keys);
                if let Some(child) = compound.get_mut(&key) {
                    mutate(child, rng, depth + 1);
                }
                return;
            }
            match rng.below(3) {
                0 if !keys.is_empty() => {
                    compound.remove(&rng.pick(&keys));
                }
                1 if !keys.is_empty() => {
                    let key = rng.pick(&keys);
                    compound.insert(key, random_tag(rng, depth));
                }
                _ => {
                    compound.insert(rng.pick(&KEYS), random_tag(rng, depth));
                }
            }
        }
        Tag::List(items) => {
            if descend && !items.is_empty() {
                let index = rng.below(items.len());
                mutate(&mut items[index], rng, depth + 1);
                return;
            }
            match rng.below(4) {
                0 if !items.is_empty() => {
                    items.remove(rng.below(items.len()));
                }
                1 if items.len() > 1 => {
                    let (a, b) = (rng.below(items.len()), rng.below(items.len()));
                    items.swap(a, b);
                }
                2 if !items.is_empty() => {
                    let index = rng.below(items.len());
                    items[index] = random_tag(rng, depth);
                }
                _ => items.push(random_tag(rng, depth)),
            }
        }
        Tag::LongArray(values) if rng.below(2) == 0 => {
            if values.is_empty() || rng.below(2) == 0 {
                values.push(-1);
            } else {
                values.pop();
            }
        }
        Tag::ByteArray(values) if rng.below(2) == 0 => {
            values.truncate(rng.below(values.len() + 1));
        }
        other => *other = random_tag(rng, depth),
    }
}

/// Decodes, and re-encodes whatever loads; nothing may panic. The re-encoded chunk must load
/// again with the same blocks, biomes and block entities (palettes may be repacked and
/// block-entity compounds normalised, so those are compared by value). Returns whether the
/// root loaded as a FULL chunk.
fn exercise(root: Compound, slot: ChunkPos, dimension: &'static DimensionType) -> bool {
    let context = ctx(dimension);
    let ChunkLoadResult::Loaded(chunk) = decode_chunk(root, slot, &context) else {
        return false;
    };
    assert!(!chunk.is_unsaved());
    let encoded = encode_chunk(&chunk, 1, &context).unwrap();
    let Ok(bytes) = plank_nbt::to_file_bytes("", &encoded) else {
        // Only carried strings over 65535 bytes can fail here; the worker reports `Encode`.
        return true;
    };
    let (_, reparsed) = plank_nbt::from_file_bytes(&bytes).unwrap();
    let again = loaded(decode_chunk(reparsed, slot, &context));
    for (a, b) in again.sections().iter().zip(chunk.sections()) {
        assert!((0..4096).all(|i| a.blocks().get(i) == b.blocks().get(i)));
        assert!((0..64).all(|i| a.biomes().get(i) == b.biomes().get(i)));
        assert_eq!(a.non_air_count(), b.non_air_count());
    }
    let live = |c: &Chunk| -> Vec<(LocalPos, u32)> {
        c.block_entities()
            .live()
            .iter()
            .map(|(pos, entity)| (*pos, entity.kind))
            .collect()
    };
    assert_eq!(live(&again), live(&chunk));
    assert_eq!(
        again.block_entities().pending().len(),
        chunk.block_entities().pending().len()
    );
    // Every carried key survives (the codec may add its defaults for missing ones).
    for (key, _) in chunk.carried().root().iter() {
        assert!(again.carried().root().contains_key(key), "{key}");
    }
    true
}

#[test]
fn decode_never_panics_on_mutated_fixtures() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let fixtures: Vec<&str> = FULL_FIXTURES
        .iter()
        .chain(PROTO_FIXTURES.iter())
        .copied()
        .collect();
    let (mut runs, mut full) = (0usize, 0usize);
    for fixture in fixtures {
        let original = Tag::Compound(fixture_root(fixture));
        for _ in 0..60 {
            let mut tag = original.clone();
            for _ in 0..=rng.below(4) {
                mutate(&mut tag, &mut rng, 0);
            }
            let Tag::Compound(root) = tag else {
                continue;
            };
            // Keep most mutants past the gate and the status check, so the deep paths run.
            let root = if rng.below(4) == 0 {
                root
            } else {
                root.with("DataVersion", 5023i32)
                    .with("Status", "minecraft:full")
            };
            runs += 1;
            full += usize::from(exercise(root, slot_of(fixture), dimension_of(fixture)));
        }
    }
    // Most mutants must get past the gate and the status, or the deep paths would not run.
    assert!(full * 3 > runs, "only {full} of {runs} mutants loaded");
}

#[test]
fn decode_never_panics_on_random_roots() {
    let mut rng = Rng(0xD1B5_4A32_D192_ED03);
    let dimensions = [
        overworld(),
        dimension_type("minecraft:the_nether").unwrap(),
        dimension_type("minecraft:the_end").unwrap(),
    ];
    let mut full = 0usize;
    for _ in 0..2000 {
        let mut root = Compound::new();
        for _ in 0..rng.below(10) {
            root.insert(rng.pick(&KEYS), random_tag(&mut rng, 0));
        }
        if rng.below(2) == 0 {
            root.insert("DataVersion", 5023i32);
            root.insert("Status", "minecraft:full");
        }
        let slot = ChunkPos::new(rng.int(), rng.int());
        full += usize::from(exercise(root, slot, rng.pick(&dimensions)));
    }
    assert!(full > 200, "only {full} random roots loaded");
}

#[test]
fn post_processing_marks_are_written_and_read_back() {
    let pos = ChunkPos::new(2, -3);
    let mut chunk = classic_flat(pos);
    chunk.mark_post_processing(1, 70, 2);
    chunk.mark_post_processing(15, -64, 15);
    chunk.mark_post_processing(1, 70, 2);
    let root = encode(&chunk, 100, overworld());
    let Some(Tag::List(lists)) = root.get("PostProcessing") else {
        panic!("PostProcessing is a list");
    };
    assert_eq!(lists.len(), overworld().section_count());
    // Section 0 is y -64..-49; section 8 is y 64..79; packed as x | y << 4 | z << 8.
    assert_eq!(lists[0], Tag::List(vec![Tag::Short(0x0f | (15 << 8))]));
    assert_eq!(
        lists[8],
        Tag::List(vec![
            Tag::Short(1 | (6 << 4) | (2 << 8)),
            Tag::Short(1 | (6 << 4) | (2 << 8)),
        ])
    );
    let mut decoded = loaded(decode_as_at(root.clone(), pos));
    assert_eq!(decoded.post_processing(), chunk.post_processing());
    assert_eq!(
        encode(&decoded, 100, overworld()).get("PostProcessing"),
        root.get("PostProcessing")
    );
    // Once processed, a save writes empty lists again.
    let taken = decoded.take_post_processing();
    assert!(!taken.is_empty());
    assert!(decoded.post_processing().is_empty());
    let cleared = encode(&decoded, 100, overworld());
    let Some(Tag::List(lists)) = cleared.get("PostProcessing") else {
        panic!("PostProcessing is a list");
    };
    assert!(lists.iter().all(|l| *l == Tag::List(Vec::new())));
}

fn decode_as_at(root: Compound, pos: ChunkPos) -> ChunkLoadResult {
    decode_chunk(root, pos, &ctx(overworld()))
}

// --- 26.4 mode: the same chunk in the 26.4 stored form ---------------------------------------

/// The 26.4 stored form of the flat fixture: `status` instead of `Status`, `DataVersion` 5141.
fn flat_root_26_4() -> Compound {
    let mut root = flat_root();
    root.remove("Status");
    root.insert("status", Tag::from("minecraft:full"));
    root.insert("DataVersion", 5141i32);
    root
}

#[test]
fn version_26_4_reads_and_writes_the_26_4_chunk_form() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    with_version(GameVersion::V26_4, || {
        let mut root = flat_root_26_4();
        root.insert(
            "retrogen",
            Compound::new().with("target_status", "minecraft:full"),
        );
        section_with_y_mut(&mut root, -4).insert(
            "noise_biomes",
            Compound::new().with("palette", Tag::List(vec![Tag::from("minecraft:plains")])),
        );
        let chunk = loaded(decode_flat(root));
        let encoded = encode(&chunk, 1, overworld());
        assert_eq!(encoded.int("DataVersion"), Some(5141));
        assert_eq!(encoded.string("status"), Some("minecraft:full"));
        assert!(!encoded.contains_key("Status"));
        assert_eq!(
            encoded
                .compound("retrogen")
                .and_then(|c| c.string("target_status")),
            Some("minecraft:full")
        );
        assert!(section_with_y(&encoded, -4).contains_key("noise_biomes"));
        // The noise-biome status is a proto status in 26.4.
        let carry = not_full(decode_flat(
            flat_root_26_4().with("status", "minecraft:noise_biomes"),
        ));
        assert_eq!(carry.status, "minecraft:noise_biomes");
    });
}

/// The older kept form (`minecraft:biomes`) is read as the kept form, but written at
/// `minecraft:features`: the status the official server continues from without running the
/// terrain step again. Without a retrogen record `biomes` is never written.
#[test]
fn the_older_biomes_kept_form_writes_features() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    with_version(GameVersion::V26_4, || {
        let record = || {
            Compound::new()
                .with("target_status", "minecraft:full")
                .with(
                    "statuses_to_rerun",
                    Tag::List(vec![Tag::from("minecraft:biomes")]),
                )
        };
        let mut root = flat_root_26_4();
        root.insert("status", "minecraft:biomes");
        root.insert("retrogen", record());
        let chunk = loaded(decode_flat(root));
        let encoded = encode(&chunk, 1, overworld());
        assert_eq!(encoded.string("status"), Some("minecraft:features"));
        assert!(encoded.compound("retrogen").is_some());

        // A chunk carrying `biomes` without a retrogen record is written as a full chunk.
        let mut chunk = loaded(decode_flat(flat_root_26_4()));
        chunk
            .carried_mut()
            .insert_root("status", "minecraft:biomes");
        let encoded = encode(&chunk, 1, overworld());
        assert_eq!(encoded.string("status"), Some("minecraft:full"));
    });
}

#[test]
fn version_26_4_gate_and_status_key() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    with_version(GameVersion::V26_4, || {
        // Only the 26.4 release is read; a 26.3 chunk must be upgraded first.
        assert_eq!(
            decode_flat(flat_root_26_4().with("DataVersion", 5023)),
            ChunkLoadResult::Refused {
                data_version: Some(5023)
            }
        );
        // The 26.3 key is never silently read as empty in 26.4 mode.
        let mut root = flat_root_26_4();
        root.remove("status");
        root.insert("Status", Tag::from("minecraft:full"));
        corrupt(decode_flat(root));
        // 26.3 mode keeps the 26.3 key and the 26.3 version.
        with_version(GameVersion::V26_3, || {
            let encoded = encode(&loaded(decode_flat(flat_root())), 1, overworld());
            assert_eq!(encoded.int("DataVersion"), Some(5023));
            assert_eq!(encoded.string("Status"), Some("minecraft:full"));
            assert!(!encoded.contains_key("status"));
        });
    });
}

/// A biome only 26.4 has is unknown to a 26.3 session: the section loads as plains, the
/// problem is logged by the section reader, and the stored container is kept as it was read.
#[test]
fn a_biome_only_26_4_has_is_unknown_in_26_3() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    let raw = Compound::new().with("palette", Tag::List(vec![Tag::from("minecraft:ice_caves")]));
    with_version(GameVersion::V26_3, || {
        let mut root = flat_root();
        section_with_y_mut(&mut root, 0).insert("biomes", raw.clone());
        let chunk = loaded(decode_flat(root));
        assert_eq!(chunk.sections()[4].biomes().get(0), plains());
        let encoded = encode(&chunk, 0, overworld());
        assert_eq!(biomes_of(&encoded, 0), &raw);
    });
    with_version(GameVersion::V26_4, || {
        let mut root = flat_root_26_4();
        section_with_y_mut(&mut root, 0).insert("biomes", raw);
        let chunk = loaded(decode_flat(root));
        assert_eq!(
            chunk.sections()[4].biomes().get(0),
            biome_id("minecraft:ice_caves")
        );
    });
}

#[test]
fn a_retrogen_chunk_is_never_loaded_as_content() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    with_version(GameVersion::V26_4, || {
        for status in [
            "minecraft:empty",
            "minecraft:structure_starts",
            "minecraft:noise_biomes",
            "minecraft:terrain",
        ] {
            let mut root = flat_root_26_4();
            root.insert("status", status);
            root.insert(
                "retrogen",
                Compound::new().with("target_status", "minecraft:full"),
            );
            assert_eq!(
                decode_flat(root),
                ChunkLoadResult::PendingUpgrade(plank_ports::PendingUpgrade::Retrogen),
                "{status}"
            );
        }
        // The record is there but unreadable: still protected.
        let mut root = flat_root_26_4();
        root.insert("status", "minecraft:terrain");
        root.insert("retrogen", 7i32);
        assert_eq!(
            decode_flat(root),
            ChunkLoadResult::PendingUpgrade(plank_ports::PendingUpgrade::Retrogen)
        );
        // A complete chunk is read: a leftover record on a FULL chunk is not pending work.
        let mut root = flat_root_26_4();
        root.insert("retrogen", Compound::new());
        loaded(decode_flat(root));
    });
}

#[test]
fn a_4096_entry_biome_container_loads_in_26_4() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;
    plank_mojang::testing::install_registries().expect("official server jar");

    with_version(GameVersion::V26_4, || {
        let plains = plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .unwrap()
            .id_of("minecraft:plains")
            .unwrap();
        let desert = plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .unwrap()
            .id_of("minecraft:desert")
            .unwrap();
        let mut root = flat_root_26_4();
        // 4096 entries at 1 bit: the lower half plains, the upper half desert.
        let mut words = vec![0i64; 64];
        for word in words.iter_mut().skip(32) {
            *word = -1;
        }
        section_with_y_mut(&mut root, -4).insert(
            "biomes",
            Compound::new()
                .with(
                    "palette",
                    Tag::List(vec![
                        Tag::from("minecraft:plains"),
                        Tag::from("minecraft:desert"),
                    ]),
                )
                .with("data", Tag::LongArray(words)),
        );
        let chunk = loaded(decode_flat(root));
        // Reading biomes never makes the heightmaps stale.
        assert!(!chunk.heightmaps_stale());
        let section = &chunk.sections()[0];
        assert_eq!(section.biome_kind(), ContainerKind::BlockBiomes);
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    let expected = if y < 8 { plains } else { desert };
                    assert_eq!(section.biome_at(x, y, z), expected, "{x} {y} {z}");
                }
            }
        }
    });
}

#[test]
fn a_64_cell_biome_container_in_26_4_is_a_pending_upgrade() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    with_version(GameVersion::V26_4, || {
        let mut root = flat_root_26_4();
        // The pre-26.4 form: 64 cells at 1 bit, one long.
        section_with_y_mut(&mut root, -4).insert(
            "biomes",
            Compound::new()
                .with(
                    "palette",
                    Tag::List(vec![
                        Tag::from("minecraft:plains"),
                        Tag::from("minecraft:desert"),
                    ]),
                )
                .with("data", Tag::LongArray(vec![0i64; 1])),
        );
        assert_eq!(
            decode_flat(root),
            ChunkLoadResult::PendingUpgrade(plank_ports::PendingUpgrade::NoiseBiomes)
        );
    });
}

#[test]
fn a_single_biome_section_with_leftover_data_still_loads_in_26_3() {
    // One palette entry is valid with a data array beside it: `from_disk` ignores the data.
    let mut root = flat_root();
    section_with_y_mut(&mut root, -4).insert(
        "biomes",
        Compound::new()
            .with("palette", Tag::List(vec![Tag::from("minecraft:plains")]))
            .with("data", Tag::LongArray(vec![0i64; 64])),
    );
    loaded(decode_flat(root));
}

#[test]
fn a_damaged_26_3_biome_container_is_corrupt_not_pending() {
    // A 4096-entry-shaped container is not a 26.3 pending upgrade: it is damage.
    let mut root = flat_root();
    section_with_y_mut(&mut root, -4).insert(
        "biomes",
        Compound::new()
            .with(
                "palette",
                Tag::List(vec![
                    Tag::from("minecraft:plains"),
                    Tag::from("minecraft:desert"),
                ]),
            )
            .with("data", Tag::LongArray(vec![0i64; 64])),
    );
    corrupt(decode_flat(root));
}

#[test]
fn a_4096_entry_biome_container_is_recognized_for_every_palette_width() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;
    plank_mojang::testing::install_registries().expect("official server jar");

    with_version(GameVersion::V26_4, || {
        let registry = plank_data::registry::synced_registry("minecraft:worldgen/biome").unwrap();
        // (palette entries, longs of 4096 entries): an entry never crosses two longs, so the
        // count is ceil(4096 / floor(64 / bits)), not 4096 * bits / 64.
        for (entries, longs) in [
            (2, 64),
            (3, 128),
            (5, 196),
            (9, 256),
            (17, 342),
            (33, 410),
            (65, 456),
        ] {
            let palette = Tag::List(
                (0..entries)
                    .map(|index| Tag::from(registry.entry(index).unwrap()))
                    .collect(),
            );
            let mut root = flat_root_26_4();
            section_with_y_mut(&mut root, -4).insert(
                "biomes",
                Compound::new()
                    .with("palette", palette)
                    .with("data", Tag::LongArray(vec![0i64; longs])),
            );
            let chunk = loaded(decode_flat(root));
            assert_eq!(
                chunk.sections()[0].biome_kind(),
                ContainerKind::BlockBiomes,
                "{entries} palette entries"
            );
        }
    });
}

#[test]
fn a_wrong_length_in_26_4_is_left_to_from_disk() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    with_version(GameVersion::V26_4, || {
        let mut root = flat_root_26_4();
        section_with_y_mut(&mut root, -4).insert(
            "biomes",
            Compound::new()
                .with(
                    "palette",
                    Tag::List(vec![
                        Tag::from("minecraft:plains"),
                        Tag::from("minecraft:desert"),
                    ]),
                )
                // Neither the 64-entry nor the 4096-entry length: from_disk decides.
                .with("data", Tag::LongArray(vec![0i64; 5])),
        );
        corrupt(decode_flat(root));
    });
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one line per readability case, in a table"
)]
fn the_creature_pass_follows_a_readable_retrogen() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    let record = |keys: &[(&str, Tag)]| {
        let mut compound = Compound::new();
        for (key, value) in keys {
            compound.insert(*key, value.clone());
        }
        Tag::Compound(compound)
    };
    let full = Tag::from("minecraft:full");
    let cases: Vec<(Tag, bool)> = vec![
        // Readable: the pass does not run.
        (
            record(&[
                ("target_status", full.clone()),
                (
                    "statuses_to_rerun",
                    Tag::List(vec![Tag::from("minecraft:biomes")]),
                ),
            ]),
            false,
        ),
        // `missing_bedrock` is read leniently: still readable.
        (
            record(&[
                ("target_status", full.clone()),
                ("statuses_to_rerun", Tag::List(vec![])),
                ("missing_bedrock", Tag::Int(5)),
            ]),
            false,
        ),
        // Unreadable: the pass runs.
        (record(&[]), true),
        (
            record(&[("target_status", Tag::from("minecraft:empty"))]),
            true,
        ),
        (
            record(&[("target_status", Tag::from("minecraft:nope"))]),
            true,
        ),
        (record(&[("target_status", full.clone())]), true),
        (
            record(&[
                ("target_status", full.clone()),
                ("statuses_to_rerun", Tag::Int(5)),
            ]),
            true,
        ),
        (
            record(&[
                ("target_status", full.clone()),
                (
                    "statuses_to_rerun",
                    Tag::List(vec![Tag::from("minecraft:empty")]),
                ),
            ]),
            true,
        ),
        (
            record(&[
                ("target_status", full.clone()),
                (
                    "statuses_to_rerun",
                    Tag::List(vec![Tag::from("minecraft:nope")]),
                ),
            ]),
            true,
        ),
        // NbtOps reads a boolean from any number.
        (
            record(&[
                ("target_status", full.clone()),
                ("statuses_to_rerun", Tag::List(vec![])),
                ("has_below_zero_retrogen", Tag::Int(5)),
            ]),
            false,
        ),
        (
            record(&[
                ("target_status", full.clone()),
                ("statuses_to_rerun", Tag::List(vec![])),
                ("has_below_zero_retrogen", Tag::from("yes")),
            ]),
            true,
        ),
    ];
    with_version(GameVersion::V26_4, || {
        for (retrogen, pass) in &cases {
            let mut root = flat_root_26_4();
            root.insert("status", "minecraft:light");
            root.insert("retrogen", retrogen.clone());
            assert_eq!(
                loaded(decode_flat(root)).creature_pass_pending(),
                *pass,
                "{retrogen:?}"
            );
        }
        // 26.4 looks only at `retrogen`: a 26.3 record is ignored.
        let mut root = flat_root_26_4();
        root.insert("status", "minecraft:light");
        root.insert(
            BELOW_ZERO_KEY,
            record(&[
                ("target_status", full.clone()),
                (
                    "statuses_to_rerun",
                    Tag::List(vec![Tag::from("minecraft:biomes")]),
                ),
            ]),
        );
        assert!(loaded(decode_flat(root)).creature_pass_pending());
    });
    with_version(GameVersion::V26_3, || {
        // 26.3 looks only at `below_zero_retrogen`.
        let mut root = flat_root();
        root.insert("Status", "minecraft:light");
        root.insert(
            "below_zero_retrogen",
            record(&[
                ("target_status", full.clone()),
                (
                    "statuses_to_rerun",
                    Tag::List(vec![Tag::from("minecraft:biomes")]),
                ),
            ]),
        );
        assert!(!loaded(decode_flat(root)).creature_pass_pending());
        let mut root = flat_root();
        root.insert("Status", "minecraft:light");
        root.insert(
            "retrogen",
            record(&[
                ("target_status", full),
                (
                    "statuses_to_rerun",
                    Tag::List(vec![Tag::from("minecraft:biomes")]),
                ),
            ]),
        );
        assert!(loaded(decode_flat(root)).creature_pass_pending());
    });
}

/// The 26.3 retrogen key.
const BELOW_ZERO_KEY: &str = "below_zero_retrogen";
