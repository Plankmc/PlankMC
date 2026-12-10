//! `leash.digest` consumed: the elastic leash trace of the six `dm_leash` cases, compared
//! through the committed digest while the R line is left out (the shared-entity-random ruling:
//! R records each entity's own next long, which one shared E cannot reproduce).
//!
//! The case text is the H line, the L lines of ticks 0..200 and the R line, joined with one LF
//! and no trailing LF (the digest header). This test builds H and L from the port, takes R
//! verbatim from the official jar's capture (embedded below: the mob, holder and level randoms
//! drew nothing during the trace, so R is the first long of the seeded streams) and asserts
//! the digest's hash. The R line is thus the oracle's, never the port's: every other field is
//! the port's.
//!
//! For development, when the official jar's raw output is placed at
//! `crates/plank-game/src/entity/mob/leash_oracle_tmp.txt`, a mismatch also names the first L
//! line that differs from it. The file is not committed.

use std::collections::BTreeMap;

use plank_data::blocks::default_state;
use plank_types::{BlockPos, Vec3};

use super::{
    LeashData, get_or_create_knot, leash_distance_to, leash_of, set_leashed_to, stored_view,
};
use crate::entity::{EntityBase, EntityKind};
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

/// The digest's per-case hashes, keyed `<fixture>:<label>`.
const DIGEST: &str = include_str!("../../ai/testdata/leash.digest");

/// The R line of each case from the official jar's capture (see the module documentation).
const R_LINES: [(&str, &str); 6] = [
    (
        "pull_slow",
        "R dm_leash pull_slow 0 mr=7a4669b98d6f0478 hr=9a9eacdd27ac70f6 lr=d671567671301a63",
    ),
    (
        "pull_fast",
        "R dm_leash pull_fast 1 mr=7a4669b98d6f0478 hr=9a9eacdd27ac70f6 lr=d671567671301a63",
    ),
    (
        "pull_wide",
        "R dm_leash pull_wide 2 mr=7a4669b98d6f0478 hr=9a9eacdd27ac70f6 lr=d671567671301a63",
    ),
    (
        "knot_pull",
        "R dm_leash knot_pull 3 mr=7a4669b98d6f0478 hr=bb1ad57319b89cd8 lr=d671567671301a63",
    ),
    (
        "holder_motion",
        "R dm_leash holder_motion 4 mr=7a4669b98d6f0478 hr=9a9eacdd27ac70f6 lr=d671567671301a63",
    ),
    (
        "snap",
        "R dm_leash snap 5 mr=7a4669b98d6f0478 hr=9a9eacdd27ac70f6 lr=d671567671301a63",
    ),
];

/// The fixture coordinates: `MobSupport` places the fixture at (64, 64, 64).
const OX: i32 = 64;
const OY: i32 = 64;
const OZ: i32 = 64;
/// The trace length of every case.
const TICKS: i32 = 200;

/// One `case leash` of `fixtures-leash/leash.fx`.
struct Case {
    label: &'static str,
    /// The case index inside the fixture (the head's second field).
    index: i32,
    epos: [f64; 3],
    hpos: [f64; 3],
    /// The mob random seed (the level's is `lseed`).
    seed: i64,
    lseed: i64,
    kind: &'static str,
    holder: &'static str,
    knot: bool,
    movement: [f64; 3],
    move0: i32,
    move1: i32,
    motion: bool,
}

