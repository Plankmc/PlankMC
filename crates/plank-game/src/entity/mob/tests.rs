//! MB's suite (M11a design §5): the mobdata golden digest (`A` lines for every mob type, `S`
//! lines for the six reference mobs × easy, normal, hard × seeds 0–5 with the `lr`/`mr` draw
//! fingerprints), the NBT round trip of the six, the constructor draw order, the `entity.spawn`
//! hook and `hurt_stored` on a cow.
//!
//! The digest (design D18) holds one line per golden line, `<key> <first 8 bytes of SHA-256 of
//! the normalised line>`. Normalising masks `EggLayTime` and `scute_time`: the oracle draws
//! them in the constructor before it seeds the mob random, so they are not reproducible.
//! Plank's side also leaves out what vanilla's `saveWithoutId` has no key for (`id`, `UUID`
//! as the oracle removes it, Paper's `Bukkit.*` and `Paper.*` keys). With
//! `PLANK_M11_ORACLE_DIR` set to a folder holding `mobdata.txt`, a mismatch prints both full
//! lines; `PLANK_M11_WRITE_DIGEST=1` with the ignored writer prints and writes the digest from
//! that text.

use std::f32::consts::TAU;
use std::fmt::Write as _;
use std::sync::Arc;

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, ChunkPos, Vec3};
use sha2::{Digest, Sha256};

use super::spawn::{self, SpawnGroupData};
use super::{Mob, living};
use crate::entity::data::DataValue;
use crate::entity::events::EntityEvent;
use crate::entity::nbt::{Decoded, decode_with, encode};
use crate::entity::{Entity, EntityKind, EntityRef, RemovalReason};
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::hooks::{HookId, Observed, SpawnReason};
use crate::living::damage::DamageSource;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;
use crate::world::difficulty::DifficultyInstance;
use crate::world::memory::MemoryWorld;

/// The committed digest of the mobdata golden.
const DIGEST: &str = include_str!("../ai/testdata/mobdata.digest");
/// The committed digest of the M11b placement and single-position spawn golden.
const SPAWN_DIGEST: &str = include_str!("../ai/testdata/spawn.digest");

/// The six reference mobs.
const SIX: [&str; 6] = ["armadillo", "chicken", "cow", "husk", "skeleton", "zombie"];
/// The M11b fish whose `S` lines are checked too (FI).
const FISH: [&str; 4] = ["cod", "salmon", "pufferfish", "tropical_fish"];
/// M11b WPS's mobs, whose `S` lines are checked too.
const WPS: [&str; 3] = ["pig", "sheep", "witch"];
const DIFFICULTIES: [(&str, i32); 3] = [("easy", 1), ("normal", 2), ("hard", 3)];

// =============================================================================================
// Canonical text
// =============================================================================================

