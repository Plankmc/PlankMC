//! The `boat.digest` replay (M11d BT): the Java `BoatGolden` fixture and its per-tick trace,
//! reimplemented in Rust in this crate's own words.
//!
//! Each case of `fixtures-boat/boat.fx` runs on a fresh copy of the fixed fixture (a stone
//! base, a four-deep water pool, an ice lane and a land lane, at the Java harness's origin).
//! The boat spawns at the case position with its yaw and initial motion, its riders are
//! mounted (the `rider=` ones forced, the `try=` ones under the real capacity and
//! eye-in-water rules), the boat random and the level random are seeded, and the boat is
//! ticked by hand for 200 ticks. Like the Java harness, a boat with passengers gets the
//! scripted input and a `controlBoat` call right before each level tick (the client step the
//! server normally receives as a move-vehicle packet).
//!
//! One `B` line is printed per tick before it (tick 0 is the state before the first level
//! tick), plus the `H` line and the final `R` fingerprint. The case text (the `H` line, the
//! `B` lines of ticks 0..=200 and the `R` line, joined by one LF, no trailing LF) is hashed
//! as the first eight bytes of its SHA-256 in hex and compared with `testdata/boat.digest`.
//!
//! When a file `boat_cases.txt` sits next to this module (a local debugging copy of the
//! Java trace, not committed), a mismatching case reports its first differing line with
//! both texts.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    reason = "test data and vanilla's exact numbers"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use plank_types::{BlockPos, Vec3};
use sha2::{Digest, Sha256};

use super::{BoatStatus, VehicleCtx, control_boat, ground_friction, water_level_above};
use crate::entity::players::NoPlayers;
use crate::entity::vehicle::VehicleKind;
use crate::entity::{EntityKind, mount};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

/// The Java harness's world origin (`MobSupport.OX/OY/OZ`).
const ORIGIN: [i32; 3] = [64, 64, 64];

/// One `case boat` of the fixture.
struct Case {
    label: &'static str,
    /// The fixture's raw position text, printed in the `H` line.
    start: &'static str,
    /// The fixture position (x, y, z).
    pos: [f64; 3],
    /// The initial lateral motion.
    motion: [f64; 2],
    yaw: f32,
    /// `oak_boat` or `chest_boat`.
    kind: &'static str,
    /// `rider=` specs (forced riders).
    riders: &'static [&'static str],
    /// `try=` specs (the real `canAddPassenger` decides).
    tries: &'static [&'static str],
    /// `input=` windows: start, end, flags (l 1, r 2, u 4, d 8).
    input: &'static [(i32, i32, u8)],
    /// The raw `input=` text for the `H` line.
    input_text: &'static str,
    ticks: i32,
    seed: i64,
    lseed: i64,
}