/// The six cases, verbatim from the fixture.
fn cases() -> [Case; 6] {
    [
        Case {
            label: "pull_slow",
            index: 0,
            epos: [6.0, 0.0, 8.0],
            hpos: [11.0, 0.0, 8.0],
            seed: 0,
            lseed: 0x00C0_FFEE,
            kind: "minecraft:zombie",
            holder: "minecraft:cow",
            knot: false,
            movement: [0.2, 0.0, 0.0],
            move0: 0,
            move1: 60,
            motion: false,
        },
        Case {
            label: "pull_fast",
            index: 1,
            epos: [6.0, 0.0, 8.0],
            hpos: [11.0, 0.0, 8.0],
            seed: 0,
            lseed: 0x00C0_FFEE,
            kind: "minecraft:zombie",
            holder: "minecraft:cow",
            knot: false,
            movement: [0.5, 0.0, 0.0],
            move0: 0,
            move1: 30,
            motion: false,
        },
        Case {
            label: "pull_wide",
            index: 2,
            epos: [6.0, 0.0, 14.0],
            hpos: [11.0, 0.0, 14.0],
            seed: 0,
            lseed: 0x00C0_FFEE,
            kind: "minecraft:ravager",
            holder: "minecraft:chicken",
            knot: false,
            movement: [0.3, 0.0, 0.0],
            move0: 0,
            move1: 40,
            motion: false,
        },
        Case {
            label: "knot_pull",
            index: 3,
            epos: [6.0, 0.0, 20.0],
            hpos: [12.0, 0.0, 20.0],
            seed: 0,
            lseed: 0x00C0_FFEE,
            kind: "minecraft:zombie",
            holder: "minecraft:cow",
            knot: true,
            movement: [0.0, 0.0, 0.0],
            move0: 0,
            move1: 200,
            motion: false,
        },
        Case {
            label: "holder_motion",
            index: 4,
            epos: [6.0, 0.0, 26.0],
            hpos: [11.0, 0.0, 26.0],
            seed: 0,
            lseed: 0x00C0_FFEE,
            kind: "minecraft:zombie",
            holder: "minecraft:cow",
            knot: false,
            movement: [0.3, 0.0, 0.0],
            move0: 0,
            move1: 60,
            motion: true,
        },
        Case {
            label: "snap",
            index: 5,
            epos: [6.0, 0.0, 32.0],
            hpos: [15.0, 0.0, 32.0],
            seed: 0,
            lseed: 0x00C0_FFEE,
            kind: "minecraft:zombie",
            holder: "minecraft:cow",
            knot: false,
            movement: [6.0, 0.0, 0.0],
            move0: 0,
            move1: 1,
            motion: false,
        },
    ]
}

fn stone() -> u16 {
    default_state("minecraft:stone").unwrap()
}

fn fence() -> u16 {
    default_state("minecraft:oak_fence").unwrap()
}

/// The fixture world: a 60 x 40 stone floor, the oak fence, no random ticks or spawning.
fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in OX..OX + 60 {
        for z in OZ..OZ + 40 {
            world.put(BlockPos::new(x, OY - 1, z), stone());
        }
    }
    world.put(BlockPos::new(OX + 12, OY, OZ + 20), fence());
    world.context().rules.random_tick_speed = 0;
    world.context().rules.spawn_mobs = false;
    world
}

fn base(world: &MemoryWorld, id: i32) -> &EntityBase {
    &world.context_ref().entities.get(id).unwrap().base
}

fn base_mut(world: &mut MemoryWorld, id: i32) -> &mut EntityBase {
    &mut world.context().entities.get_mut(id).unwrap().base
}

fn with_mob(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut crate::entity::mob::Mob)) {
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    f(mob);
}

/// Spawns a mob at a fixture position, yaw 0 (the golden's `create`), persistent, no goals.
fn spawn(world: &mut MemoryWorld, name: &str, pos: [f64; 3]) -> i32 {
    let at = Vec3::new(
        f64::from(OX) + pos[0] + 0.5,
        f64::from(OY) + pos[1],
        f64::from(OZ) + pos[2] + 0.5,
    );
    let id = world.add_mob(name, at);
    base_mut(world, id).yaw = 0.0;
    base_mut(world, id).old_yaw = 0.0;
    with_mob(world, id, |mob| {
        mob.mob.persistence_required = true;
        if let Some(ai) = &mut mob.ai {
            ai.goals.goals.clear();
            ai.targets.goals.clear();
        }
    });
    id
}