/// Java's `Tag.toString` with compound keys sorted (the oracle's `MobSupport.canon`).
fn canon(tag: &Tag) -> String {
    use plank_items::ops::{java_double_string, java_float_string};
    match tag {
        Tag::Compound(compound) => canon_compound(compound),
        Tag::List(list) => format!("[{}]", list.iter().map(canon).collect::<Vec<_>>().join(",")),
        Tag::Byte(v) => format!("{v}b"),
        Tag::Short(v) => format!("{v}s"),
        Tag::Int(v) => format!("{v}"),
        Tag::Long(v) => format!("{v}L"),
        Tag::Float(v) => format!("{}f", java_float_string(*v)),
        Tag::Double(v) => format!("{}d", java_double_string(*v)),
        Tag::String(s) => quote(s),
        Tag::ByteArray(values) => format!(
            "[B;{}]",
            values
                .iter()
                .map(|v| format!("{v}B"))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Tag::IntArray(values) => format!(
            "[I;{}]",
            values
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Tag::LongArray(values) => format!(
            "[L;{}]",
            values
                .iter()
                .map(|v| format!("{v}L"))
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

pub(super) fn canon_compound(compound: &Compound) -> String {
    let mut keys: Vec<&str> = compound.iter().map(|(k, _)| k).collect();
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let parts: Vec<String> = keys
        .iter()
        .filter_map(|k| compound.get(k).map(|v| format!("{k}:{}", canon(v))))
        .collect();
    format!("{{{}}}", parts.join(","))
}

/// `StringTag.quoteAndEscape`: double quotes unless the text holds one (then single quotes),
/// backslashes and the chosen quote escaped.
fn quote(text: &str) -> String {
    let q = if text.contains('"') && !text.contains('\'') {
        '\''
    } else {
        '"'
    };
    let mut out = String::from(q);
    for c in text.chars() {
        if c == '\\' || c == q {
            out.push('\\');
        }
        out.push(c);
    }
    out.push(q);
    out
}

/// Masks the values drawn before the oracle seeds the mob random.
fn normalise(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = ["EggLayTime:", "scute_time:"]
        .iter()
        .filter_map(|key| rest.find(key).map(|i| (i, key.len())))
        .min()
    {
        let (i, len) = at;
        out.push_str(&rest[..i + len]);
        out.push('*');
        rest = rest[i + len..].trim_start_matches(|c: char| c.is_ascii_digit());
    }
    out.push_str(rest);
    out
}

/// The digest of one golden line.
pub(super) fn digest(line: &str) -> String {
    let hash = Sha256::digest(normalise(line).as_bytes());
    hash[..8].iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The key of a golden line: `A <type>` or `S <type> <difficulty> <seed>`.
fn key(line: &str) -> Option<String> {
    let parts: Vec<&str> = line.split(' ').collect();
    match parts.first() {
        Some(&"A") => Some(parts.get(..2)?.join(" ")),
        Some(&"S")
            if SIX.contains(parts.get(1)?)
                || FISH.contains(parts.get(1)?)
                || WPS.contains(parts.get(1)?) =>
        {
            Some(parts.get(..4)?.join(" "))
        }
        _ => None,
    }
}

pub(super) fn hex_f32(v: f32) -> String {
    format!("{:x}", v.to_bits())
}

fn hex_f64(v: f64) -> String {
    format!("{:x}", v.to_bits())
}

// =============================================================================================
// Plank's lines
// =============================================================================================

fn type_id(path: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{path}"))
        .unwrap_or_else(|| panic!("unknown type {path}"))
}

fn category_name(category: plank_data::entities::MobCategory) -> &'static str {
    use plank_data::entities::MobCategory as C;
    match category {
        C::Monster => "monster",
        C::Creature => "creature",
        C::Ambient => "ambient",
        C::Axolotls => "axolotls",
        C::UndergroundWaterCreature => "underground_water_creature",
        C::WaterCreature => "water_creature",
        C::WaterAmbient => "water_ambient",
        C::Misc => "misc",
        C::Unset => "unset",
    }
}

/// The `A` line of mob type `path` (`MobDataGolden.attrs`).
pub(super) fn a_line(path: &str) -> String {
    let id = type_id(path);
    let info = crate::entity::types::info(id).unwrap_or_else(|| panic!("no info for {path}"));
    let state = crate::living::LivingState::new_mob(id);
    // The fresh mob's dimensions (a species may scale the type's: the pufferfish's puff).
    let (width, height, eye) = super::dimensions(id, &super::species::Species::for_type(id), false);
    let mut line = format!(
        "A {path} cat={} w={} h={} eye={}",
        category_name(info.category),
        hex_f32(width),
        hex_f32(height),
        hex_f32(eye)
    );
    for attribute in plank_data::attributes::ATTRIBUTES {
        if state.attributes.has_attribute(attribute.name) {
            let short = attribute
                .name
                .strip_prefix("minecraft:")
                .unwrap_or(attribute.name);
            let _ = write!(
                line,
                " {short}={}",
                hex_f64(state.attributes.value(attribute.name))
            );
        }
    }
    line
}

/// A world like the oracle's: plains, time 18000, the difficulty, the origin chunk loaded.
pub(super) fn oracle_world(difficulty: i32) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let plains = crate::environment::climate::biome_id("minecraft:plains").unwrap_or(0);
    world.fill_biome(plains);
    // The biome zoom may read the neighbouring chunks' cells.
    for x in [48, 64, 80] {
        for z in [48, 64, 80] {
            world.put(BlockPos::new(x, 0, z), 0);
        }
    }
    let context = world.context();
    context.environment.difficulty = difficulty;
    context.environment.day_time = 18000;
    world
}

/// The mob of type `path` as the oracle makes it: created at (64.5, 64, 64.5) with yaw 0.
pub(super) fn oracle_mob(world: &mut MemoryWorld, path: &str) -> Entity {
    let mut entity = spawn::create(world, type_id(path), Vec3::new(64.5, 64.0, 64.5));
    entity.base.yaw = 0.0;
    entity.base.old_yaw = 0.0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = 0.0;
        mob.mob.body.body_yaw = 0.0;
    }
    entity
}

/// The saved compound as `saveWithoutId` writes it, without the oracle's removed `UUID` and
/// without Paper's keys.
pub(super) fn vanilla_save(entity: &Entity) -> Compound {
    let mut nbt = encode(entity).unwrap_or_default();
    nbt.remove("id");
    nbt.remove("UUID");
    nbt.retain(|k, _| !k.starts_with("Paper.") && !k.starts_with("Bukkit."));
    nbt
}

/// The `S` line of `path` at `difficulty` and `seed` (`MobDataGolden.spawn`).
pub(super) fn s_line(path: &str, difficulty: (&str, i32), seed: i64) -> String {
    spawn_line("S", path, difficulty, seed, SpawnReason::Natural)
}

/// The `S` line (or M11c1's `P` line, reason `STRUCTURE`) of `path` at `difficulty` and
/// `seed` with the reason `reason`, headed `tag`.
pub(super) fn spawn_line(
    tag: &str,
    path: &str,
    difficulty: (&str, i32),
    seed: i64,
    reason: SpawnReason,
) -> String {
    let mut world = oracle_world(difficulty.1);
    let mut entity = oracle_mob(&mut world, path);
    world.context().random = LegacyRandom::new(seed);
    world.context().entity_random = JavaRandom::new(seed + 1000);
    let local = DifficultyInstance::at(&world, BlockPos::new(64, 64, 64));
    spawn::finalize_with(
        &mut world,
        &mut entity,
        reason,
        &mut SpawnGroupData::default(),
        local,
    );
    let lr = world.context().random.next_long();
    let mr = world.context().entity_random.next_long();
    format!(
        "{tag} {path} {} {seed} eff={} lr={:x} mr={:x} nbt={}",
        difficulty.0,
        hex_f32(local.effective_difficulty()),
        lr,
        mr,
        canon_compound(&vanilla_save(&entity))
    )
}

/// The oracle text's lines by key, when `PLANK_M11_ORACLE_DIR` is set.
fn oracle_lines() -> Option<std::collections::HashMap<String, String>> {
    let dir = std::env::var("PLANK_M11_ORACLE_DIR").ok()?;
    let text = std::fs::read_to_string(std::path::Path::new(&dir).join("mobdata.txt")).ok()?;
    Some(
        text.lines()
            .filter_map(|line| key(line).map(|k| (k, line.to_owned())))
            .collect(),
    )
}

/// Every Plank line of the digest's keys.
fn plank_line(key: &str) -> String {
    let parts: Vec<&str> = key.split(' ').collect();
    match parts.as_slice() {
        ["A", path] => a_line(path),
        ["S", path, difficulty, seed] => {
            let level = DIFFICULTIES
                .iter()
                .find(|(name, _)| name == difficulty)
                .map_or(2, |(_, level)| *level);
            s_line(path, (difficulty, level), seed.parse().unwrap_or(0))
        }
        _ => String::new(),
    }
}

/// `A` lines that differ for reasons outside MB (none since FI: the pufferfish's box is its
/// puff state's, 0.5 × the type's at state 0).
const KNOWN_A_DIFFERENCES: [(&str, &str); 0] = [];

/// Whether `key`'s line is a known difference (its oracle digest is not checked; the line
/// must still be produced).
fn known_difference(key: &str) -> bool {
    key.strip_prefix("A ")
        .is_some_and(|path| KNOWN_A_DIFFERENCES.iter().any(|(t, _)| *t == path))
}

/// D18: Plank's `A` and `S` lines hash to the committed digest of the oracle's.
#[test]
fn mobdata_digest_matches() {
    let oracle = oracle_lines();
    let mut failures = Vec::new();
    let mut count = 0;
    for entry in DIGEST.lines().filter(|l| !l.trim().is_empty()) {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        count += 1;
        let line = plank_line(key);
        if digest(&line) != expected && !known_difference(key) {
            let mut report = format!("{key}\n  plank:  {line}");
            if let Some(full) = oracle.as_ref().and_then(|o| o.get(key)) {
                let _ = write!(report, "\n  oracle: {full}");
            }
            failures.push(report);
        }
    }
    assert!(
        count >= 90 + 108 + 72 + 54,
        "digest too short: {count} lines"
    );
    assert!(
        failures.is_empty(),
        "{} of {count} lines differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Writes (and prints) the digest from the oracle text (`PLANK_M11_ORACLE_DIR`), with
/// `PLANK_M11_WRITE_DIGEST=1`.
#[test]
#[ignore = "writes the committed digest from the oracle text"]
#[allow(
    clippy::print_stdout,
    reason = "the digest is shown to whoever runs the writer"
)]
fn write_mobdata_digest() {
    if std::env::var("PLANK_M11_WRITE_DIGEST").as_deref() != Ok("1") {
        return;
    }
    let dir = std::env::var("PLANK_M11_ORACLE_DIR").expect("PLANK_M11_ORACLE_DIR");
    let text = std::fs::read_to_string(std::path::Path::new(&dir).join("mobdata.txt"))
        .expect("mobdata.txt");
    let mut out = String::new();
    for line in text.lines() {
        if let Some(key) = key(line) {
            let _ = writeln!(out, "{key} {}", digest(line));
        }
    }
    println!("{out}");
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/entity/ai/testdata/mobdata.digest"
    );
    std::fs::write(path, out).expect("write the digest");
}

/// The normalisation masks only the constructor-drawn timers.
#[test]
fn normalise_masks_constructor_timers() {
    assert_eq!(
        normalise("x EggLayTime:9360,a:1,scute_time:10003,b:2"),
        "x EggLayTime:*,a:1,scute_time:*,b:2"
    );
    assert_eq!(normalise("S cow"), "S cow");
}

/// M11b OR: every canonical spawn-oracle line has one unique, well-formed digest entry.
#[test]
fn spawn_oracle_digest_is_canonical() {
    let mut keys = std::collections::BTreeSet::new();
    let mut count = 0;
    for entry in SPAWN_DIGEST
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
    {
        let (key, hash) = entry
            .rsplit_once(' ')
            .unwrap_or_else(|| panic!("missing hash: {entry}"));
        assert_eq!(hash.len(), 16, "hash width: {entry}");
        assert!(
            hash.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "non-hex hash: {entry}"
        );
        assert!(keys.insert(key), "duplicate key: {key}");
        assert!(
            key.starts_with("R ") || key.starts_with("C "),
            "unknown record: {entry}"
        );
        count += 1;
    }
    assert_eq!(count, 115, "spawn oracle digest is incomplete");
}

/// M11b SK: every shared domain seam exists, maps the 21 simulated species and starts neutral.
#[test]
fn m11b_seam_domain_types_defaults_and_mappings() {
    use crate::block_entity::{spawner::Spawner, trial_spawner::TrialSpawner};
    use crate::entity::mob::natural::{SpawnEntry, SpawnOutcome, SpawnState};
    use crate::entity::mob::placement::Placement;
    use crate::entity::mob::species::{
        ArmadilloData, BatData, CaveSpiderData, ChickenData, CodData, CowData, CreeperData,
        EndermanData, GlowSquidData, PigData, PufferfishData, SalmonData, SheepData, SkeletonData,
        SlimeData, Species, SpiderData, SquidData, TropicalFishData, WitchData, ZombieData,
    };
    use crate::hooks::{GameHooks, NoHooks, PreEntitySpawn, PreSpawnDecision, Scope, SpawnReason};
    use crate::world::{DespawnRanges, DespawnShape, Rules};

    let _ = SpawnState::default();
    let _ = SpawnEntry::default();
    assert_eq!(SpawnOutcome::default(), SpawnOutcome::default());
    let _ = [
        Placement::NoRestrictions,
        Placement::InWater,
        Placement::InLava,
        Placement::OnGround,
    ];
    let _ = Spawner::default();
    let _ = TrialSpawner::default();
    let _ = (
        CreeperData::default(),
        SpiderData::default(),
        CaveSpiderData::default(),
        EndermanData::default(),
        SlimeData::default(),
        WitchData::default(),
        PigData::default(),
        SheepData::default(),
        SquidData::default(),
        GlowSquidData::default(),
        CodData::default(),
        SalmonData::default(),
        PufferfishData::default(),
        TropicalFishData::default(),
        BatData::default(),
    );

    let rules = Rules::default();
    assert!(rules.spawn_mobs);
    assert!(rules.spawn_monsters);
    assert!(rules.spawner_blocks_work);
    let ranges = DespawnRanges::default();
    assert_eq!(ranges.soft, [32; 8]);
    assert_eq!(ranges.hard, [128; 8]);
    assert_eq!(ranges.shape, DespawnShape::Sphere);

    let event = PreEntitySpawn {
        entity_type: "minecraft:zombie",
        pos: Vec3::new(1.0, 2.0, 3.0),
        reason: SpawnReason::Natural,
    };
    assert_eq!(
        NoHooks.pre_entity_spawn(Scope::level("minecraft:overworld"), &event),
        PreSpawnDecision::Allow
    );
    let _ = [
        SpawnReason::TrialSpawner,
        SpawnReason::SlimeSplit,
        SpawnReason::Explosion,
    ];

    let expected = [
        ("zombie", Species::Zombie(ZombieData::default())),
        ("husk", Species::Husk(ZombieData::default())),
        ("skeleton", Species::Skeleton(SkeletonData::default())),
        ("cow", Species::Cow(CowData::default())),
        ("chicken", Species::Chicken(ChickenData::default())),
        ("armadillo", Species::Armadillo(ArmadilloData::default())),
        ("creeper", Species::Creeper(CreeperData::default())),
        ("spider", Species::Spider(SpiderData::default())),
        (
            "cave_spider",
            Species::CaveSpider(CaveSpiderData::default()),
        ),
        ("enderman", Species::Enderman(EndermanData::default())),
        ("slime", Species::Slime(SlimeData::default())),
        ("witch", Species::Witch(WitchData::default())),
        ("pig", Species::Pig(PigData::default())),
        ("sheep", Species::Sheep(SheepData::default())),
        ("squid", Species::Squid(SquidData::default())),
        ("glow_squid", Species::GlowSquid(GlowSquidData::default())),
        ("cod", Species::Cod(CodData::default())),
        ("salmon", Species::Salmon(SalmonData::default())),
        ("pufferfish", Species::Pufferfish(PufferfishData::default())),
        (
            "tropical_fish",
            Species::TropicalFish(TropicalFishData::default()),
        ),
        ("bat", Species::Bat(BatData::default())),
    ];
    for (name, expected) in expected {
        let actual = Species::for_type(type_id(name));
        assert_eq!(
            std::mem::discriminant(&actual),
            std::mem::discriminant(&expected),
            "{name}"
        );
    }
}

// =============================================================================================
// Constructor, codec, hooks, hurt
// =============================================================================================

fn the_mob(entity: &Entity) -> &Mob {
    match &entity.kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

/// D5: the constructor draws from `E` in order: the UUID, the yaw (`nextFloat × 2π`, also the
/// head yaw), the armadillo's sensor delays, then the species timer (chicken `eggTime`,
/// armadillo `scuteTime`); nothing from `L`. A cow draws only the UUID and the yaw.
#[test]
fn constructor_draw_order() {
    for (path, timer) in [("chicken", true), ("armadillo", true), ("cow", false)] {
        let mut world = oracle_world(2);
        world.seed_randoms(77, 5, 9);
        let entity = spawn::create(&mut world, type_id(path), Vec3::new(1.0, 2.0, 3.0));
        let mut mirror = JavaRandom::new(77);
        assert_eq!(entity.base.uuid, insecure_uuid(&mut mirror), "{path}");
        let yaw = mirror.next_float() * TAU;
        assert_eq!(entity.base.yaw.to_bits(), yaw.to_bits(), "{path}");
        let mob = the_mob(&entity);
        assert_eq!(mob.mob.body.head_yaw.to_bits(), yaw.to_bits());
        if path == "armadillo" {
            // The brain's five sensor delays, in list order (design D5).
            for rate in [20, 20, 20, 20, 5] {
                mirror.next_int(rate);
            }
        }
        if timer {
            let time = mirror.next_int(6000) + 6000;
            let drawn = match &mob.species {
                super::species::Species::Chicken(c) => c.egg_time,
                super::species::Species::Armadillo(a) => a.scute_time,
                _ => unreachable!(),
            };
            assert_eq!(drawn, time, "{path}");
        }
        assert_eq!(
            world.context().entity_random.next_long(),
            mirror.next_long(),
            "{path}: E after the constructor"
        );
        assert_eq!(
            world.context().random.next_long(),
            LegacyRandom::new(5).next_long(),
            "{path}: L untouched"
        );
    }
}

/// D1/D5: a loaded mob makes the same constructor draws from the given random; the stored
/// `UUID`, `Rotation` and timers win.
#[test]
fn decode_with_draws_then_reads() {
    let mut world = oracle_world(2);
    let mut chicken = oracle_mob(&mut world, "chicken");
    chicken.base.uuid = 0x1234_5678;
    let stored = encode(&chicken).expect("encodes");
    let mut e = JavaRandom::new(3);
    let Decoded::Record(loaded) = decode_with(&stored, &mut e) else {
        panic!("a chicken decodes into a record");
    };
    let mut mirror = JavaRandom::new(3);
    insecure_uuid(&mut mirror);
    mirror.next_float();
    mirror.next_int(6000);
    assert_eq!(e.next_long(), mirror.next_long());
    assert_eq!(loaded.base.uuid, 0x1234_5678);
    assert_eq!(the_mob(&loaded).species, the_mob(&chicken).species);
}

/// The six round-trip: a finalized mob encodes, decodes and encodes to the same compound,
/// and its keys are those of vanilla's save plus Paper's.
#[test]
fn six_round_trip() {
    for path in SIX {
        for (difficulty, seed) in [(("hard", 3), 1), (("normal", 2), 4)] {
            let mut world = oracle_world(difficulty.1);
            let mut entity = oracle_mob(&mut world, path);
            world.seed_randoms(seed + 1000, seed, 0);
            spawn::finalize_spawn(
                &mut world,
                &mut entity,
                SpawnReason::Natural,
                &mut SpawnGroupData::default(),
            );
            let first = encode(&entity).expect("encodes");
            let Decoded::Record(loaded) = decode_with(&first, &mut JavaRandom::new(0)) else {
                panic!("{path} decodes into a record");
            };
            let mut second = encode(&loaded).expect("encodes again");
            // `Zombie.readAdditionalSaveData`'s `setBaby` creates the movement speed instance
            // of an adult too, so the reloaded zombie saves it (vanilla does the same).
            if matches!(path, "zombie" | "husk") {
                let speed = |tag: &Tag| match tag {
                    Tag::Compound(c) => c.string("id") == Some("minecraft:movement_speed"),
                    _ => false,
                };
                let had = first
                    .list("attributes")
                    .is_some_and(|l| l.iter().any(speed));
                if !had && let Some(Tag::List(list)) = second.get_mut("attributes") {
                    list.retain(|tag| !speed(tag));
                }
            }
            // The mob was finalized but never added, so its first save carries no spawn
            // reason; Paper's load then assigns the default (animals `NATURAL`, the rest
            // `DEFAULT`) and the second save writes it.
            let mut expected = first.clone();
            expected.insert(
                "Paper.SpawnReason",
                if matches!(path, "armadillo" | "chicken" | "cow") {
                    "NATURAL"
                } else {
                    "DEFAULT"
                },
            );
            assert_eq!(canon_compound(&expected), canon_compound(&second), "{path}");
            assert!(first.contains_key("Bukkit.Aware"), "{path}");
            assert!(first.contains_key("Brain"), "{path}");
        }
    }
}

/// An unknown key of a loaded mob is written back unchanged.
#[test]
fn unknown_keys_round_trip() {
    let mut world = oracle_world(2);
    let cow = oracle_mob(&mut world, "cow");
    let mut stored = encode(&cow).expect("encodes");
    stored.insert("Paper.FrictionState", "TRUE");
    stored.insert("last_hurt_by_mob", Tag::IntArray(vec![1, 2, 3, 4]));
    let Decoded::Record(loaded) = decode_with(&stored, &mut JavaRandom::new(0)) else {
        panic!("decodes");
    };
    let again = encode(&loaded).expect("encodes");
    assert_eq!(again.string("Paper.FrictionState"), Some("TRUE"));
    assert_eq!(
        again.get("last_hurt_by_mob"),
        Some(&Tag::IntArray(vec![1, 2, 3, 4]))
    );
}

/// SK-V: a loaded mob's `leash` is typed leash data, and both 26.3 saved shapes - the
/// holder UUID compound and the knot block position - keep their exact tag bytes on a
/// no-op entity round trip, extension keys and order included.
#[test]
fn leash_loads_typed_and_round_trips() {
    use crate::entity::leash::Holder;

    let mut world = oracle_world(2);
    let chicken = oracle_mob(&mut world, "chicken");
    let base = encode(&chicken).expect("encodes");
    let forms = [
        (
            Tag::Compound(
                Compound::new()
                    .with("Paper.First", 1_i32)
                    .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
                    .with("Bukkit.Last", "x"),
            ),
            Holder::Entity(
                [1_u32, 2, 3, 4]
                    .into_iter()
                    .fold(0_u128, |acc, part| (acc << 32) | u128::from(part)),
            ),
        ),
        (
            Tag::IntArray(vec![6, -60, 4]),
            Holder::Knot(BlockPos::new(6, -60, 4)),
        ),
    ];
    for (tag, holder) in forms {
        let mut stored = base.clone();
        stored.insert("leash", tag.clone());
        let Decoded::Record(loaded) = decode_with(&stored, &mut JavaRandom::new(0)) else {
            panic!("a chicken decodes");
        };
        let leash = the_mob(&loaded).mob.leash.as_ref().expect("a typed leash");
        assert_eq!(leash.holder(), Some(holder), "{tag:?}");
        let again = encode(&loaded).expect("encodes again");
        assert_eq!(
            plank_nbt::to_network_bytes(again.get("leash").expect("kept")).unwrap(),
            plank_nbt::to_network_bytes(&tag).unwrap(),
            "{tag:?}"
        );
        // Paper's load assigns this chicken (a non-persistent animal) the `NATURAL` spawn
        // reason, and its next save writes `Paper.SpawnReason`; everything else round-trips.
        let mut expected = stored.clone();
        expected.insert("Paper.SpawnReason", "NATURAL");
        assert_eq!(canon_compound(&expected), canon_compound(&again));
    }
}

/// SK-V: a malformed or unknown stored leash has no holder but is kept, and an absent
/// one stays absent: `Some(LeashData)` does not mean an active leash.
#[test]
fn malformed_leash_is_preserved() {
    let mut world = oracle_world(2);
    let cow = oracle_mob(&mut world, "cow");
    let base = encode(&cow).expect("encodes");
    for tag in [
        Tag::IntArray(vec![1, 2]),
        Tag::Compound(Compound::new().with("UUID", Tag::IntArray(vec![1, 2, 3]))),
        Tag::Compound(
            Compound::new()
                .with("X", 1_i32)
                .with("Y", 2_i32)
                .with("Z", 3_i32),
        ),
        Tag::String("oak".into()),
    ] {
        let mut stored = base.clone();
        stored.insert("leash", tag.clone());
        let Decoded::Record(loaded) = decode_with(&stored, &mut JavaRandom::new(0)) else {
            panic!("a cow decodes");
        };
        let leash = the_mob(&loaded).mob.leash.as_ref().expect("kept as data");
        assert_eq!(leash.holder(), None, "{tag:?}");
        let again = encode(&loaded).expect("encodes again");
        assert_eq!(
            plank_nbt::to_network_bytes(again.get("leash").expect("kept")).unwrap(),
            plank_nbt::to_network_bytes(&tag).unwrap(),
            "{tag:?}"
        );
    }
    let Decoded::Record(loaded) = decode_with(&base, &mut JavaRandom::new(0)) else {
        panic!("a cow decodes");
    };
    assert!(the_mob(&loaded).mob.leash.is_none());
    assert!(!encode(&loaded).expect("encodes").contains_key("leash"));
}

/// A living entity that is no mob (a mannequin) stays a static entity: every mob type has a
/// species now.
#[test]
fn other_mobs_stay_static() {
    let stored = Compound::new().with("id", "minecraft:mannequin").with(
        "Pos",
        Tag::List(vec![Tag::Double(0.0), Tag::Double(64.0), Tag::Double(0.0)]),
    );
    if let Decoded::Record(entity) = decode_with(&stored, &mut JavaRandom::new(0)) {
        assert!(!matches!(entity.kind, EntityKind::Mob(_)));
    }
}

/// `Zombie.readAdditionalSaveData` calls `setBaby`, which creates the movement speed instance
/// of an adult zombie or husk too: Paper's pairing of an NBT summon sends it (SD's summons).
#[test]
fn zombie_nbt_load_creates_the_speed_instance() {
    for (name, baby) in [
        ("minecraft:zombie", false),
        ("minecraft:husk", false),
        ("minecraft:zombie", true),
        ("minecraft:skeleton", false),
    ] {
        let stored = Compound::new().with("id", name).with("IsBaby", baby).with(
            "Pos",
            Tag::List(vec![Tag::Double(0.0), Tag::Double(64.0), Tag::Double(0.0)]),
        );
        let Decoded::Record(entity) = decode_with(&stored, &mut JavaRandom::new(0)) else {
            panic!("{name} decodes to a record");
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("{name} is a mob");
        };
        let speed = mob
            .living
            .attributes
            .syncable_instances()
            .into_iter()
            .find(|(attribute, _)| *attribute == "minecraft:movement_speed");
        let zombie = name != "minecraft:skeleton";
        assert_eq!(speed.is_some(), zombie, "{name} baby={baby}");
        if let Some((_, instance)) = speed {
            assert_eq!(
                instance.modifiers.len(),
                usize::from(baby),
                "{name} baby={baby}"
            );
        }
    }
}

fn hooked_world() -> (MemoryWorld, Arc<RecordingHooks>) {
    let mut world = oracle_world(2);
    let hooks = Arc::new(RecordingHooks::new());
    world.context().hooks = hooks.clone();
    (world, hooks)
}

/// Design §4: `entity.spawn` is asked after `finalizeSpawn`; a cancel adds nothing, an allow
/// adds the mob and emits `EntitySpawned`.
#[test]
fn spawn_hook_cancels_and_observes() {
    let (mut world, hooks) = hooked_world();
    hooks.answer(HookId::EntitySpawn, Answer::Cancel);
    let cow = type_id("cow");
    assert_eq!(
        spawn::spawn(
            &mut world,
            cow,
            BlockPos::new(64, 64, 64),
            SpawnReason::Command
        ),
        None
    );
    assert!(world.context_ref().entities.is_empty());
    assert_eq!(hooks.calls_of(HookId::EntitySpawn).len(), 1);
    hooks.allow(HookId::EntitySpawn);
    let id = spawn::spawn(
        &mut world,
        cow,
        BlockPos::new(64, 64, 64),
        SpawnReason::Command,
    )
    .expect("allowed");
    assert!(world.context_ref().entities.get(id).is_some());
    assert!(world.context_ref().events.observed.iter().any(|o| matches!(
        o,
        Observed::EntitySpawned { entity, reason: SpawnReason::Command, .. } if *entity == id
    )));
    super::remove_mob(&mut world, id, RemovalReason::Killed);
    assert!(world.context_ref().events.observed.iter().any(|o| matches!(
        o,
        Observed::EntityRemoved { entity, cause: RemovalReason::Killed } if *entity == id
    )));
}

/// `EntityType.spawn`: the yaw from `L` after the constructor's `E` draws, copied to head and
/// body.
#[test]
fn spawn_yaw_from_level_random() {
    let mut world = oracle_world(2);
    world.seed_randoms(1, 2, 3);
    let id = spawn::spawn(
        &mut world,
        type_id("skeleton"),
        BlockPos::new(64, 64, 64),
        SpawnReason::SpawnerEgg,
    )
    .expect("added");
    let entity = world.context_ref().entities.get(id).expect("stored");
    let mut level = LegacyRandom::new(2);
    let mut yaw = level.next_float() * 360.0;
    if yaw >= 180.0 {
        yaw -= 360.0;
    }
    assert_eq!(entity.base.yaw.to_bits(), yaw.to_bits());
    assert_eq!(the_mob(entity).mob.body.body_yaw.to_bits(), yaw.to_bits());
    assert_eq!(entity.base.pos, Vec3::new(64.5, 64.0, 64.5));
}

/// §3.2: a cow hurt through `hurt_stored` loses health, resets `noActionTime`, remembers a
/// mob attacker, syncs its health and plays its own hurt sound (volume 0.4) with the
/// ambient timer reset (the sound itself is the cow's once CC fills its sound set).
#[test]
fn hurt_stored_on_a_cow() {
    let mut world = oracle_world(2);
    let cow = world.add_mob("minecraft:cow", Vec3::new(64.5, 64.0, 64.5));
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(66.5, 64.0, 64.5));
    if let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(cow).map(|e| &mut e.kind) {
        mob.mob.body.no_action_time = 50;
    }
    world.context().events.entities.take();
    let source = DamageSource {
        kind: "minecraft:mob_attack".to_owned(),
        direct: Some(EntityRef::Stored(zombie)),
        causing: Some(EntityRef::Stored(zombie)),
        position: None,
    };
    let outcome = living::hurt_stored(&mut world, cow, &source, 3.0);
    assert!(outcome.hurt);
    assert!(!outcome.died);
    let entity = world.context_ref().entities.get(cow).expect("alive");
    let mob = the_mob(entity);
    assert!((mob.living.health - 7.0).abs() < 1e-6);
    assert_eq!(mob.mob.body.no_action_time, 0);
    assert_eq!(mob.mob.body.ambient_sound_time, -120);
    assert_eq!(
        mob.mob.last_hurt_by_mob.map(|(by, _)| by),
        Some(EntityRef::Stored(zombie))
    );
    assert!(entity.base.sync_velocity);
    let health_slot =
        crate::entity::data::index(entity.base.type_id, "DATA_HEALTH_ID").expect("slot");
    assert_eq!(
        entity.base.data.get(health_slot),
        Some(&DataValue::Float(7.0))
    );
    let events = world.context().events.entities.take();
    assert!(
        events.iter().any(|e| matches!(
            e,
            EntityEvent::Sound { volume, .. } if (*volume - 0.4).abs() < 1e-6
        )),
        "{events:?}"
    );
    // Inside the damage cooldown a smaller hit is refused.
    let refused = living::hurt_stored(&mut world, cow, &source, 1.0);
    assert!(!refused.hurt);
}

/// `getSoundVolume` of every entity type, from the classes that override it (equal in 26.3 and
/// 26.4); every other type keeps `LivingEntity`'s 1. A cube's follows its size, a baby happy
/// ghast is as loud as any other mob.
#[test]
#[allow(clippy::float_cmp, reason = "the table holds the same literals")]
fn sound_volume_of_every_type() {
    let expected = |name: &str| match name {
        // AbstractHorse and its children.
        "horse" | "donkey" | "mule" | "skeleton_horse" | "zombie_horse" | "llama"
        | "trader_llama" | "camel" | "camel_husk" => 0.8,
        // AbstractCow, Squid, Wolf, Bee, Allay; a cube of size 1.
        "cow" | "mooshroom" | "squid" | "glow_squid" | "wolf" | "bee" | "allay" | "slime"
        | "magma_cube" | "sulfur_cube" => 0.4,
        "bat" => 0.1,
        "happy_ghast" | "warden" => 4.0,
        "ghast" | "ender_dragon" => 5.0,
        _ => 1.0,
    };
    let mut world = MemoryWorld::new();
    let mut wrong = Vec::new();
    let mut seen = 0;
    for id in 0.. {
        let Some(info) = plank_data::entities::entity_type(id) else {
            break;
        };
        let name = info.name.strip_prefix("minecraft:").unwrap();
        let entity = spawn::create(&mut world, i32::from(id), Vec3::new(0.5, 64.0, 0.5));
        let EntityKind::Mob(mut mob) = entity.kind else {
            continue;
        };
        seen += 1;
        if let Some(cube) = mob.species.cube_mut() {
            cube.size = 1;
        }
        let volume = living::mob_sound_volume(&mob, i32::from(id));
        if volume != expected(name) {
            wrong.push((name, volume, expected(name)));
        }
        if let Some(cube) = mob.species.cube_mut() {
            cube.size = 4;
            assert_eq!(living::mob_sound_volume(&mob, i32::from(id)), 1.6, "{name}");
        }
        if name == "happy_ghast" {
            mob.mob.ageable.as_mut().unwrap().age = -100;
            assert!(mob.is_baby());
            assert_eq!(living::mob_sound_volume(&mob, i32::from(id)), 1.0);
        }
    }
    assert!(seen > 80, "{seen} mobs");
    assert!(wrong.is_empty(), "(type, volume, vanilla's): {wrong:?}");
}

/// The sound of a rider's charged jump: a horse's has a volume of its own (`playJumpSound`,
/// 0.4), a camel's dash the mob's volume and voice pitch (`makeSound`).
#[test]
fn volume_of_the_charged_jump() {
    let mut world = MemoryWorld::new();
    let heard = ["horse", "camel"].map(|name| {
        let type_id = crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
        let mob = spawn::create(&mut world, type_id, Vec3::new(0.5, 64.0, 0.5));
        let id = crate::entity::add_fresh_entity(&mut world, mob);
        world.context().events.entities.take();
        world.context().entity_random.set_seed(5);
        let mut players = crate::entity::players::NoPlayers;
        let mut cx = super::MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        super::kinds::handle_start_jump(&mut cx);
        let sounds: Vec<(f32, f32)> = world
            .context()
            .events
            .entities
            .take()
            .iter()
            .filter_map(|event| match event {
                EntityEvent::Sound { volume, pitch, .. } => Some((*volume, *pitch)),
                _ => None,
            })
            .collect();
        sounds
    });
    let pitch = living::voice_pitch(&mut JavaRandom::new(5), false);
    assert_eq!(heard, [vec![(0.4, 1.0)], vec![(0.8, pitch)]]);
}

/// Rule 5: the base's fire ticks reach the pipeline and come back.
#[test]
fn living_mirrors_the_base() {
    let mut world = oracle_world(2);
    let cow = world.add_mob("minecraft:cow", Vec3::new(64.5, 64.0, 64.5));
    world
        .context()
        .entities
        .get_mut(cow)
        .expect("cow")
        .base
        .remaining_fire_ticks = 40;
    let seen = living::with_living(&mut world, cow, |state, _| {
        let seen = state.fire_ticks;
        state.fire_ticks = 12;
        seen
    });
    assert_eq!(seen, Some(40));
    let base = &world.context_ref().entities.get(cow).expect("cow").base;
    assert_eq!(base.remaining_fire_ticks, 12);
}

/// A zombie hit by a hard-difficulty natural spawn gets its attributes from `E`
/// (`handleAttributes`), the rest from `L`.
#[test]
fn zombie_handle_attributes_use_the_entity_random() {
    let mut world = oracle_world(3);
    let mut entity = oracle_mob(&mut world, "zombie");
    world.seed_randoms(1000, 0, 0);
    spawn::finalize_spawn(
        &mut world,
        &mut entity,
        SpawnReason::Natural,
        &mut SpawnGroupData::default(),
    );
    let mut e = JavaRandom::new(1000).with_float_double();
    let reinforcement = e.next_double() * f64::from(0.1_f32);
    let base = the_mob(&entity)
        .living
        .attributes
        .base("minecraft:spawn_reinforcements");
    assert_eq!(base.to_bits(), reinforcement.to_bits());
}

/// Every living type's supplier carries `minecraft:scale` (default 1, clamped to the
/// official 0.0625..=16 range), and a mob whose scale is set has its box and eyes follow
/// it (`LivingEntity.getDimensions` scales the default dimensions by `getScale`, and a
/// scale change refreshes them).
#[test]
fn scale_attribute_scales_a_mobs_box_and_eyes() {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in 60..=68 {
        for z in 60..=68 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    world.context().entities.set_chunk_level(
        ChunkPos::new(4, 4),
        crate::entity::index::Visibility::Ticking,
    );
    let pig = world.add_mob("minecraft:pig", Vec3::new(64.5, 64.0, 64.5));
    let mob = the_mob(world.context_ref().entities.get(pig).unwrap());
    assert!(mob.living.attributes.has_attribute("minecraft:scale"));
    assert_eq!(mob.living.attributes.value("minecraft:scale"), 1.0);
    // The official bounds clamp the value.
    let mut clamped = mob.living.attributes.clone();
    clamped.set_base("minecraft:scale", 100.0);
    assert_eq!(clamped.value("minecraft:scale"), 16.0);
    clamped.set_base("minecraft:scale", 0.0);
    assert_eq!(clamped.value("minecraft:scale"), 0.0625);
    // Set the scale to 2 the way the attribute command does, then tick.
    the_mob_mut(world.context().entities.get_mut(pig).unwrap())
        .living
        .attributes
        .set_base("minecraft:scale", 2.0);
    world.step(2);
    let entity = world.context_ref().entities.get(pig).unwrap();
    assert_eq!(entity.base.width, 0.9 * 2.0);
    assert_eq!(entity.base.height, 0.9 * 2.0);
    let facts = super::mob_facts(entity).unwrap();
    // The eye height follows the scale (through the decimal eye offset, hence the tolerance).
    assert!((facts.eye_pos.y - entity.base.pos.y - 1.53).abs() < 1.0e-9);
}

/// A scale modifier from equipment refreshes the box at once: `detectEquipmentUpdates`
/// applies the item's modifiers and `onAttributeUpdated` refreshes the dimensions before
/// anything moves or hits in the same tick.
#[test]
fn equipment_scale_modifier_refreshes_the_box_at_once() {
    use plank_items::components::attribute::{
        AttributeDisplay, AttributeEntry, AttributeOperation, EquipmentSlotGroup,
    };
    use plank_items::components::equippable::EquipmentSlot;
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
    use plank_types::Identifier;

    let mut world = MemoryWorld::new();
    let pig = world.add_mob("minecraft:pig", Vec3::new(0.5, 64.0, 0.5));
    let mut helmet = ItemStack::of(ItemId::from_name("minecraft:diamond_helmet").unwrap(), 1);
    helmet.set(
        ComponentType::ATTRIBUTE_MODIFIERS,
        ComponentValue::AttributeModifiers(Arc::new(vec![AttributeEntry {
            attribute: plank_items::registry::Ref::from_name("minecraft:scale").unwrap(),
            id: Identifier::parse("test:scale").unwrap(),
            amount: 1.0,
            operation: AttributeOperation::AddValue,
            slot: EquipmentSlotGroup::Any,
            display: AttributeDisplay::Default,
        }])),
    );
    let entity = world.context().entities.get_mut(pig).unwrap();
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.equipment.set(EquipmentSlot::Head, helmet);
    }
    super::equipment::apply_attribute_changes(entity);
    assert_eq!((entity.base.width, entity.base.height), (1.8, 1.8));
}

/// A mob loaded from saved NBT with a scale base and modifier keeps the scaled box
/// (the summon path loads `Attributes` the same way).
#[test]
fn a_loaded_scale_attribute_scales_the_box() {
    let modifier = Compound::new()
        .with("id", "minecraft:generic.scale_test")
        .with("amount", 0.5_f64)
        .with("operation", "add_value");
    let entry = Compound::new()
        .with("id", "minecraft:scale")
        .with("base", 2.0_f64)
        .with("modifiers", Tag::List(vec![Tag::Compound(modifier)]));
    let stored = Compound::new()
        .with(
            "Pos",
            Tag::List(vec![
                Tag::Double(64.5),
                Tag::Double(64.0),
                Tag::Double(64.5),
            ]),
        )
        .with("Health", 10.0_f32)
        .with("attributes", Tag::List(vec![Tag::Compound(entry)]));
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut e = JavaRandom::new(7);
            let entity = super::nbt::decode(&stored, "pig", type_id("pig"), &mut e).unwrap();
            assert_eq!(
                the_mob(&entity).living.attributes.value("minecraft:scale"),
                2.5,
                "{version}"
            );
            assert_eq!(entity.base.width, 0.9 * 2.5, "{version}");
            assert_eq!(entity.base.height, 0.9 * 2.5, "{version}");
        });
    }
}