/// The thirteen cases of `fixtures-boat/boat.fx` in order.
const CASES: &[Case] = &[
    Case {
        label: "water_float",
        start: "6,3.5,8",
        pos: [6.0, 3.5, 8.0],
        motion: [0.0, 0.0],
        yaw: 0.0,
        kind: "oak_boat",
        riders: &[],
        tries: &[],
        input: &[],
        input_text: "-",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
    Case {
        label: "water_submerged",
        start: "6,1,8",
        pos: [6.0, 1.0, 8.0],
        motion: [0.0, 0.0],
        yaw: 0.0,
        kind: "oak_boat",
        riders: &[],
        tries: &[],
        input: &[],
        input_text: "-",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
    Case {
        label: "water_motion",
        start: "6,3.5,8",
        pos: [6.0, 3.5, 8.0],
        motion: [0.3, 0.0],
        yaw: 0.0,
        kind: "oak_boat",
        riders: &[],
        tries: &[],
        input: &[],
        input_text: "-",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
    Case {
        label: "water_drop",
        start: "6,8,8",
        pos: [6.0, 8.0, 8.0],
        motion: [0.0, 0.0],
        yaw: 0.0,
        kind: "oak_boat",
        riders: &[],
        tries: &[],
        input: &[],
        input_text: "-",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
    Case {
        label: "water_forward_zombie",
        start: "6,3.5,8",
        pos: [6.0, 3.5, 8.0],
        motion: [0.0, 0.0],
        yaw: -90.0,
        kind: "oak_boat",
        riders: &["zombie"],
        tries: &[],
        input: &[(0, 49, 4), (100, 149, 4)],
        input_text: "u:0-49,u:100-149",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
    Case {
        label: "water_turn_zombie",
        start: "6,3.5,8",
        pos: [6.0, 3.5, 8.0],
        motion: [0.0, 0.0],
        yaw: 0.0,
        kind: "oak_boat",
        riders: &["zombie"],
        tries: &[],
        input: &[(0, 199, 1)],
        input_text: "l:0-199",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
    Case {
        label: "water_two_passengers",
        start: "6,3.5,8",
        pos: [6.0, 3.5, 8.0],
        motion: [0.0, 0.0],
        yaw: -90.0,
        kind: "oak_boat",
        riders: &["zombie", "zombie"],
        tries: &[],
        input: &[(0, 49, 4), (100, 149, 4)],
        input_text: "u:0-49,u:100-149",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
    Case {
        label: "water_chest_second_refused",
        start: "6,3.5,8",
        pos: [6.0, 3.5, 8.0],
        motion: [0.0, 0.0],
        yaw: -90.0,
        kind: "chest_boat",
        riders: &["zombie"],
        tries: &["zombie"],
        input: &[(0, 49, 4), (100, 149, 4)],
        input_text: "u:0-49,u:100-149",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
    Case {
        label: "water_try_submerged",
        start: "6,1,8",
        pos: [6.0, 1.0, 8.0],
        motion: [0.0, 0.0],
        yaw: 0.0,
        kind: "oak_boat",
        riders: &[],
        tries: &["zombie"],
        input: &[],
        input_text: "-",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
    Case {
        label: "ice_glide",
        start: "6,0,22",
        pos: [6.0, 0.0, 22.0],
        motion: [0.5, 0.0],
        yaw: 0.0,
        kind: "oak_boat",
        riders: &[],
        tries: &[],
        input: &[],
        input_text: "-",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
    Case {
        label: "ice_forward_zombie",
        start: "6,0,22",
        pos: [6.0, 0.0, 22.0],
        motion: [0.0, 0.0],
        yaw: -90.0,
        kind: "oak_boat",
        riders: &["zombie"],
        tries: &[],
        input: &[(0, 9, 4)],
        input_text: "u:0-9",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
    Case {
        label: "land_glide",
        start: "6,0,34",
        pos: [6.0, 0.0, 34.0],
        motion: [0.5, 0.0],
        yaw: 0.0,
        kind: "oak_boat",
        riders: &[],
        tries: &[],
        input: &[],
        input_text: "-",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
    Case {
        label: "land_forward_zombie",
        start: "6,0,34",
        pos: [6.0, 0.0, 34.0],
        motion: [0.0, 0.0],
        yaw: -90.0,
        kind: "oak_boat",
        riders: &["zombie"],
        tries: &[],
        input: &[(0, 199, 4)],
        input_text: "u:0-199",
        ticks: 200,
        seed: 0,
        lseed: 12_648_430,
    },
];

/// The fixed fixture: stone base, water pool, ice lane (the land lane is the base).
fn fixture(world: &mut MemoryWorld) {
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    let ice = plank_data::blocks::default_state("minecraft:ice").unwrap();
    let [ox, oy, oz] = ORIGIN;
    for x in ox..ox + 60 {
        for z in oz..oz + 40 {
            world.put(BlockPos::new(x, oy - 1, z), stone);
        }
    }
    for x in ox + 2..=ox + 56 {
        for y in oy..=oy + 3 {
            for z in oz + 2..=oz + 14 {
                world.put(BlockPos::new(x, y, z), water);
            }
        }
    }
    for x in ox + 2..=ox + 44 {
        for z in oz + 18..=oz + 26 {
            world.put(BlockPos::new(x, oy - 1, z), ice);
        }
    }
}

/// `MobSupport.hx(double)`: the raw IEEE bits, hex, no leading zeros.
fn hx_d(value: f64) -> String {
    format!("{:x}", value.to_bits())
}

/// `MobSupport.hx(float)`.
fn hx_f(value: f32) -> String {
    format!("{:x}", value.to_bits())
}

/// `Long.toHexString` of a long's two's complement.
fn hx_l(value: i64) -> String {
    format!("{:x}", value.cast_unsigned())
}

fn status_name(status: Option<BoatStatus>) -> &'static str {
    match status {
        Some(BoatStatus::InWater) => "IN_WATER",
        Some(BoatStatus::UnderWater) => "UNDER_WATER",
        Some(BoatStatus::UnderFlowingWater) => "UNDER_FLOWING_WATER",
        Some(BoatStatus::OnLand) => "ON_LAND",
        Some(BoatStatus::InAir) => "IN_AIR",
        None => "-",
    }
}

fn flags_at(windows: &[(i32, i32, u8)], tick: i32) -> u8 {
    let mut bits = 0;
    for &(start, end, flag) in windows {
        if tick >= start && tick <= end {
            bits |= flag;
        }
    }
    bits
}

fn is_under_water(status: Option<BoatStatus>) -> bool {
    matches!(
        status,
        Some(BoatStatus::UnderWater | BoatStatus::UnderFlowingWater)
    )
}

/// The `H` line.
fn head(world: &MemoryWorld, case: &Case, index: usize, rides: &[String]) -> String {
    let id = world
        .context_ref()
        .entities
        .iter()
        .find(|e| {
            matches!(
                &e.kind,
                EntityKind::Vehicle(v) if matches!(v.kind, VehicleKind::Boat { .. })
            )
        })
        .map(|e| e.base.id)
        .unwrap();
    let base = &world.context_ref().entities.get(id).unwrap().base;
    let entity = if case.kind == "chest_boat" {
        "oak_chest_boat"
    } else {
        "oak_boat"
    };
    let rides = if rides.is_empty() {
        "-".to_owned()
    } else {
        rides.join(",")
    };
    let control = if base.passenger_ids.is_empty() {
        "server-direct"
    } else {
        "harness-injected"
    };
    format!(
        "H dm_boat {} {} start={} type={} mot={},{} yaw={} ticks={} seed={} lseed={} rides={} input={} control={} dims={}x{}",
        case.label,
        index,
        case.start,
        entity,
        hx_d(case.motion[0]),
        hx_d(case.motion[1]),
        hx_f(case.yaw),
        case.ticks,
        case.seed,
        case.lseed,
        rides,
        case.input_text,
        control,
        hx_f(base.width),
        hx_f(base.height),
    )
}

/// One `B` line.
fn dump(world: &MemoryWorld, id: i32, label: &str, index: usize, tick: i32) -> String {
    let entity = world.context_ref().entities.get(id).unwrap();
    let base = &entity.base;
    let EntityKind::Vehicle(vehicle) = &entity.kind else {
        panic!("a vehicle")
    };
    let crate::entity::vehicle::VehicleData::Boat(data) = &vehicle.data else {
        panic!("a boat")
    };
    let aabb = base.bounding_box();
    let p = base.pos;
    let m = base.motion;
    let controlling = base
        .passenger_ids
        .first()
        .is_some_and(|rider| world.players().iter().any(|p| p.entity_id == *rider));
    let pad = |side: bool| i32::from(side && controlling);
    let mut line = format!(
        "B dm_boat {label} {index} {tick} pos={},{},{} mot={},{},{} rot={},{} drot={} st={}/{} gnd={} hc={} vc={} under={} wlvl={} wabove={} fric={} lfric={} in={}{}{}{} pad={}{} pax={}",
        hx_d(p.x),
        hx_d(p.y),
        hx_d(p.z),
        hx_d(m.x),
        hx_d(m.y),
        hx_d(m.z),
        hx_f(base.yaw),
        hx_f(base.pitch),
        hx_f(data.delta_rotation),
        status_name(data.status),
        status_name(data.old_status),
        i32::from(base.on_ground),
        i32::from(base.horizontal_collision),
        i32::from(base.vertical_collision),
        i32::from(is_under_water(data.status)),
        hx_d(data.water_level),
        hx_f(water_level_above(world, &aabb, data.last_yd)),
        hx_f(ground_friction(world, &aabb)),
        hx_f(data.land_friction),
        i32::from(data.input_left),
        i32::from(data.input_right),
        i32::from(data.input_up),
        i32::from(data.input_down),
        pad(data.paddle_left),
        pad(data.paddle_right),
        base.passenger_ids.len(),
    );
    if !base.passenger_ids.is_empty() {
        let types: Vec<&str> = base
            .passenger_ids
            .iter()
            .filter_map(|rider| {
                world
                    .context_ref()
                    .entities
                    .get(*rider)
                    .and_then(|e| crate::entity::types::type_name(e.base.type_id))
                    .map(|name| name.strip_prefix("minecraft:").unwrap_or(name))
            })
            .collect();
        write!(line, " paxType={}", types.join("+")).unwrap();
    }
    write!(
        line,
        " hurt={}/{} fd={} ooc={} lastyd={} age={}",
        vehicle.hurt_time,
        hx_f(vehicle.damage),
        hx_d(base.fall_distance),
        hx_f(data.out_of_control_ticks),
        hx_d(data.last_yd),
        base.tick_count,
    )
    .unwrap();
    line
}

/// Runs one case and returns its whole case text.
fn run_case(case: &Case, index: usize) -> String {
    let mut world = MemoryWorld::new();
    fixture(&mut world);
    let [ox, oy, oz] = ORIGIN;
    let pos = Vec3::new(
        f64::from(ox) + case.pos[0] + 0.5,
        f64::from(oy) + case.pos[1],
        f64::from(oz) + case.pos[2] + 0.5,
    );
    let name = if case.kind == "chest_boat" {
        "minecraft:oak_chest_boat"
    } else {
        "minecraft:oak_boat"
    };
    let kind = VehicleKind::of_name(name).unwrap();
    let id = kind.spawn(&mut world, pos, case.yaw).unwrap();
    if let Some(base) = world.context().entities.get_mut(id).map(|e| &mut e.base) {
        base.motion = Vec3::new(case.motion[0], 0.0, case.motion[1]);
    }
    let mut rides = Vec::new();
    for (specs, forced) in [(case.riders, true), (case.tries, false)] {
        for rider in specs {
            let rider_id = world.add_mob(&format!("minecraft:{rider}"), pos);
            let ok = mount::mount(&mut world, rider_id, id);
            rides.push(format!("{}{rider}:{ok}", if forced { "" } else { "try-" }));
        }
    }
    world.context().entity_random = JavaRandom::new(case.seed);
    world.context().random = LegacyRandom::new(case.lseed);

    let mut lines = vec![head(&world, case, index, &rides)];
    for tick in 0..=case.ticks {
        lines.push(dump(&world, id, case.label, index, tick));
        if tick == case.ticks {
            break;
        }
        let has_passengers = !world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .passenger_ids
            .is_empty();
        if has_passengers {
            let flags = flags_at(case.input, tick);
            if let Some(data) = super::boat_mut(&mut world, id) {
                data.input_left = flags & 1 != 0;
                data.input_right = flags & 2 != 0;
                data.input_up = flags & 4 != 0;
                data.input_down = flags & 8 != 0;
            }
            control_boat(&mut world, id);
        }
        // One level tick of the boat: `commonTick`, then the boat's tick without the
        // server-side control step (the harness injected it above).
        crate::entity::common_tick(&mut world.context().entities.get_mut(id).unwrap().base);
        let mut players = NoPlayers;
        let mut cx = VehicleCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        super::status_step(&mut cx);
        super::fluid_base_tick_and_float(&mut cx);
        super::move_step(&mut cx);
    }
    let mr = world.context().entity_random.next_long();
    let lr = world.context().random.next_long();
    lines.push(format!(
        "R dm_boat {} {} mr={} lr={}",
        case.label,
        index,
        hx_l(mr),
        hx_l(lr)
    ));
    lines.join("\n")
}

/// The committed digest entries: key to hash.
fn digests() -> BTreeMap<String, String> {
    let text = include_str!("../../ai/testdata/boat.digest");
    let mut entries = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if let Some((key, hash)) = line.rsplit_once(' ') {
            entries.insert(key.trim_end().to_owned(), hash.to_owned());
        }
    }
    entries
}

/// The local debugging copy of the Java trace, grouped by case label, when present.
fn golden() -> Option<BTreeMap<String, Vec<String>>> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/entity/vehicle/boat/boat_cases.txt"
    );
    let text = std::fs::read_to_string(path).ok()?;
    let mut cases: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in text.lines() {
        let label = line.split(' ').nth(2).unwrap_or_default();
        cases
            .entry(label.to_owned())
            .or_default()
            .push(line.to_owned());
    }
    Some(cases)
}

/// The first line that differs between the Java golden and the generated trace, with two
/// lines of context before it.
fn first_diff(golden: &[String], generated: &[String]) -> String {
    for (number, (java, rust)) in golden.iter().zip(generated.iter()).enumerate() {
        if java != rust {
            let from = number.saturating_sub(2);
            let mut out = String::new();
            for i in from..=number {
                write!(
                    out,
                    "\n  {i} java: {}\n  {i} rust: {}",
                    golden[i], generated[i]
                )
                .unwrap();
            }
            return out;
        }
    }
    if golden.len() == generated.len() {
        String::new()
    } else {
        format!(
            "\n  line count: java {} rust {}",
            golden.len(),
            generated.len()
        )
    }
}

/// `sha16`: the first eight bytes of the SHA-256, hex.
fn sha16(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::new();
    for byte in &digest[..8] {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

/// Every fixture case replays to the committed `boat.digest` hash.
#[test]
fn m11d_bt_boat_digest_replays() {
    let digests = digests();
    let golden = golden();
    let mut failures = Vec::new();
    for (index, case) in CASES.iter().enumerate() {
        let text = run_case(case, index);
        let hash = sha16(&text);
        let key = format!("dm_boat:{}", case.label);
        let Some(expected) = digests.get(&key) else {
            failures.push(format!("{key}: no committed digest entry"));
            continue;
        };
        if &hash == expected {
            continue;
        }
        let diff = golden
            .as_ref()
            .and_then(|cases| cases.get(case.label))
            .map_or_else(String::new, |java| {
                let rust: Vec<String> = text.lines().map(str::to_owned).collect();
                first_diff(java, &rust)
            });
        failures.push(format!("{key}: got {hash} want {expected}{diff}"));
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