fn hx(value: f64) -> String {
    format!("{:x}", value.to_bits())
}

fn hxf(value: f32) -> String {
    format!("{:x}", value.to_bits())
}

fn vec3(v: Vec3) -> String {
    format!("{},{},{}", hx(v.x), hx(v.y), hx(v.z))
}

fn triple(v: [f64; 3]) -> String {
    format!("{},{},{}", v[0], v[1], v[2])
}

fn hex_triple(v: [f64; 3]) -> String {
    format!("{},{},{}", hx(v[0]), hx(v[1]), hx(v[2]))
}

fn short_type(type_id: i32) -> String {
    let name = crate::entity::types::type_name(type_id).unwrap_or("?");
    name.strip_prefix("minecraft:").unwrap_or(name).to_owned()
}

/// The H line of a case, from the port's dimensions and leash ranges.
fn h_line(world: &MemoryWorld, leashee: i32, holder: i32, case: &Case) -> String {
    let e = base(world, leashee);
    let h = base(world, holder);
    let holder_name = if case.knot {
        "knot".to_owned()
    } else {
        short_type(h.type_id)
    };
    format!(
        "H dm_leash {} {} e={}@{} h={}@{} ew={} eh={} hw={} hh={} ticks={TICKS} seed={} lseed={} move={}:{}-{} motion={} elastic={} snap={}",
        case.label,
        case.index,
        short_type(e.type_id),
        triple(case.epos),
        holder_name,
        triple(case.hpos),
        hxf(e.width),
        hxf(e.height),
        hxf(h.width),
        hxf(h.height),
        case.seed,
        case.lseed,
        hex_triple(case.movement),
        case.move0,
        case.move1,
        i32::from(case.motion),
        hx(super::elastic_distance(entity_mob(world, leashee).unwrap())),
        hx(super::snap_distance(entity_mob(world, leashee).unwrap())),
    )
}

fn entity_mob(world: &MemoryWorld, id: i32) -> Option<&crate::entity::mob::Mob> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Mob(mob) => Some(mob),
        _ => None,
    }
}

/// The L line of one tick.
fn l_line(world: &MemoryWorld, leashee: i32, holder: i32, case: &Case, tick: i32) -> String {
    let e = base(world, leashee);
    let h = base(world, holder);
    let view = stored_view(world, holder).unwrap();
    let distance = leash_distance_to(&e.bounding_box(), &view);
    let data = leash_of(world, leashee);
    let angular = data.as_ref().map_or(f64::NAN, LeashData::angular_momentum);
    let leashed = i32::from(data.as_ref().and_then(LeashData::holder).is_some());
    format!(
        "L dm_leash {} {} {tick} ep={} em={} eyaw={} hp={} hm={} hyaw={} d={} am={} l={leashed} hb={} gnd={} age={}",
        case.label,
        case.index,
        vec3(e.pos),
        vec3(e.motion),
        hxf(e.yaw),
        vec3(h.pos),
        vec3(h.motion),
        hxf(h.yaw),
        hx(distance),
        hx(angular),
        if case.knot {
            "knot".to_owned()
        } else {
            short_type(h.type_id)
        },
        i32::from(e.on_ground),
        e.tick_count,
    )
}

/// Keeps the traced entities on their full tick, as the vanilla oracle ticks them every tick.
///
/// The oracle is the official jar, which has no Paper activation ranges. Plank runs Paper's:
/// a mob with no player nearby ticks fully only for its first [`FIRST_TICK_IMMUNITY`] ticks,
/// so the last step of this 200-tick trace would be throttled and its leash update skipped.
/// The piston keep-alive is the public way to extend `activatedTick`; it is called every
/// step so the whole trace runs the full tick.
///
/// [`FIRST_TICK_IMMUNITY`]: crate::entity::activation::FIRST_TICK_IMMUNITY
fn keep_active(world: &mut MemoryWorld, leashee: i32, holder: i32) {
    let activation = &mut world.context().entities.activation;
    activation.keep_alive(leashee);
    activation.keep_alive(holder);
}

