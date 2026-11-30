//! The trace harness (M11a design §5 LT, test only): runs a `.fx` case through
//! `MemoryWorld::step` and prints `T` lines in the golden's format.
//!
//! [`run_case`] replays the oracle's `MobTraceGolden` for one `case trace` line: the fixtures
//! of every script are built in the oracle's order into one work area (PF's `Bench`) up to the
//! named one; the mob is created with its constructor (no `finalizeSpawn`), placed at the
//! cell's centre with the case's yaw on its body, head and look, made persistent (`noai`,
//! `baby`, `hp` as the case says) and added; a `target` is a second, `NoAI` mob set as its
//! target. Then the entity random is seeded with `seed` and the level random with `lseed`
//! (default `seed ^ 0xC0FFEE`), and each `T` line is printed before the first step and after
//! every step. The level is on normal difficulty at day time 18000 (night: no sunburn).
//!
//! The oracle runs every case in one level, so its entity ids grow from case to case: the
//! harness skips as many ids as the oracle created before the case, which gives the traced
//! mob the oracle's id parity (the goal selector's full ticks follow `(tickCount + id) % 2`).
//! A brain mob's sensor delays come from the oracle mob's unseeded random: the known ones
//! are read off the golden ([`ORACLE_SENSOR_DELAYS`]).
//!
//! The golden's digest ([`DIGEST`], design D18) keys every line as `<fx>:<idx>:<tick>`. The
//! oracle gives each mob its own random while Plank's entity random is shared (Paper's): a
//! case with a dummy target can only match while neither mob draws. The suites of the
//! species (ZS, CC) extend the matched ranges as the goals, navigation and behaviors land;
//! [`MATCHED`] lists what matches today with the generic tick alone.

use std::collections::BTreeMap;

use plank_types::Vec3;

use super::spawn;
use super::{MobCtx, mob_facts};
use crate::entity::EntityKind;
use crate::entity::EntityRef;
use crate::entity::ai::Navigator;
use crate::entity::ai::path::fixture::{self, Bench, Fixture, ORIGIN, SCRIPTS, hx, hxd};
use crate::entity::players::NoPlayers;
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

/// The committed digest of the trace golden (`T` lines).
pub(crate) const DIGEST: &str = include_str!("../ai/testdata/trace.digest");

/// The cases and tick ranges that match the oracle: `(fixture, idx, last tick)`.
pub(crate) const MATCHED: [(&str, usize, usize); 12] = [
    // A zombie with a target diverges once its goals run (ZS).
    ("walk_flat_open", 0, 0),
    // A zombie idles until its stroll starts at tick 15 (GL, NV).
    ("walk_flat_open", 1, 14),
    // A cow: its random look (ticks 6 to 37) and the rest of the case (CC).
    ("walk_flat_open", 2, 120),
    // A chicken: the flapping fall, then idle until its stroll starts at tick 49, whose first
    // move yaw differs in the last bits (the move control's input, not the chicken's).
    ("walk_flat_open", 3, 48),
    // Tick 0 only, then the species' goals (ZS).
    ("walk_flat_open", 4, 21),
    // A husk never starts a goal in its 60 ticks.
    ("walk_flat_open", 5, 60),
    // An armadillo: its first brain tick (look around, a walk target). Tick 2 follows the
    // idle `RunOne` choice, which the oracle draws from an unseeded random (design D14).
    ("walk_flat_open", 6, 1),
    // A cow between fences: the whole case, its stroll included (CC).
    ("walk_fence_gap", 0, 150),
    // Idle prefixes of the path cases, up to the first goal start (ZS, CC).
    ("walk_door_wood_closed", 0, 21),
    ("walk_lava_next_to_path", 0, 4),
    ("walk_shallow_ford", 0, 10),
    ("walk_wall_gap", 0, 21),
];

/// The first sensor delays of the oracle's brain mobs that the golden shows: `(fixture, idx,
/// delay of the first sensor)`. The oracle's mobs draw their sensor delays from their own
/// unseeded random, so only the golden tells them: the armadillo's nearest-living sensor
/// first writes `visible_mobs` at tick 7. Its other sensors write nothing visible there.
const ORACLE_SENSOR_DELAYS: [(&str, usize, i32); 1] = [("walk_flat_open", 6, 7)];

