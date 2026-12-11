//! Weather strikes: the draw rule and the `thunder.digest` oracle (M11c1 LT).

use std::collections::BTreeMap;

use plank_types::{BlockPos, ChunkPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::oracle_c1::{SCRIPT, THUNDER, entries};
use crate::entity::ai::path::fixture::{self, Fixture, hxd, ints, options, sha16};
use crate::loot::random::LegacyRandom;
use crate::world::memory::MemoryWorld;
use crate::world::random::PositionLcg;

/// `Level.addend` of the position generator.
const ADDEND: i32 = 1_013_904_223;

fn stormy(world: &mut MemoryWorld) {
    let environment = &mut world.context().environment;
    environment.raining = true;
    environment.thundering = true;
    environment.rain_level = 1.0;
    environment.thunder_level = 1.0;
    environment.difficulty = 2;
    environment.day_time = 0;
}

/// Raining without thunder, or thundering without rain, draws nothing; a storm draws one
/// `nextInt(100000)` per chunk and, without a strike, nothing else.
#[test]
fn thunder_draws_once_per_chunk_only_in_a_storm() {
    for (raining, thundering, draws) in [(true, false, 0), (false, true, 0), (true, true, 1)] {
        let mut world = MemoryWorld::new();
        world.put(
            BlockPos::new(8, 63, 8),
            plank_data::blocks::default_state("minecraft:stone").unwrap(),
        );
        stormy(&mut world);
        world.context().environment.raining = raining;
        world.context().environment.thundering = thundering;
        // Seed 0's first `nextInt(100000)` is not 0: no strike.
        world.context().random = LegacyRandom::new(0);
        assert_eq!(tick_chunk(&mut world, ChunkPos::new(0, 0)), None);
        let mut expected = LegacyRandom::new(0);
        for _ in 0..draws {
            expected.next_int_bounded(THUNDER_CHANCE);
        }
        assert_eq!(
            world.context().random.next_long(),
            expected.next_long(),
            "raining {raining} thundering {thundering}"
        );
    }
}

/// The `c1w_` fixtures of the script (the other fixtures use ops the path parser does not
/// read).
fn thunder_fixtures() -> Vec<Fixture> {
    let mut text = String::new();
    let mut keep = false;
    for line in SCRIPT.lines() {
        if let Some(name) = line.strip_prefix("fixture ") {
            keep = name.trim().starts_with("c1w_");
        }
        if keep {
            text.push_str(line);
            text.push('\n');
        }
        if line.trim() == "end" {
            keep = false;
        }
    }
    fixture::parse(&text)
}

/// One `W` line: `tickThunder` on the case's chunk with the level random seeded with `seed`
/// and the position generator at its low 32 bits (see `ThunderGolden` in the oracle notes).
fn thunder_line(f: &Fixture, idx: usize, opts: &BTreeMap<String, String>, seed: i64) -> String {
    let mut world = f.world();
    // The oracle's flat plains; the biome zoom may read the neighbouring chunks' cells.
    let plains = crate::environment::climate::biome_id("minecraft:plains").unwrap_or(0);
    world.fill_biome(plains);
    for x in [48, 64, 80] {
        for z in [48, 64, 80] {
            world.put(BlockPos::new(x, 0, z), 0);
        }
    }
    world.light_all();
    stormy(&mut world);
    let diff = opts.get("diff").map_or("normal", String::as_str);
    world.context().environment.difficulty = match diff {
        "easy" => 1,
        "hard" => 3,
        _ => 2,
    };
    world.context().rules.spawn_mobs = true;
    if let Some(mobs) = opts.get("mobs") {
        for mob in mobs.split(';') {
            let (kind, at) = mob.split_once('@').unwrap();
            let (x, y, z) = ints(at);
            world.add_mob(
                &format!("minecraft:{kind}"),
                Vec3::new(
                    f64::from(64 + x) + 0.5,
                    f64::from(64 + y),
                    f64::from(64 + z) + 0.5,
                ),
            );
        }
    }
    let (cx, cz) = {
        let (x, z) = opts
            .get("chunk")
            .and_then(|c| c.split_once(','))
            .unwrap_or(("4", "4"));
        (x.parse::<i32>().unwrap(), z.parse::<i32>().unwrap())
    };
    #[allow(clippy::cast_possible_truncation, reason = "the oracle's (int) seed")]
    let rv = seed as i32;
    world.context().random = LegacyRandom::new(seed);
    world.context().position_lcg = PositionLcg::new(rv);
    let strike = tick_chunk(&mut world, ChunkPos::new(cx, cz));
    let lr = world.context().random.next_long();
    let rvout = if world.context_ref().position_lcg == PositionLcg::new(rv) {
        rv
    } else {
        rv.wrapping_mul(3).wrapping_add(ADDEND)
    };
    let rel = |v: f64| hxd(v - 64.0);
    let bolts: Vec<String> = world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Lightning(bolt) => Some(format!(
                "{},{},{},{}",
                rel(e.base.pos.x),
                rel(e.base.pos.y),
                rel(e.base.pos.z),
                bolt.visual_only
            )),
            _ => None,
        })
        .collect();
    // Decision L7: the strike spawns the trap horse at the struck block; the line keeps its
    // position (the horse itself is checked by the skeleton horse tests).
    let horses: Vec<String> = strike
        .filter(|s| s.trap)
        .map(|s| {
            format!(
                "{},{},{},true",
                rel(f64::from(s.pos.x)),
                rel(f64::from(s.pos.y)),
                rel(f64::from(s.pos.z))
            )
        })
        .into_iter()
        .collect();
    let list = |v: &[String]| {
        if v.is_empty() {
            "-".to_owned()
        } else {
            v.join(";")
        }
    };
    let rods = f
        .ops
        .iter()
        .filter(|op| op[0] == "set" && op[4].starts_with("lightning_rod"))
        .count();
    format!(
        "W {} {idx} {seed} chunk={cx},{cz} diff={diff} rv={rv} bolts={} horses={} lr={lr:x} rvout={rvout} rods={rods}",
        f.name,
        list(&bolts),
        list(&horses),
    )
}

/// `thunder.digest`: every `W` line of the official jar (the strike column, the rod and the
/// entity searches, the trap roll, the bolt, the level random and position generator after).
#[test]
fn m11c1_lt_thunder_oracle() {
    let fixtures = thunder_fixtures();
    let digest = entries(THUNDER);
    let mut checked = 0;
    let mut failures = Vec::new();
    for (key, hash) in &digest {
        let parts: Vec<&str> = key.split(' ').collect();
        let (name, idx, seed) = (
            parts[1],
            parts[2].parse::<usize>().unwrap(),
            parts[3].parse::<i64>().unwrap(),
        );
        let f = fixtures.iter().find(|f| f.name == name).unwrap();
        let case = f
            .cases
            .iter()
            .filter(|c| c[1] == "thunder")
            .nth(idx)
            .unwrap();
        let line = thunder_line(f, idx, &options(case, 2), seed);
        if sha16(&line) != *hash {
            failures.push(line);
        }
        checked += 1;
    }
    assert!(checked >= 30, "{checked} cases");
    assert!(failures.is_empty(), "mismatches:\n{}", failures.join("\n"));
}