/// Runs one case, returning its H line and L lines.
fn trace(case: &Case) -> (String, Vec<String>) {
    let mut world = world();
    let holder = if case.knot {
        get_or_create_knot(&mut world, BlockPos::new(OX + 12, OY, OZ + 20)).unwrap()
    } else {
        let holder = spawn(&mut world, case.holder, case.hpos);
        if case.motion {
            with_mob(&mut world, holder, |mob| {
                if let Some(ai) = &mut mob.ai {
                    ai.goals.goals.clear();
                    ai.targets.goals.clear();
                }
            });
        } else {
            with_mob(&mut world, holder, |mob| mob.mob.no_ai = true);
        }
        holder
    };
    let leashee = spawn(&mut world, case.kind, case.epos);
    set_leashed_to(
        &mut world,
        leashee,
        crate::entity::EntityRef::Stored(holder),
    );
    world.seed_randoms(case.seed, case.lseed, 0);
    let head = h_line(&world, leashee, holder, case);
    let mut lines = Vec::with_capacity(usize::try_from(TICKS).unwrap() + 1);
    for t in 0..=TICKS {
        lines.push(l_line(&world, leashee, holder, case, t));
        if t == TICKS {
            break;
        }
        if t >= case.move0 && t < case.move1 && !case.knot {
            if case.motion {
                base_mut(&mut world, holder).motion =
                    Vec3::new(case.movement[0], case.movement[1], case.movement[2]);
            } else {
                let pos = base(&world, holder).pos;
                base_mut(&mut world, holder).pos = Vec3::new(
                    pos.x + case.movement[0],
                    pos.y + case.movement[1],
                    pos.z + case.movement[2],
                );
                world.context().entities.moved(holder);
            }
        }
        keep_active(&mut world, leashee, holder);
        world.step(1);
    }
    (head, lines)
}

/// The digest's entries, keyed `<fixture>:<label>`.
fn digest() -> BTreeMap<String, String> {
    DIGEST
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .filter_map(|line| line.rsplit_once(' '))
        .map(|(key, hash)| (key.to_owned(), hash.to_owned()))
        .collect()
}

/// The official jar's capture, when placed for a development run.
fn raw() -> Option<String> {
    std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/entity/mob/leash_oracle_tmp.txt"
    ))
    .ok()
}

#[test]
fn the_leash_trace_matches_the_digest() {
    use sha2::{Digest, Sha256};

    let digest = digest();
    let raw = raw();
    for case in cases() {
        let (head, lines) = trace(&case);
        let r = R_LINES
            .iter()
            .find(|(label, _)| *label == case.label)
            .map(|(_, line)| *line)
            .unwrap();
        let text = format!("{}\n{}\n{}", head, lines.join("\n"), r);
        let hash = format!("{:x}", Sha256::digest(text.as_bytes()));
        let expected = digest
            .get(&format!("dm_leash:{}", case.label))
            .unwrap_or_else(|| panic!("no digest for {}", case.label));
        // With the capture at hand, name the first line that differs from it.
        if let Some(raw) = &raw {
            let prefix = format!(" dm_leash {} ", case.label);
            let oracle: Vec<&str> = raw
                .lines()
                .filter(|line| {
                    (line.starts_with("L ") || line.starts_with("H ")) && line.contains(&prefix)
                })
                .collect();
            let mine: Vec<String> = std::iter::once(head.clone()).chain(lines.clone()).collect();
            if mine.len() == oracle.len() {
                for (line, (a, b)) in mine.iter().zip(oracle.iter()).enumerate() {
                    assert_eq!(a, b, "case {} line {line}", case.label);
                }
            }
        }
        assert_eq!(&hash[..16], expected, "case {}", case.label);
    }
}
