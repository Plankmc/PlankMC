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
//! A brain mob's sensor delays come from the oracle mob's unseeded random: the known ones
//! are read off the golden ([`ORACLE_SENSOR_DELAYS`]).
//!
//! The golden's digest ([`DIGEST`], design D18) keys every line as `<fx>:<idx>:<tick>`. The
//! oracle gives each mob its own random while Plank's entity random is shared (Paper's): a
//! case with a dummy target can only match while neither mob draws. The suites of the
//! species (ZS, CC) extend the matched ranges as the goals, navigation and behaviors land;
//! [`MATCHED`] lists what matches today. Like the oracle's single level, each case starts at
//! the game time the oracle reached (its warm-up plus the earlier trace cases' ticks) and
//! after the entity ids of the mobs it created before (the alternate goal ticks follow the
//! id's parity).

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
    // A zombie with a target attacks from tick 9. With the eye heights read as decimals the
    // look pitch matches up to tick 18; the yaw then differs by one ulp.
    ("walk_flat_open", 0, 18),
    // A zombie strolls; the yaw differs by one ulp at tick 64.
    ("walk_flat_open", 1, 63),
    // A cow: its random look (ticks 6 to 37) and the rest of the case (CC).
    ("walk_flat_open", 2, 120),
    // A chicken: the flapping fall, then idle until its stroll starts at tick 49, whose first
    // move yaw differs in the last bits (the move control's input, not the chicken's).
    ("walk_flat_open", 3, 48),
    // A skeleton without a bow chases its target from tick 22; the look pitch differs by one
    // ulp at 25. The oracle's pitches over every chase fit neither the float nor the decimal
    // eye heights exactly: a vertical offset of about -0.1200000015 fits them all, which no
    // reading of 1.74 and 1.62 gives (the decimals fit the most ticks). Its dummy target is a
    // villager whose ambient pitch draws from Plank's shared entity random at tick 20 (the
    // oracle gives each mob its own random), so the range stops before it.
    ("walk_flat_open", 4, 19),
    // A husk never starts a goal in its 60 ticks.
    ("walk_flat_open", 5, 60),
    // An armadillo: its first brain tick (look around, a walk target). Tick 2 follows the
    // idle `RunOne` choice, which the oracle draws from an unseeded random (design D14).
    ("walk_flat_open", 6, 1),
    // A cow between fences: the whole case, its stroll included (CC).
    ("walk_fence_gap", 0, 150),
    // The path cases, up to the first draw the target's own random would have made
    // (Plank's entity random is shared) or the pitch's ulp.
    ("walk_door_wood_closed", 0, 24),
    ("walk_lava_next_to_path", 0, 4),
    ("walk_shallow_ford", 0, 4),
    ("walk_wall_gap", 0, 17),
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
    run_case_in(&SCRIPTS, fx, idx)
}

/// [`run_case`] over the fixture scripts `scripts` (M11c1: the `c1t_` fixtures of
/// `oracle_c1::trace_script`, which the oracle ran on their own).
pub(crate) fn run_case_in(scripts: &[&str], fx: &str, idx: usize) -> Vec<String> {
    run_case_with_ids(scripts, fx, idx, 0)
}

/// [`run_case_in`] with `extra_ids` more entity ids taken before the case's mob: the oracle's
/// projectiles (a blaze's fireballs) took ids Plank's earlier cases do not create, which flips
/// the parity of `tickCount + id` for the mobs after them.
pub(crate) fn run_case_with_ids(
    scripts: &[&str],
    fx: &str,
    idx: usize,
    extra_ids: u32,
) -> Vec<String> {
    let mut bench = Bench::new();
    let (mut elapsed, mut created) = (0, 0);
    for script in scripts {
        for fixture in fixture::parse(script) {
            bench.build(&fixture);
            if fixture.name == fx {
                let (ticks, entities) = before(&fixture, idx);
                elapsed += ticks;
                created += entities;
                let mut world = std::mem::take(&mut bench.world);
                world.set_game_time(ORACLE_START_TIME + elapsed);
                // The oracle's entity ids follow every mob it created before: the parity of
                // `tickCount + id` decides the alternate goal ticks.
                for _ in 0..created + extra_ids {
                    world.context_ref().entity_ids.next();
                }
                return run_in(world, &fixture, idx);
            }
            let (ticks, entities) = before(&fixture, usize::MAX);
            elapsed += ticks;
            created += entities;
        }
    }
    Vec::new()
}

/// The oracle level's game time when its first trace case starts (its warm-up ticks; a fresh
/// `MeleeAttackGoal`'s 20-tick `canUse` gate reads it).
const ORACLE_START_TIME: i64 = 11;

/// What the oracle did for the cases of `fixture` before case `idx` (counted over the
/// `trace` and `canuse` cases) in its one shared level: the ticks of the `trace` cases (the
/// game time carries over) and the entities created (each case's mob and its target).
fn before(fixture: &Fixture, idx: usize) -> (i64, u32) {
    let cases = fixture
        .cases
        .iter()
        .filter(|c| c[1] == "trace" || c[1] == "canuse")
        .take(idx);
    let (mut ticks, mut entities) = (0, 0);
    for case in cases {
        let options = fixture::options(case, 4);
        if case[1] == "trace" {
            ticks += options
                .get("ticks")
                .map_or(60, |t| t.parse::<i64>().unwrap());
        }
        entities += 1 + u32::from(options.contains_key("target"));
    }
    (ticks, entities)
}