/// Types with explicit baby dimensions use them, not the adult box scaled by a half:
/// the horse family's 0.7, the camel's standing and sitting boxes, the axolotl's small
/// box and eye, and a snifflet's half-grown standing box.
#[test]
fn explicit_baby_dimensions_win_over_the_half_grown_fallback() {
    let horse = type_id("horse");
    let info = crate::entity::types::info(horse).unwrap();
    assert_eq!(
        super::dimensions(horse, &super::species::Species::for_type(horse), true),
        (info.width * 0.7, info.height * 0.7, info.eye_height * 0.7)
    );
    let camel = type_id("camel");
    assert_eq!(
        super::dimensions(camel, &super::species::Species::for_type(camel), true),
        (0.95, 1.4, 1.38)
    );
    let mut sitting = super::species::Species::for_type(camel);
    if let super::species::Species::Camel(data) = &mut sitting {
        data.camel.last_pose_tick = -10;
    }
    assert_eq!(
        super::dimensions(camel, &sitting, true),
        (0.95, 0.425, 0.41)
    );
    let axolotl = type_id("axolotl");
    assert_eq!(
        super::dimensions(axolotl, &super::species::Species::for_type(axolotl), true),
        (0.375, 0.21, 0.09375)
    );
    let sniffer = type_id("sniffer");
    let info = crate::entity::types::info(sniffer).unwrap();
    assert_eq!(
        super::dimensions(sniffer, &super::species::Species::for_type(sniffer), true),
        (info.width * 0.5, info.height * 0.5, info.eye_height * 0.5)
    );
}

