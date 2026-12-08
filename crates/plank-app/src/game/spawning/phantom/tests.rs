//! The phantom spawner (M11c1 PH) against Paper's `custom_spawner.digest`, and its rules.

use std::fmt::Write as _;

use plank_game::entity::{Entity, EntityKind};
use plank_game::loot::random::{LegacyRandom, RandomSource};
use plank_game::world::memory::MemoryWorld;
use plank_game::world::{BlockWorld, PlayerFacts};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, GameMode, Vec3};
use sha2::{Digest, Sha256};

use super::PhantomSpawner;

/// The oracle's `custom_spawner.digest` and the script of its cases.
const DIGEST: &str =
    include_str!("../../../../../plank-game/src/entity/ai/testdata/custom_spawner.digest");
const SCRIPT: &str = include_str!("../../../../../plank-game/src/entity/ai/testdata/c1.fx");

/// The oracle's fixture origin: fixture (x, y, z) is world (64 + x, 64 + y, 64 + z).
const ORIGIN: i32 = 64;

fn sha16(line: &str) -> String {
    Sha256::digest(line.as_bytes())[..8]
        .iter()
        .fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

/// Java's `Tag.toString` with compound keys sorted (the oracle's `canon`).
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
        Tag::String(s) => {
            let q = if s.contains('"') && !s.contains('\u{27}') {
                '\u{27}'
            } else {
                '"'
            };
            let mut out = String::from(q);
            for c in s.chars() {
                if c == '\\' || c == q {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push(q);
            out
        }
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

fn canon_compound(compound: &Compound) -> String {
    let mut keys: Vec<&str> = compound.iter().map(|(k, _)| k).collect();
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let parts: Vec<String> = keys
        .iter()
        .filter_map(|k| compound.get(k).map(|v| format!("{k}:{}", canon(v))))
        .collect();
    format!("{{{}}}", parts.join(","))
}

/// One `case phantom` line.
#[derive(Debug)]
struct Case {
    idx: usize,
    seed: i64,
    ticks: i32,
    diff: &'static str,
    time: i64,
    players: String,
}

fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    let mut in_fixture = false;
    let mut idx = 0;
    for line in SCRIPT.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("fixture ") {
            in_fixture = name.trim() == "c1p_terrain";
        }
        if !in_fixture {
            continue;
        }
        let Some(rest) = line.strip_prefix("case ") else {
            continue;
        };
        let parts: Vec<&str> = rest.split(' ').collect();
        if !matches!(parts[0], "phantom" | "patrol") {
            continue;
        }
        if parts[0] == "phantom" {
            let get = |key: &str| {
                parts[1..]
                    .iter()
                    .find_map(|p| p.strip_prefix(key).and_then(|v| v.strip_prefix('=')))
            };
            out.push(Case {
                idx,
                seed: get("seed").unwrap().parse().unwrap(),
                ticks: get("ticks").map_or(1, |v| v.parse().unwrap()),
                diff: if get("diff") == Some("hard") {
                    "hard"
                } else {
                    "normal"
                },
                time: get("time").map_or(18000, |v| v.parse().unwrap()),
                players: get("players").unwrap_or("8,-124,8").to_owned(),
            });
        }
        idx += 1;
    }
    out
}

/// A flat level like the oracle's: terrain at fixture y -125, sea level -63, the case's time.
fn level(case: &Case, dark: i32, moon: f32) -> (MemoryWorld, Vec<PlayerFacts>) {
    let mut world = MemoryWorld::new();
    let plains = plank_game::environment::climate::biome_id("minecraft:plains").unwrap_or(0);
    world.fill_biome(plains);
    world.set_sea_level(-63);
    for x in [64, 72, 80, 96, 104] {
        for z in [64, 72, 80, 96, 104] {
            world.put(BlockPos::new(x, -61, z), 0);
        }
    }
    world.fill_sky_light(15);
    let context = world.context();
    context.environment.difficulty = if case.diff == "hard" { 3 } else { 2 };
    context.environment.day_time = case.time;
    context.environment.sky_darken = if case.time == 18000 { dark } else { 0 };
    context.environment.moon_brightness = moon;
    let mut players = Vec::new();
    for (n, spec) in case.players.split(';').enumerate() {
        let mut parts = spec.split(':');
        let at: Vec<i32> = parts
            .next()
            .unwrap()
            .split(',')
            .map(|v| v.parse().unwrap())
            .collect();
        let feet = Vec3::new(
            f64::from(ORIGIN + at[0]) + 0.5,
            f64::from(ORIGIN + at[1]),
            f64::from(ORIGIN + at[2]) + 0.5,
        );
        let mut facts = PlayerFacts::standing(i32::try_from(n).unwrap() + 100, feet);
        facts.time_since_rest = parts.next().map_or(0, |v| v.parse().unwrap());
        world.add_player(facts);
        players.push(facts);
    }
    (world, players)
}

/// Known difference (the lead's FW1 note, for the level random this time): Paper's level random
/// returns `nextDouble` at float precision (`(float) combined × 1.110223E-16F`), Plank's `L`
/// multiplies in double as the official jar's does. The follow range's spawn bonus (the
/// triangle of two such doubles) is recomputed Paper's way: the pair of draws that makes
/// Plank's amount is found in the case's stream and its two doubles are rounded to floats.
#[allow(
    clippy::cast_precision_loss,
    reason = "Java's long to double and float conversions"
)]
fn paper_precision(nbt: &str, seed: i64) -> String {
    use plank_items::ops::java_double_string;
    const KEY: &str = "{amount:";
    let unit = f64::from(1.110_223e-16_f32);
    let plank_double =
        |upper: i32, lower: i32| (((i64::from(upper) << 27) + i64::from(lower)) as f64) * unit;
    let paper_double = |upper: i32, lower: i32| {
        f64::from((((i64::from(upper) << 27) + i64::from(lower)) as f32) * 1.110_223e-16_f32)
    };
    let mut out = nbt.to_owned();
    let mut from = 0;
    while let Some(at) = out[from..].find(KEY) {
        let start = from + at + KEY.len();
        let end = start + out[start..].find('d').unwrap();
        let amount: f64 = out[start..end].parse().unwrap();
        let mut stream = LegacyRandom::new(seed);
        let mut text = out[start..end].to_owned();
        for _ in 0..2000 {
            let mut a = stream.clone();
            let (u1, l1, u2, l2) = (a.next(26), a.next(27), a.next(26), a.next(27));
            let candidate =
                0.0 + 0.114_850_000_000_000_01 * (plank_double(u1, l1) - plank_double(u2, l2));
            if candidate.to_bits() == amount.to_bits() {
                let paper =
                    0.0 + 0.114_850_000_000_000_01 * (paper_double(u1, l1) - paper_double(u2, l2));
                text = java_double_string(paper);
                break;
            }
            stream.next(1);
        }
        out.replace_range(start..end, &text);
        from = start + text.len();
    }
    out
}