/// Gives mob `id` of case `(fx, idx)` the oracle's first sensor delay, when known: the delays
/// are drawn again from a random whose first draw is that delay.
fn oracle_sensor_delay(world: &mut MemoryWorld, id: i32, fx: &str, idx: usize) {
    let Some(&(_, _, delay)) = ORACLE_SENSOR_DELAYS
        .iter()
        .find(|(f, i, _)| *f == fx && *i == idx)
    else {
        return;
    };
    let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind)
    else {
        return;
    };
    let Some(brain) = mob.ai.as_deref_mut().and_then(|ai| ai.brain.as_deref_mut()) else {
        return;
    };
    let rate = brain.sensors()[0].kind.scan_rate();
    let seed = (0_i64..1_000_000)
        .find(|&seed| JavaRandom::new(seed).next_int(rate) == delay)
        .unwrap_or(0);
    brain.delay_sensors(&mut JavaRandom::new(seed));
}

/// One mob of a case.
struct Placed {
    id: i32,
    name: String,
}

/// The `T` lines of case `idx` (counted over the `trace` and `canuse` cases) of the fixture
/// named `fx`. A `canuse` case or an unknown fixture gives none.
pub fn run_case(fx: &str, idx: usize) -> Vec<String> {
    let mut bench = Bench::new();
    // The entities the oracle created before this case (one JVM runs every case in turn):
    // the traced mob's id has the oracle's parity, which picks the goal selector's full ticks
    // (`(tickCount + id) % 2`).
    let mut created = 0;
    for script in SCRIPTS {
        for fixture in fixture::parse(script) {
            bench.build(&fixture);
            let cases = fixture
                .cases
                .iter()
                .filter(|c| c[1] == "trace" || c[1] == "canuse");
            if fixture.name == fx {
                created += cases.take(idx).map(|c| entities_of(c)).sum::<usize>();
                return run_in(std::mem::take(&mut bench.world), &fixture, idx, created);
            }
            created += cases.map(|c| entities_of(c)).sum::<usize>();
        }
    }
    Vec::new()
}

/// The entities the oracle creates for one case: the mob and its target dummy.
fn entities_of(case: &[String]) -> usize {
    1 + usize::from(fixture::options(case, 4).contains_key("target"))
}

fn run_in(mut world: MemoryWorld, fixture: &Fixture, idx: usize, created: usize) -> Vec<String> {
    let Some(case) = fixture
        .cases
        .iter()
        .filter(|c| c[1] == "trace" || c[1] == "canuse")
        .nth(idx)
    else {
        return Vec::new();
    };
    if case[1] != "trace" {
        return Vec::new();
    }
    for _ in 0..created {
        world.context().entity_ids.next();
    }
    let options = fixture::options(case, 4);
    let seed: i64 = options.get("seed").map_or(0, |s| s.parse().unwrap());
    let lseed: i64 = options
        .get("lseed")
        .map_or(seed ^ 0x00C0_FFEE, |s| s.parse().unwrap());
    let yaw: f32 = options.get("yaw").map_or(0.0, |s| s.parse().unwrap());
    let ticks: usize = options.get("ticks").map_or(60, |s| s.parse().unwrap());
    world.context().environment.difficulty = 2;
    world.context().environment.day_time = 18_000;
    let (x, y, z) = fixture::ints(&case[3]);
    let mob = place(&mut world, &case[2], (x, y, z), yaw, &options);
    oracle_sensor_delay(&mut world, mob.id, &fixture.name, idx);
    let dummy = options.get("target").map(|target| {
        let (name, at) = target.split_once('@').unwrap();
        let mut dummy_options = BTreeMap::new();
        dummy_options.insert("noai".to_owned(), "true".to_owned());
        place(&mut world, name, fixture::ints(at), 0.0, &dummy_options)
    });
    if let Some(dummy) = &dummy
        && let Some(EntityKind::Mob(record)) = world
            .context()
            .entities
            .get_mut(mob.id)
            .map(|e| &mut e.kind)
    {
        record.mob.target = Some(EntityRef::Stored(dummy.id));
    }
    world.context().entity_random.set_seed(seed);
    world.context().random = LegacyRandom::new(lseed);
    let head = format!("T {} {} {idx}", fixture.name, mob.name);
    let mut lines = Vec::with_capacity(ticks + 1);
    for tick in 0..=ticks {
        if tick > 0 {
            world.step(1);
        }
        lines.push(format!(
            "{head} {tick} {}",
            dump(&mut world, mob.id, dummy.as_ref().map(|d| d.id))
        ));
    }
    lines
}