/// `getEyeHeight` of a stored record: a baby zombie's explicit baby eye (0.775, not
/// the adult type eye 1.74), a pig's eye times its `minecraft:scale` attribute, and a
/// sleeping villager's fixed sleeping eye (0.2, unscaled even at scale 3).
#[test]
fn eye_height_of_follows_baby_scale_and_sleeping_pose() {
    let mut e = JavaRandom::new(7);
    let baby = Compound::new()
        .with(
            "Pos",
            Tag::List(vec![
                Tag::Double(64.5),
                Tag::Double(64.0),
                Tag::Double(64.5),
            ]),
        )
        .with("Health", 20.0_f32)
        .with("IsBaby", true);
    let baby = super::nbt::decode(&baby, "zombie", type_id("zombie"), &mut e).unwrap();
    assert_eq!(super::eye_height_of(&baby), 0.775);
    let adult = Compound::new()
        .with(
            "Pos",
            Tag::List(vec![
                Tag::Double(64.5),
                Tag::Double(64.0),
                Tag::Double(64.5),
            ]),
        )
        .with("Health", 20.0_f32);
    let adult = super::nbt::decode(&adult, "zombie", type_id("zombie"), &mut e).unwrap();
    assert_eq!(super::eye_height_of(&adult), 1.74);

    let entry = Compound::new()
        .with("id", "minecraft:scale")
        .with("base", 2.0_f64);
    let pig = Compound::new()
        .with(
            "Pos",
            Tag::List(vec![
                Tag::Double(64.5),
                Tag::Double(64.0),
                Tag::Double(64.5),
            ]),
        )
        .with("Health", 10.0_f32)
        .with("attributes", Tag::List(vec![Tag::Compound(entry)]));
    let pig = super::nbt::decode(&pig, "pig", type_id("pig"), &mut e).unwrap();
    assert_eq!(super::eye_height_of(&pig), 0.765 * 2.0);

    let entry = Compound::new()
        .with("id", "minecraft:scale")
        .with("base", 3.0_f64);
    let villager = Compound::new()
        .with(
            "Pos",
            Tag::List(vec![
                Tag::Double(64.5),
                Tag::Double(64.0),
                Tag::Double(64.5),
            ]),
        )
        .with("Health", 20.0_f32)
        .with("attributes", Tag::List(vec![Tag::Compound(entry)]));
    let mut villager =
        super::nbt::decode(&villager, "villager", type_id("villager"), &mut e).unwrap();
    the_mob_mut(&mut villager).mob.sleeping_pos = Some(BlockPos::new(64, 64, 64));
    assert_eq!(
        super::eye_height_of(&villager),
        0.2,
        "sleeping dimensions are fixed: the scale attribute does not apply"
    );
}