fn hx(value: f64) -> String {
    format!("{:x}", value.to_bits())
}

/// The oracle's `K` line and `M` lines of `case` under the assumed sky darkening and moon.
fn lines(case: &Case, dark: i32, moon: f32) -> (String, Vec<String>) {
    let (mut world, players) = level(case, dark, moon);
    world.seed_randoms(case.seed + 1000, case.seed, 0);
    let mut spawner = PhantomSpawner::default();
    for _ in 0..case.ticks {
        spawner.tick(&mut world, &players, true);
    }
    let lr = world.context().random.next_long();
    let er = world.context().entity_random.next_long();
    let environment = world.context_ref().environment;
    let mut mobs: Vec<&Entity> = world
        .context_ref()
        .entities
        .iter()
        .filter(|e| matches!(e.kind, EntityKind::Mob(_)))
        .collect();
    mobs.sort_by_key(|e| e.base.id);
    let k = format!(
        "K c1p_terrain {} phantom {} ticks={} diff={} time={} players={} dark={} bright={} n={} lr={lr:x} er={er:x}",
        case.idx,
        case.seed,
        case.ticks,
        case.diff,
        case.time,
        case.players,
        environment.sky_darken,
        environment.sky_darken < 4,
        mobs.len()
    );
    let mut ms = Vec::new();
    for (n, mob) in mobs.iter().enumerate() {
        let mut nbt = plank_game::entity::nbt::encode(mob).unwrap_or_default();
        nbt.remove("id");
        nbt.remove("UUID");
        nbt.retain(|k, _| {
            !(k.starts_with("Bukkit") || k.starts_with("Paper") || k.starts_with("Spigot"))
        });
        ms.push(format!(
            "M c1p_terrain {} {n} phantom pos={},{},{} nbt={}",
            case.idx,
            hx(mob.base.pos.x - f64::from(ORIGIN)),
            hx(mob.base.pos.y - f64::from(ORIGIN)),
            hx(mob.base.pos.z - f64::from(ORIGIN)),
            paper_precision(&canon_compound(&nbt), case.seed)
        ));
    }
    (k, ms)
}