/// `MobSupport.createMob` and the case's flags, then `addFreshEntity`.
fn place(
    world: &mut MemoryWorld,
    name: &str,
    (x, y, z): (i32, i32, i32),
    yaw: f32,
    options: &BTreeMap<String, String>,
) -> Placed {
    let type_id = crate::entity::types::type_id(&format!("minecraft:{name}"))
        .unwrap_or_else(|| panic!("unknown mob {name}"));
    let pos = Vec3::new(
        f64::from(ORIGIN.x + x) + 0.5,
        f64::from(ORIGIN.y + y),
        f64::from(ORIGIN.z + z) + 0.5,
    );
    let mut entity = spawn::create(world, type_id, pos);
    entity.base.yaw = yaw;
    entity.base.old_yaw = yaw;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = yaw;
        mob.mob.body.old_head_yaw = yaw;
        mob.mob.body.body_yaw = yaw;
        mob.mob.body.old_body_yaw = yaw;
        mob.mob.persistence_required = true;
        mob.mob.no_ai = options.contains_key("noai");
        if options.contains_key("baby") {
            if let Some(zombie) = mob.species.zombie_mut() {
                zombie.baby = true;
            } else if let Some(ageable) = mob.mob.ageable.as_mut() {
                ageable.age = -24_000;
            }
        }
        if let Some(hp) = options.get("hp") {
            mob.living.health = hp.parse().unwrap();
        }
    }
    spawn::sync_data(&mut entity);
    let id = crate::entity::add_fresh_entity(world, entity);
    spawn::on_added(world, id);
    Placed {
        id,
        name: name.to_owned(),
    }
}

/// One line's columns after the tick (`MobTraceGolden.dump`).
#[allow(clippy::too_many_lines, reason = "one column after the other")]
fn dump(world: &mut MemoryWorld, id: i32, dummy: Option<i32>) -> String {
    let target = MobCtx {
        world: &mut *world,
        players: &mut NoPlayers,
        id,
    }
    .target();
    let entity = world
        .context_ref()
        .entities
        .get(id)
        .expect("the traced mob");
    let EntityKind::Mob(mob) = &entity.kind else {
        unreachable!("the traced entity is a mob");
    };
    let base = &entity.base;
    let body = &mob.mob.body;
    let target = match target {
        None => "-".to_owned(),
        Some(EntityRef::Stored(t)) if Some(t) == dummy => "dummy".to_owned(),
        Some(EntityRef::Stored(t)) => world
            .context_ref()
            .entities
            .get(t)
            .and_then(mob_facts)
            .and_then(|f| crate::entity::types::type_name(f.type_id))
            .map_or_else(
                || "?".to_owned(),
                |n| n.trim_start_matches("minecraft:").to_owned(),
            ),
        Some(EntityRef::Player(_)) => "player".to_owned(),
    };
    let running = |selector: &crate::entity::ai::goal::selector::GoalSelector| {
        let parts: Vec<String> = selector
            .running()
            .map(|(priority, goal)| format!("{priority}:{}", goal.java_name()))
            .collect();
        if parts.is_empty() {
            "-".to_owned()
        } else {
            parts.join(",")
        }
    };
    let (goals, targets, nav, act, mem) = match mob.ai.as_deref() {
        Some(ai) => {
            let nav = match ai.navigation.path() {
                None => "-".to_owned(),
                Some(path) => {
                    let at = ai.navigation.target_pos().map_or_else(
                        || "-".to_owned(),
                        |t| format!("{},{},{}", t.x - ORIGIN.x, t.y - ORIGIN.y, t.z - ORIGIN.z),
                    );
                    format!("{}/{}@{at}", path.next, path.nodes.len())
                }
            };
            let (act, mem) = match ai.brain.as_deref() {
                // A goal mob's empty brain still reports its core and idle activities.
                None => ("core,idle".to_owned(), "-".to_owned()),
                Some(brain) => {
                    let mut acts: Vec<&str> = brain
                        .active()
                        .map(crate::entity::ai::brain::activity::Activity::name)
                        .collect();
                    acts.sort_unstable();
                    let mut mems: Vec<String> = brain
                        .memories
                        .iter()
                        .map(|(memory, _, ttl)| match ttl {
                            Some(ttl) => format!("{}~{ttl}", memory.name()),
                            None => memory.name().to_owned(),
                        })
                        .collect();
                    mems.sort();
                    let join = |v: Vec<String>| {
                        if v.is_empty() {
                            "-".to_owned()
                        } else {
                            v.join(",")
                        }
                    };
                    (
                        join(acts.into_iter().map(str::to_owned).collect()),
                        join(mems),
                    )
                }
            };
            (running(&ai.goals), running(&ai.targets), nav, act, mem)
        }
        None => (
            "-".to_owned(),
            "-".to_owned(),
            "-".to_owned(),
            "core,idle".to_owned(),
            "-".to_owned(),
        ),
    };
    format!(
        "pos={},{},{} mot={},{},{} rot={},{},{},{} gnd={} age={} hp={} tgt={target} goals={goals} \
         tgoals={targets} nav={nav} act={act} mem={mem}",
        hxd(base.pos.x),
        hxd(base.pos.y),
        hxd(base.pos.z),
        hxd(base.motion.x),
        hxd(base.motion.y),
        hxd(base.motion.z),
        hx(base.yaw),
        hx(base.pitch),
        hx(body.head_yaw),
        hx(body.body_yaw),
        u8::from(base.on_ground),
        base.tick_count,
        hx(mob.living.health),
    )
}