/// A mob saved asleep loads with the sleeping box, 0.2 by 0.2, not its standing one.
#[test]
fn a_mob_loaded_asleep_has_the_sleeping_box() {
    let mut e = JavaRandom::new(7);
    let stored = Compound::new()
        .with(
            "Pos",
            Tag::List(vec![
                Tag::Double(64.5),
                Tag::Double(64.6875),
                Tag::Double(64.5),
            ]),
        )
        .with("Health", 20.0_f32)
        .with("sleeping_pos", Tag::IntArray(vec![64, 64, 64]));
    let villager = super::nbt::decode(&stored, "villager", type_id("villager"), &mut e).unwrap();
    assert_eq!((villager.base.width, villager.base.height), (0.2, 0.2));
}

/// `OwnableEntity.getOwner`'s UUID for the ownable kinds the relation reads it from:
/// a camel's horse-base `Owner` and a vex's `owner` (both stored as the UUID int
/// array), where a pig's stray `Owner` tag names nobody.
#[test]
fn owner_uuid_covers_the_camel_family_and_the_vex() {
    let mut e = JavaRandom::new(7);
    let owner_words = [1_i32, -2, 3, -4];
    let owner_uuid = crate::entity::mob::anger::uuid_from_ints(owner_words);
    let stored = |extra: &[(&str, Tag)]| {
        let mut compound = Compound::new()
            .with(
                "Pos",
                Tag::List(vec![
                    Tag::Double(64.5),
                    Tag::Double(64.0),
                    Tag::Double(64.5),
                ]),
            )
            .with("Health", 20.0_f32);
        for (key, value) in extra {
            compound.insert(*key, value.clone());
        }
        compound
    };
    for (name, key, expect) in [
        ("camel", "Owner", Some(owner_uuid)),
        ("camel_husk", "Owner", Some(owner_uuid)),
        ("vex", "owner", Some(owner_uuid)),
        ("pig", "Owner", None),
    ] {
        let compound = stored(&[(key, Tag::IntArray(owner_words.to_vec()))]);
        let entity = super::nbt::decode(&compound, name, type_id(name), &mut e).unwrap();
        assert_eq!(the_mob(&entity).owner_uuid(), expect, "{name} with {key}");
    }
}