fn digest() -> std::collections::BTreeMap<String, String> {
    DIGEST
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| l.rsplit_once(' '))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// Every phantom case of the oracle: the `K` line (the draws left in both random sources, the
/// number spawned) and each phantom's saved data hash as Paper's.
#[test]
fn m11c1_ph_spawner_matches_the_custom_spawner_oracle() {
    let digest = digest();
    let mut failures = Vec::new();
    let mut checked = 0;
    let mut spawned = 0;
    for case in cases() {
        // Candidates for what the oracle's level had at time 18000: the sky darkening and
        // the moon brightness; the first that matches the `K` line is the one used.
        let mut k_line = String::new();
        let mut found = None;
        for (dark, moon) in [(11, 1.0_f32), (11, 0.0), (10, 1.0), (12, 1.0), (9, 1.0)] {
            let (k, ms) = lines(&case, dark, moon);
            let key = format!("K c1p_terrain {}", case.idx);
            if digest.get(&key) == Some(&sha16(&k)) {
                found = Some(ms);
                break;
            }
            if k_line.is_empty() {
                k_line = k;
            }
        }
        checked += 1;
        let Some(ms) = found else {
            failures.push(k_line);
            continue;
        };
        for (n, m) in ms.iter().enumerate() {
            spawned += 1;
            let key = format!("M c1p_terrain {} {n}", case.idx);
            if digest.get(&key) != Some(&sha16(m)) {
                failures.push(m.clone());
            }
        }
    }
    assert_eq!(checked, 15);
    assert_eq!(spawned, 20, "the digest holds 20 phantoms");
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

// ---------------------------------------------------------------------------------------------
// The rules, one at a time
// ---------------------------------------------------------------------------------------------

fn night_world(rest: i32, mode: GameMode) -> (MemoryWorld, Vec<PlayerFacts>) {
    let case = Case {
        idx: 0,
        seed: 0,
        ticks: 1,
        diff: "hard",
        time: 18000,
        players: "8,-124,8".to_owned(),
    };
    let (world, mut players) = level(&case, 11, 1.0);
    players[0].time_since_rest = rest;
    players[0].game_mode = mode;
    (world, players)
}

fn spawn_many(world: &mut MemoryWorld, players: &[PlayerFacts], ticks: i32) -> i32 {
    let mut spawner = PhantomSpawner::default();
    (0..ticks).map(|_| spawner.tick(world, players, true)).sum()
}

#[test]
fn m11c1_ph_a_rested_player_and_creative_and_spectators_attract_none() {
    // A time since rest of 72 000 or less never reaches the insomnia start (nextInt(value) <
    // value).
    let (mut world, players) = night_world(72_000, GameMode::Survival);
    world.seed_randoms(1, 2, 3);
    assert_eq!(spawn_many(&mut world, &players, 6000), 0);
    let (mut world, players) = night_world(10_000_000, GameMode::Creative);
    world.seed_randoms(1, 2, 3);
    assert_eq!(spawn_many(&mut world, &players, 6000), 0);
    let (mut world, mut players) = night_world(10_000_000, GameMode::Survival);
    players[0].spectator = true;
    world.seed_randoms(1, 2, 3);
    assert_eq!(spawn_many(&mut world, &players, 6000), 0);
    // An insomniac survival player gets some.
    let (mut world, players) = night_world(10_000_000, GameMode::Survival);
    world.seed_randoms(1, 2, 3);
    assert!(spawn_many(&mut world, &players, 6000) > 0);
}

#[test]
fn m11c1_ph_daylight_the_rule_and_peaceful_stop_it() {
    let (mut world, players) = night_world(10_000_000, GameMode::Survival);
    world.seed_randoms(1, 2, 3);
    world.context().environment.sky_darken = 4;
    assert_eq!(spawn_many(&mut world, &players, 6000), 0, "too bright");
    let (mut world, players) = night_world(10_000_000, GameMode::Survival);
    world.seed_randoms(1, 2, 3);
    world.context().rules.spawn_phantoms = false;
    assert_eq!(spawn_many(&mut world, &players, 6000), 0, "the rule");
    let (mut world, players) = night_world(10_000_000, GameMode::Survival);
    world.seed_randoms(1, 2, 3);
    let mut spawner = PhantomSpawner::default();
    assert_eq!(spawner.tick(&mut world, &players, false), 0, "no enemies");
    assert_eq!(spawner.next_tick, 0, "and it did not count down");
}

#[test]
fn m11c1_ph_the_attempt_delay_is_60_to_119_seconds() {
    for seed in 0..40 {
        let (mut world, players) = night_world(0, GameMode::Survival);
        world.seed_randoms(1, seed, 3);
        let mut spawner = PhantomSpawner::default();
        spawner.tick(&mut world, &players, true);
        // `nextTick` went down by one before the 60 to 119 seconds were added.
        assert!(
            (60 * 20 - 1..=119 * 20 - 1).contains(&spawner.next_tick),
            "{}",
            spawner.next_tick
        );
    }
}

#[test]
fn m11c1_ph_a_pass_draws_nothing_when_not_due() {
    let (mut world, players) = night_world(10_000_000, GameMode::Survival);
    world.seed_randoms(7, 8, 9);
    let mut spawner = PhantomSpawner { next_tick: 100 };
    spawner.tick(&mut world, &players, true);
    assert_eq!(spawner.next_tick, 99);
    let context = world.context();
    assert_eq!(
        context.random.next_long(),
        plank_game::loot::random::LegacyRandom::new(8).next_long()
    );
}