#[allow(
    clippy::too_many_lines,
    reason = "the oracle case setup and its trace loop"
)]
pub(crate) fn run_in(mut world: MemoryWorld, fixture: &Fixture, idx: usize) -> Vec<String> {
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
    let options = fixture::options(case, 4);
    let seed: i64 = options.get("seed").map_or(0, |s| s.parse().unwrap());
    let lseed: i64 = options
        .get("lseed")
        .map_or(seed ^ 0x00C0_FFEE, |s| s.parse().unwrap());
    let yaw: f32 = options.get("yaw").map_or(0.0, |s| s.parse().unwrap());
    let ticks: usize = options.get("ticks").map_or(60, |s| s.parse().unwrap());
    world.context().environment.difficulty = 2;
    world.context().environment.day_time = 18_000;
    // Midnight: the sky is darkened by 11 (`isBrightOutside` is false).
    world.context().environment.sky_darken = 11;
    let (x, y, z) = fixture::ints(&case[3]);
    let mob = place(&mut world, &case[2], (x, y, z), yaw, &options);
    // M11c2 WS: `invul` calls the wither's `makeInvulnerable` before the first tick.
    if options.contains_key("invul") {
        crate::entity::mob::kinds::wither::make_invulnerable(&mut world, mob.id);
    }
    // M11c2 (`player=x,y,z pyaw=D ppitch=D`): a real player in the level's list, never
    // ticked by the oracle; the memory world's player port holds it with its look.
    if let Some(at) = options.get("player") {
        let (px, py, pz) = fixture::ints(at);
        let feet = Vec3::new(
            f64::from(ORIGIN.x + px) + 0.5,
            f64::from(ORIGIN.y + py),
            f64::from(ORIGIN.z + pz) + 0.5,
        );
        // The oracle's ServerPlayer takes an entity id from the counter (it is not added as
        // an entity, but later cases see the counter moved).
        let player_id = world.context().entity_ids.next();
        let facts = crate::world::PlayerFacts::standing(player_id, feet);
        // The oracle's unconnected player is in the level's player list but not in its
        // entity list: the nearest-living sensor cannot see it.
        let mut listed = world.players().to_vec();
        listed.push(facts);
        world.set_players(listed);
        world.memory_players_mut().add(facts);
        if let Some(player) = world.memory_players_mut().get_mut(player_id) {
            // The oracle's player is never ticked: `snapTo` sets its yaw but its head yaw
            // (what `getViewVector` reads for a living entity) stays 0.
            player.yaw = 0.0;
            player.pitch = options.get("ppitch").map_or(0.0, |v| v.parse().unwrap());
        }
    }
    oracle_sensor_delay(&mut world, mob.id, &fixture.name, idx);
    // M11c2 (`phase=<name>`): the ender dragon's phase, set after the mob is placed (its
    // begin hooks draw nothing).
    if let Some(phase) = options.get("phase")
        && let Some(data) =
            crate::entity::mob::kinds::ender_dragon::record::of_mut(&mut world, mob.id)
    {
        data.set_phase(
            crate::entity::mob::kinds::ender_dragon::phases::DragonPhase::by_name(phase)
                .unwrap_or_default(),
        );
    }
    // M11c1 (`sseed=S`): the oracle redraws the brain's sensor delays from a random seeded
    // with S and reseeds every shuffling list's random with S (Plank's one `G`).
    if let Some(sseed) = options.get("sseed").map(|s| s.parse::<i64>().unwrap()) {
        if let Some(EntityKind::Mob(record)) = world
            .context()
            .entities
            .get_mut(mob.id)
            .map(|e| &mut e.kind)
            && let Some(brain) = record
                .ai
                .as_deref_mut()
                .and_then(|ai| ai.brain.as_deref_mut())
        {
            brain.delay_sensors(&mut JavaRandom::new(sseed));
        }
        world.context().shuffle_random = JavaRandom::new(sseed);
    }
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
    // M11c2 WD (`event=<game_event>@x,y,z`): one game event right before the first tick,
    // sourced by the case's dummy entity (the warden trace's single vibration).
    if let Some(event) = options.get("event") {
        let (name, at) = event.split_once('@').expect("event=name@x,y,z");
        let (x, y, z) = fixture::ints(at);
        let origin = Vec3::new(
            f64::from(ORIGIN.x + x) + 0.5,
            f64::from(ORIGIN.y + y),
            f64::from(ORIGIN.z + z) + 0.5,
        );
        let event = crate::world::game_event::GameEvent::from_name(name).expect("known event");
        let context = match &dummy {
            Some(dummy) => {
                crate::world::game_event::GameEventContext::of(EntityRef::Stored(dummy.id))
            }
            None => crate::world::game_event::GameEventContext::default(),
        };
        world.post_game_event(event, origin, &context);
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
        if options.contains_key("baby")
            && let Some(ageable) = mob.mob.ageable.as_mut()
        {
            ageable.age = -24_000;
        }
        if let Some(hp) = options.get("hp") {
            mob.living.health = hp.parse().unwrap();
        }
    }
    if options.contains_key("baby") {
        super::kinds::zombie::set_baby(&mut entity, true);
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
    // A mob removed during the case (the warden digs out) has no record left to print.
    if world.context_ref().entities.get(id).is_none() {
        return "removed".to_owned();
    }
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

    /// The first tick of each trace case that differs from the golden, with both lines when
    /// the oracle text is there (a report for the species owners; run with `--ignored
    /// --nocapture`).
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
        let oracle = fixture::oracle_text("trace.txt")
            .as_deref()
            .map_or_else(BTreeMap::new, oracle_lines);
        for ((fx, idx), last) in cases {
            let first = keyed(&fx, idx, last)
                .into_iter()
                .find(|(k, line)| fixture::sha16(line) != expected[k]);
            if let Some((k, line)) = &first {
                let wanted = oracle.get(k).cloned().unwrap_or_default();
                println!("P {line}");
                println!("O {wanted}");
            }
            let first = first.map_or_else(|| "none".to_owned(), |(k, _)| k);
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