fn the_mob_mut(entity: &mut Entity) -> &mut Mob {
    match &mut entity.kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

/// `LivingEntity.remove` runs every effect's `onMobRemoved` for a killed body: weaving
/// places cobwebs around a mob's corpse (with `mob_griefing` on) and wind charged bursts.
#[test]
fn weaving_and_wind_charged_act_on_mob_death() {
    use crate::living::effects::MobEffectInstance;

    fn effect(name: &str) -> u32 {
        u32::from(plank_data::effects::mob_effect_id(name).unwrap())
    }
    fn world_with_effect(name: &str, seed: i64) -> (MemoryWorld, i32) {
        let mut world = MemoryWorld::new();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for x in -2..=2 {
            for z in -2..=2 {
                world.put(BlockPos::new(x, 63, z), stone);
            }
        }
        world.seed_randoms(seed, 5, 5);
        let id = world.add_mob("minecraft:cow", Vec3::new(0.5, 64.0, 0.5));
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob")
        };
        mob.living
            .effects
            .add(MobEffectInstance::new(effect(name), 600, 0));
        (world, id)
    }

    // Weaving: some seed puts at least two cobwebs around the body.
    let cobweb = plank_data::blocks::default_state("minecraft:cobweb").unwrap();
    let mut webbed = false;
    for seed in 0..100_i64 {
        let (mut world, id) = world_with_effect("minecraft:weaving", seed);
        super::remove_mob(&mut world, id, RemovalReason::Killed);
        let webs = (-1..=1)
            .flat_map(|x| (-1..=1).map(move |z| (x, z)))
            .flat_map(|(x, z)| (63..=65).map(move |y| BlockPos::new(x, y, z)))
            .filter(|pos| world.state(*pos) == cobweb)
            .count();
        if webs >= 2 {
            webbed = true;
            break;
        }
    }
    assert!(webbed, "a killed weaving mob drops cobwebs");

    // Wind charged: the breeze burst goes off at the body.
    let (mut world, id) = world_with_effect("minecraft:wind_charged", 7);
    super::remove_mob(&mut world, id, RemovalReason::Killed);
    let burst = world
        .context()
        .events
        .entities
        .events()
        .iter()
        .any(|event| {
            matches!(event, EntityEvent::Explode(outcome) if outcome.visuals == crate::world::explosion::ExplosionVisuals::BREEZE)
        });
    assert!(burst, "a killed wind-charged mob bursts");
}