/// The oracle's `T` lines by digest key (`<fx>:<idx>:<tick>`).
fn oracle_lines(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter(|line| line.starts_with("T "))
        .map(|line| {
            let fields: Vec<&str> = line.split(' ').collect();
            (
                format!("{}:{}:{}", fields[1], fields[3], fields[4]),
                line.to_owned(),
            )
        })
        .collect()
}

/// Plank's lines of `(fx, idx)` keyed like the digest, up to tick `last`.
fn keyed(fx: &str, idx: usize, last: usize) -> Vec<(String, String)> {
    run_case(fx, idx)
        .into_iter()
        .take(last + 1)
        .enumerate()
        .map(|(tick, line)| (format!("{fx}:{idx}:{tick}"), line))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ranges of [`MATCHED`] reproduce the golden tick by tick.
    #[test]
    fn idle_ranges_match_the_trace_golden() {
        let expected = fixture::load_digests(DIGEST);
        let oracle = fixture::oracle_text("trace.txt").map(|t| oracle_lines(&t));
        for (fx, idx, last) in MATCHED {
            let actual = keyed(fx, idx, last);
            assert_eq!(actual.len(), last + 1, "{fx}:{idx} printed too few lines");
            let wanted: BTreeMap<String, String> = actual
                .iter()
                .map(|(k, _)| (k.clone(), expected[k].clone()))
                .collect();
            let prefix = format!("{fx}:{idx}:");
            let matched = fixture::compare("trace", &wanted, &prefix, &actual, oracle.as_ref());
            assert_eq!(matched, last + 1);
        }
    }

    /// The digest covers every `T` line of the golden (1362 lines).
    #[test]
    fn digest_covers_the_golden() {
        let expected = fixture::load_digests(DIGEST);
        assert_eq!(expected.len(), 1362);
        assert!(expected.contains_key("walk_flat_open:0:80"));
    }

    /// The first tick of each trace case that differs from the golden (a report for the
    /// species owners; run with `--ignored --nocapture`).
    #[test]
    #[ignore = "a report, not a check"]
    #[allow(clippy::print_stdout, reason = "the report")]
    fn trace_first_divergence() {
        let expected = fixture::load_digests(DIGEST);
        let mut cases: BTreeMap<(String, usize), usize> = BTreeMap::new();
        for key in expected.keys() {
            let parts: Vec<&str> = key.split(':').collect();
            let entry = cases
                .entry((parts[0].to_owned(), parts[1].parse().unwrap()))
                .or_default();
            *entry = (*entry).max(parts[2].parse().unwrap());
        }
        for ((fx, idx), last) in cases {
            let first = keyed(&fx, idx, last)
                .into_iter()
                .find(|(k, line)| fixture::sha16(line) != expected[k])
                .map_or_else(|| "none".to_owned(), |(k, _)| k);
            println!("{fx}:{idx} (ticks 0..={last}): first divergence {first}");
        }
    }

    /// Writes `trace.digest` from the oracle text (`PLANK_M11_WRITE_DIGEST=1` and
    /// `PLANK_M11_ORACLE_DIR`).
    #[test]
    #[ignore = "writes the committed digest"]
    fn write_trace_digest() {
        let text = fixture::oracle_text("trace.txt").expect("set PLANK_M11_ORACLE_DIR");
        let entries: Vec<(String, String)> = oracle_lines(&text).into_iter().collect();
        fixture::write_digest("trace.digest", &entries);
    }
}