/// MV-B2: 26.4 gives a new mob a yaw in degrees (`nextFloat × 360`); 26.3 stores a radians
/// number in the degrees field (`nextFloat × 2π`).
#[test]
fn mv_b2_mob_constructor_yaw_is_degrees_in_26_4() {
    use plank_data::{GameVersion, game_data};

    assert!((spawn::spawn_yaw(0.25) - std::f32::consts::TAU * 0.25).abs() < 1.0e-6);
    game_data::with_version(GameVersion::V26_4, || {
        assert_eq!(spawn::spawn_yaw(0.25), 90.0);
    });
}

/// `Entity.gameEvent`: the mob's position, with itself or the given entity as the source; a
/// player source brings its sneaking and spectator facts.
#[test]
fn mob_game_events_post_at_the_mob() {
    use crate::entity::players::NoPlayers;
    use crate::world::PlayerFacts;
    use crate::world::game_event::GameEvent;

    let mut world = MemoryWorld::new();
    let pos = Vec3::new(8.5, 64.0, 8.5);
    let id = world.add_mob("minecraft:sheep", pos);
    let mut player = PlayerFacts::standing(900, Vec3::new(9.5, 64.0, 8.5));
    player.sneaking = true;
    world.add_player(player);
    world.listen(BlockPos::new(8, 64, 8), 16);
    world.take_game_events();

    let mut players = NoPlayers;
    let mut cx = super::MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    cx.game_event(GameEvent::ENTITY_ACTION);
    cx.game_event_by(GameEvent::SHEAR, EntityRef::Player(900));

    let posts = world.take_game_events();
    assert_eq!(
        posts
            .iter()
            .map(|post| (post.event, post.origin, post.context.source))
            .collect::<Vec<_>>(),
        [
            (GameEvent::ENTITY_ACTION, pos, Some(EntityRef::Stored(id))),
            (GameEvent::SHEAR, pos, Some(EntityRef::Player(900))),
        ]
    );
    assert!(!posts[0].context.source_flags.stepping_carefully);
    assert!(posts[1].context.source_flags.stepping_carefully);
    assert!(!posts[1].context.source_flags.spectator);
}

/// `getVoicePitch` overrides: the happy ghast fixes one without drawing, a baby zombie
/// villager centres at two, every other mob keeps the living rule (times the species
/// factor).
#[test]
fn voice_pitch_overrides() {
    let happy = crate::entity::types::type_id("minecraft:happy_ghast").unwrap();
    let mut random = JavaRandom::new(5);
    let before = random.clone();
    assert_eq!(living::voice_pitch_of(&mut random, happy, true), 1.0);
    assert_eq!(random.state(), before.state(), "no draw");

    let villager = crate::entity::types::type_id("minecraft:zombie_villager").unwrap();
    let mut random = JavaRandom::new(5);
    let mut reference = JavaRandom::new(5);
    let expected = (reference.next_float() - reference.next_float()) * 0.2 + 2.0;
    assert_eq!(
        living::voice_pitch_of(&mut random, villager, true),
        expected
    );
    assert_eq!(random.state(), reference.state());

    let cow = crate::entity::types::type_id("minecraft:cow").unwrap();
    let mut random = JavaRandom::new(5);
    let mut reference = JavaRandom::new(5);
    let expected = living::voice_pitch(&mut reference, false);
    assert_eq!(living::voice_pitch_of(&mut random, cow, false), expected);
}

/// A stored mob of type `name` with the keys of `extra`, decoded into a record.
fn decoded_with(name: &str, extra: &Compound) -> Box<crate::entity::Entity> {
    let mut stored = Compound::new().with("id", format!("minecraft:{name}").as_str());
    stored.insert("Pos", Tag::List(vec![Tag::Double(0.0); 3]));
    for (key, value) in extra.iter() {
        stored.insert(key, value.clone());
    }
    let mut random = JavaRandom::new(0);
    super::nbt::decode(&stored, name, type_id(name), &mut random).unwrap()
}

/// The constructor gives a mob its maximum health (`setHealth`), a synched value: it is dirty
/// even when the stored keys bring it back to the default (a magma cube of size 1 has 1
/// health), so the first tracker pass sends it, as for a mob stored at 1 health. A creaking's
/// maximum is the default: nothing.
#[test]
fn a_loaded_mobs_health_stays_dirty_from_its_constructor() {
    let sent = |name: &str, extra: &Compound| {
        let mut entity = decoded_with(name, extra);
        let type_id = entity.base.type_id;
        let slot = crate::entity::data::index(type_id, "DATA_HEALTH_ID").unwrap();
        assert_eq!(
            entity.base.data.get(slot),
            None,
            "{name}: not in the pairing"
        );
        let packed = entity.base.data.pack_dirty_typed(type_id);
        packed.into_iter().find(|(index, _)| *index == slot)
    };
    let none = Compound::new();
    assert_eq!(sent("magma_cube", &none), Some((9, DataValue::Float(1.0))));
    assert_eq!(sent("slime", &none), Some((9, DataValue::Float(1.0))));
    assert_eq!(sent("creaking", &none), None);
    // A zombie stored at 1 health: the default again, dirty all the same.
    let hurt = Compound::new().with("Health", Tag::Float(1.0));
    assert_eq!(sent("zombie", &hurt), Some((9, DataValue::Float(1.0))));
}

/// A raider that left its raid keeps no `RaidId` in its save.
#[test]
fn a_raid_id_taken_back_leaves_the_save() {
    let mut entity = decoded_with("pillager", &Compound::new().with("RaidId", 7));
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("a mob");
    };
    let raider = mob.species.raider_mut().unwrap();
    assert_eq!(raider.raid, Some(7));
    raider.raid = None;
    let saved = crate::entity::nbt::encode(&entity).unwrap();
    assert_eq!(saved.get("RaidId"), None);
}

/// A waypoint icon set back to the default keeps no `locator_bar_icon` in the save.
#[test]
fn a_waypoint_icon_taken_back_leaves_the_save() {
    let icon = Compound::new()
        .with("style", "minecraft:default")
        .with("color", 0x00ff_0000);
    let mut entity = decoded_with("pig", &Compound::new().with("locator_bar_icon", icon));
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("a mob");
    };
    assert!(mob.living.waypoint_icon.has_data());
    mob.living.waypoint_icon = crate::living::WaypointIcon::default();
    let saved = crate::entity::nbt::encode(&entity).unwrap();
    assert_eq!(saved.get("locator_bar_icon"), None);
}

/// A level random answering from a script and recording which draws were asked, in order.
struct Scripted {
    floats: std::collections::VecDeque<f32>,
    tier: i32,
    asked: String,
}

impl RandomSource for Scripted {
    fn next_long(&mut self) -> i64 {
        unreachable!("nextLong")
    }

    fn next_int(&mut self) -> i32 {
        unreachable!("nextInt()")
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        assert_eq!(bound, 3);
        self.asked.push('i');
        self.tier
    }

    fn next_float(&mut self) -> f32 {
        self.asked.push('f');
        self.floats.pop_front().expect("a scripted float")
    }

    fn next_double(&mut self) -> f64 {
        unreachable!("nextDouble")
    }
}

/// The armour draws: the gate, the tier, three upgrades, then one stop roll before every
/// piece but the first, drawn even for a slot that is already filled.
#[test]
fn armour_draws_gate_tier_upgrades_and_stop_rolls() {
    use plank_items::components::equippable::EquipmentSlot;

    let run = |floats: &[f32], filled: bool| {
        let mut world = oracle_world(3);
        let mut entity = oracle_mob(&mut world, "skeleton");
        let difficulty = DifficultyInstance::at(&world, BlockPos::new(64, 64, 64));
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("a mob");
        };
        if filled {
            mob.mob.equipment.set(
                EquipmentSlot::Chest,
                plank_items::ItemStack::of(
                    plank_items::ItemId::from_name("minecraft:stick").unwrap(),
                    1,
                ),
            );
        }
        let mut level = Scripted {
            floats: floats.iter().copied().collect(),
            tier: 2,
            asked: String::new(),
        };
        spawn::Finalize {
            world: &mut world,
            mob,
            difficulty,
            hard: true,
            reason: SpawnReason::Natural,
            id: 0,
            vehicle: None,
            discarded: false,
            level: Some(&mut level),
        }
        .armour();
        assert!(level.floats.is_empty(), "unused: {:?}", level.floats);
        let worn = [
            EquipmentSlot::Head,
            EquipmentSlot::Chest,
            EquipmentSlot::Legs,
            EquipmentSlot::Feet,
        ]
        .map(|slot| {
            let stack = mob.mob.equipment.get(slot);
            (!stack.is_empty()).then(|| stack.item())
        });
        (level.asked, worn)
    };
    let id = |name: &str| plank_items::ItemId::from_name(name);

    // A failed gate draws nothing else.
    assert_eq!(run(&[1.0], false), ("f".to_owned(), [None; 4]));
    // Two upgrades from tier 2 (iron); the second stop roll ends it before the legs.
    let (asked, worn) = run(&[-1.0, 0.0, 0.5, 0.0, 0.9, 0.05], false);
    assert_eq!(asked, "fiffff".to_owned() + "f");
    assert_eq!(
        worn,
        [
            id("minecraft:iron_helmet"),
            id("minecraft:iron_chestplate"),
            None,
            None
        ]
    );
    let (asked, worn) = run(&[-1.0, 0.5, 0.5, 0.5, 0.9, 0.9, 0.9], true);
    assert_eq!(asked, "fiffffff");
    assert_eq!(
        worn,
        [
            id("minecraft:golden_helmet"),
            id("minecraft:stick"),
            id("minecraft:golden_leggings"),
            id("minecraft:golden_boots")
        ]
    );
}
