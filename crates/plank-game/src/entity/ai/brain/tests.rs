//! Brain core tests (M11a design §5 BR gate): memory expiry, unregistered memories, sensor
//! cadence, combinator semantics, activities and the codec.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::activity::{Activity, ActivitySpec};
use super::behavior::scripted::{Log, ScriptedLeaf, ScriptedOneShot};
use super::behavior::{
    BehaviorNode, BehaviorStatus, GateBehavior, OrderPolicy, RunningPolicy, Timed, shuffle,
};
use super::memory::{Access, Memories, MemoryId, MemoryStatus, MemoryValue, NearestVisible};
use super::sensor::{MobSensorKind, Sensor, SensorKind};
use super::{Brain, BrainSpec, nbt};
use crate::entity::EntityRef;
use crate::entity::ai::control::{JumpControl, LookControl, MoveControl};
use crate::entity::ai::sensing::Sensing;
use crate::entity::ai::{AiCx, RecordingNavigator};
use crate::entity::mob::MobCtx;
use crate::entity::players::NoPlayers;
use crate::living::damage::DamageSource;
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

use MemoryId::{DangerDetectedRecently, GazeCooldownTicks, IsPanicking, TemptationCooldownTicks};

/// A level with one armadillo; its id.
fn level() -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let type_id = crate::entity::types::type_id("minecraft:armadillo").unwrap();
    let entity = crate::entity::mob::spawn::create(&mut world, type_id, Vec3::new(0.5, 64.0, 0.5));
    let id = crate::entity::add_fresh_entity(&mut world, entity);
    (world, id)
}

/// Runs `f` with an AI context for mob `id`.
fn with_cx<R>(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut AiCx<'_, '_>) -> R) -> R {
    let mut players = NoPlayers;
    let mut mob = MobCtx {
        world,
        players: &mut players,
        id,
    };
    let mut nav = RecordingNavigator::default();
    let mut moves = MoveControl::default();
    let mut look = LookControl::default();
    let mut jump = JumpControl::default();
    let mut sensing = Sensing::default();
    let mut cx = AiCx {
        mob: &mut mob,
        nav: &mut nav,
        moves: &mut moves,
        look: &mut look,
        jump: &mut jump,
        sensing: &mut sensing,
    };
    f(&mut cx)
}

fn log() -> Log {
    Arc::new(Mutex::new(Vec::new()))
}

fn take(log: &Log) -> Vec<String> {
    std::mem::take(&mut *log.lock().unwrap())
}

fn leaf(name: &'static str, can_start: bool, keep: bool, log: &Log) -> ScriptedLeaf {
    ScriptedLeaf {
        name,
        entry: &[],
        can_start,
        keep,
        log: Arc::clone(log),
    }
}

fn node(name: &'static str, can_start: bool, keep: bool, log: &Log) -> BehaviorNode {
    BehaviorNode::Test(Timed::new(leaf(name, can_start, keep, log), 0, 0))
}

// ---- memories ----

#[test]
fn ttl_set_at_t_is_present_at_t_plus_n_and_gone_at_t_plus_n_plus_1() {
    let mut memories = Memories::default();
    memories.register(DangerDetectedRecently);
    // Set during brain tick T (after that tick's forget step) with ttl 3.
    memories.set_with_expiry(DangerDetectedRecently, MemoryValue::Bool(true), 3);
    assert_eq!(memories.ttl(DangerDetectedRecently), Some(3));
    let mut seen = Vec::new();
    for _tick in 1..=5 {
        memories.forget_outdated();
        seen.push((
            memories.has(DangerDetectedRecently),
            memories.ttl(DangerDetectedRecently),
        ));
    }
    assert_eq!(
        seen,
        [
            (true, Some(2)),
            (true, Some(1)),
            (true, Some(0)),
            (false, None),
            (false, None)
        ]
    );
    // Without expiry the value stays.
    memories.set(DangerDetectedRecently, MemoryValue::Bool(true));
    for _ in 0..1000 {
        memories.forget_outdated();
    }
    assert!(memories.has(DangerDetectedRecently));
    assert_eq!(memories.ttl(DangerDetectedRecently), None);
}

#[test]
fn expiry_scan_matches_a_full_slot_tick() {
    let ids = [
        DangerDetectedRecently,
        GazeCooldownTicks,
        IsPanicking,
        TemptationCooldownTicks,
        MemoryId::HurtBy,
        MemoryId::WalkTarget,
        MemoryId::PlayDeadTicks,
        MemoryId::LastSlept,
    ];
    let mut memories = Memories::default();
    for &id in &ids {
        memories.register(id);
    }
    // The oracle: vanilla's `MemorySlot.tick` over every slot (a value and its time to live).
    let mut model: Vec<Option<(i32, i64)>> = vec![None; ids.len()];
    let mut random = JavaRandom::new(42);
    for _ in 0..5000 {
        let index = random.next_int(ids.len() as i32) as usize;
        let id = ids[index];
        match random.next_int(5) {
            0 => {
                let value = random.next_int(100);
                memories.set(id, MemoryValue::Int(value));
                model[index] = Some((value, i64::MAX));
            }
            1 => {
                let value = random.next_int(100);
                let ttl = i64::from(random.next_int(6));
                memories.set_with_expiry(id, MemoryValue::Int(value), ttl);
                model[index] = Some((value, ttl));
            }
            2 => {
                memories.erase(id);
                model[index] = None;
            }
            3 => {
                memories.forget_outdated();
                for slot in &mut model {
                    if let Some((_, ttl)) = slot {
                        if *ttl != i64::MAX {
                            if *ttl <= 0 {
                                *slot = None;
                            } else {
                                *ttl -= 1;
                            }
                        }
                    }
                }
            }
            _ => {
                memories.clear();
                model.iter_mut().for_each(|slot| *slot = None);
            }
        }
        for (index, &id) in ids.iter().enumerate() {
            match model[index] {
                None => {
                    assert!(memories.get(id).is_none(), "{id:?} should be empty");
                    assert_eq!(memories.ttl(id), None);
                }
                Some((value, ttl)) => {
                    assert_eq!(memories.get(id), Some(&MemoryValue::Int(value)), "{id:?}");
                    assert_eq!(memories.ttl(id), (ttl != i64::MAX).then_some(ttl), "{id:?}");
                }
            }
        }
    }
}

#[test]
fn unregistered_memories_read_nothing_ignore_writes_and_fail_every_check() {
    let mut memories = Memories::default();
    memories.set(IsPanicking, MemoryValue::Bool(true));
    assert!(memories.get(IsPanicking).is_none());
    for status in [
        MemoryStatus::Registered,
        MemoryStatus::ValuePresent,
        MemoryStatus::ValueAbsent,
    ] {
        assert!(!memories.check(IsPanicking, status), "{status:?}");
    }
    assert!(!memories.accessors(&[Access::Registered(IsPanicking)]));
    assert!(!memories.accessors(&[Access::Absent(IsPanicking)]));

    memories.register(IsPanicking);
    assert!(memories.check(IsPanicking, MemoryStatus::Registered));
    assert!(memories.check(IsPanicking, MemoryStatus::ValueAbsent));
    assert!(!memories.check(IsPanicking, MemoryStatus::ValuePresent));
    assert!(memories.accessors(&[Access::Absent(IsPanicking), Access::Registered(IsPanicking)]));
    memories.set(IsPanicking, MemoryValue::Bool(true));
    assert!(memories.check(IsPanicking, MemoryStatus::ValuePresent));
    assert!(!memories.accessors(&[Access::Absent(IsPanicking)]));
    assert_eq!(memories.bool(IsPanicking), Some(true));
    memories.erase(IsPanicking);
    assert!(!memories.has(IsPanicking));
    assert!(memories.is_registered(IsPanicking));
}

#[test]
fn an_empty_entity_list_clears_but_an_empty_visible_set_stays() {
    let mut memories = Memories::default();
    memories.register(MemoryId::NearestLivingEntities);
    memories.register(MemoryId::NearestVisibleLivingEntities);
    memories.set(
        MemoryId::NearestLivingEntities,
        MemoryValue::Entities(vec![EntityRef::Stored(3)]),
    );
    memories.set(
        MemoryId::NearestLivingEntities,
        MemoryValue::Entities(Vec::new()),
    );
    assert!(!memories.has(MemoryId::NearestLivingEntities));
    memories.set(
        MemoryId::NearestVisibleLivingEntities,
        MemoryValue::Visible(NearestVisible::new(Vec::new())),
    );
    assert!(memories.has(MemoryId::NearestVisibleLivingEntities));
}

#[test]
fn memory_ids_follow_the_registry() {
    assert_eq!(MemoryId::ALL.len(), 115);
    assert_eq!(MemoryId::Dummy.index(), 0);
    assert_eq!(MemoryId::NearestLivingEntities.name(), "mobs");
    assert_eq!(
        MemoryId::from_key("minecraft:is_panicking"),
        Some(IsPanicking)
    );
    assert_eq!(MemoryId::from_key("is_panicking"), Some(IsPanicking));
    assert_eq!(MemoryId::from_key("minecraft:nope"), None);
    for (index, memory) in MemoryId::ALL.iter().enumerate() {
        assert_eq!(memory.index(), index);
    }
    assert!(DangerDetectedRecently.can_serialize());
    assert!(!MemoryId::WalkTarget.can_serialize());
}

// ---- sensors ----

#[test]
fn a_sensor_first_fires_on_brain_tick_max_delay_1_then_every_scan_rate() {
    for seed in 0..40 {
        for kind in [
            SensorKind::NearestLivingEntities,
            SensorKind::Mob(MobSensorKind::ArmadilloScareDetected),
        ] {
            let rate = i64::from(kind.scan_rate());
            let delay = i64::from(JavaRandom::new(seed).next_int(kind.scan_rate()));
            let mut sensor = Sensor::new(kind, &mut JavaRandom::new(seed));
            assert_eq!(sensor.time_to_tick, delay);
            let first = delay.max(1);
            for tick in 1..=100 {
                let expected = tick >= first && (tick - first) % rate == 0;
                assert_eq!(
                    sensor.advance(),
                    expected,
                    "seed {seed} {kind:?} tick {tick}"
                );
            }
        }
    }
    assert_eq!(SensorKind::HurtBy.scan_rate(), 20);
    assert_eq!(
        SensorKind::Mob(MobSensorKind::ArmadilloScareDetected).scan_rate(),
        5
    );
}

#[test]
fn brain_draws_sensor_delays_in_list_order_and_registers_their_memories() {
    static SENSORS: [SensorKind; 3] = [
        SensorKind::NearestLivingEntities,
        SensorKind::HurtBy,
        SensorKind::Mob(MobSensorKind::ArmadilloScareDetected),
    ];
    let spec = BrainSpec {
        sensors: &SENSORS,
        activities: Vec::new(),
        core: Activity::Core,
        default: Activity::Idle,
    };
    let mut e = JavaRandom::new(1234);
    let brain = Brain::new(&spec, &mut e);
    let mut reference = JavaRandom::new(1234);
    let delays: Vec<i64> = brain.sensors().iter().map(|s| s.time_to_tick).collect();
    assert_eq!(
        delays,
        [
            i64::from(reference.next_int(20)),
            i64::from(reference.next_int(20)),
            i64::from(reference.next_int(5)),
        ]
    );
    assert_eq!(
        e.next_long(),
        reference.next_long(),
        "exactly one draw per sensor"
    );
    let registered: Vec<MemoryId> = brain.memories.registered().collect();
    assert_eq!(
        registered,
        [
            MemoryId::NearestLivingEntities,
            MemoryId::NearestVisibleLivingEntities,
            MemoryId::HurtBy,
            MemoryId::HurtByEntity,
        ]
    );
    // Danger is written by the scare sensor but not required by it: unregistered, ignored.
    assert!(!brain.memories.is_registered(DangerDetectedRecently));
    assert_eq!(
        brain.active().collect::<Vec<_>>(),
        [Activity::Core, Activity::Idle]
    );
}

#[test]
fn hurt_by_sensor_keeps_the_last_source_for_40_ticks() {
    let (mut world, id) = level();
    world.set_game_time(100);
    let mut memories = Memories::default();
    for &memory in SensorKind::HurtBy.requires() {
        memories.register(memory);
    }
    let source = DamageSource::of("minecraft:generic");
    with_cx(&mut world, id, |cx| {
        cx.mob.mob_mut().living.last_damage = Some((source.clone(), 60));
        super::sensor::scan(SensorKind::HurtBy, cx, &mut memories);
    });
    assert_eq!(
        memories.get(MemoryId::HurtBy),
        Some(&MemoryValue::Damage(source.clone()))
    );
    with_cx(&mut world, id, |cx| {
        cx.mob.mob_mut().living.last_damage = Some((source.clone(), 59));
        super::sensor::scan(SensorKind::HurtBy, cx, &mut memories);
    });
    assert!(!memories.has(MemoryId::HurtBy));
}

// ---- combinators ----

#[test]
fn a_timed_leaf_draws_its_duration_from_l_and_stops_after_the_end() {
    let (mut world, id) = level();
    let log = log();
    let mut memories = Memories::default();
    let mut timed = Timed::new(leaf("a", true, true, &log), 2, 4);
    let mut l = world.context().random.clone();
    let draw = i64::from(l.next_int_bounded(3));
    with_cx(&mut world, id, |cx| {
        assert!(timed.try_start(cx, &mut memories, 10));
        assert_eq!(timed.status, BehaviorStatus::Running);
        assert_eq!(timed.end_timestamp, 12 + draw);
        timed.tick_or_stop(cx, &mut memories, 12 + draw);
        assert_eq!(timed.status, BehaviorStatus::Running);
        timed.tick_or_stop(cx, &mut memories, 13 + draw);
        assert_eq!(timed.status, BehaviorStatus::Stopped);
    });
    assert_eq!(world.context().random, l, "one L draw");
    assert_eq!(
        take(&log),
        [
            "a start@10".to_owned(),
            format!("a tick@{}", 12 + draw),
            format!("a stop@{}", 13 + draw)
        ]
    );

    // min == max still draws; canStillUse false stops on the first tick.
    let mut once = Timed::new(leaf("b", true, false, &log), 5, 5);
    let mut l = world.context().random.clone();
    l.next_int_bounded(1);
    with_cx(&mut world, id, |cx| {
        assert!(once.try_start(cx, &mut memories, 0));
        once.tick_or_stop(cx, &mut memories, 1);
    });
    assert_eq!(world.context().random, l);
    assert_eq!(take(&log), ["b start@0", "b stop@1"]);

    // Entry conditions are checked first: an absent required memory refuses the start.
    let mut gated = Timed::new(
        ScriptedLeaf {
            entry: &[(IsPanicking, MemoryStatus::ValuePresent)],
            ..leaf("c", true, true, &log)
        },
        1,
        1,
    );
    memories.register(IsPanicking);
    let before = world.context().random.clone();
    with_cx(&mut world, id, |cx| {
        assert!(!gated.try_start(cx, &mut memories, 0));
    });
    assert_eq!(world.context().random, before, "no draw without a start");
}

#[test]
fn a_gate_starts_with_no_child_and_stops_on_its_first_tick() {
    let (mut world, id) = level();
    let log = log();
    let mut memories = Memories::default();
    memories.register(GazeCooldownTicks);
    memories.set(GazeCooldownTicks, MemoryValue::Int(5));
    let mut gate = BehaviorNode::Gate(GateBehavior::new(
        Vec::new(),
        vec![GazeCooldownTicks],
        OrderPolicy::Ordered,
        RunningPolicy::TryAll,
        vec![
            (node("x", false, true, &log), 1),
            (node("y", false, true, &log), 1),
        ],
    ));
    with_cx(&mut world, id, |cx| {
        assert!(gate.try_start(cx, &mut memories, 0));
        assert_eq!(gate.status(), BehaviorStatus::Running);
        gate.tick_or_stop(cx, &mut memories, 0);
    });
    assert_eq!(gate.status(), BehaviorStatus::Stopped);
    assert!(!memories.has(GazeCooldownTicks), "exit memories erased");
    assert!(take(&log).is_empty());
}

#[test]
fn run_one_starts_the_first_startable_child_and_try_all_every_one() {
    let (mut world, id) = level();
    let log = log();
    let mut memories = Memories::default();
    let children = |log: &Log| {
        vec![
            (node("a", false, true, log), 1),
            (node("b", true, false, log), 1),
            (node("c", true, true, log), 1),
        ]
    };
    let mut run_one = GateBehavior::new(
        Vec::new(),
        Vec::new(),
        OrderPolicy::Ordered,
        RunningPolicy::RunOne,
        children(&log),
    );
    with_cx(&mut world, id, |cx| {
        assert!(run_one.try_start(cx, &mut memories, 0));
        // b stops on its first tick (canStillUse false); no child runs, so the gate stops.
        run_one.tick_or_stop(cx, &mut memories, 0);
    });
    assert_eq!(take(&log), ["b start@0", "b stop@0"]);
    assert_eq!(run_one.status, BehaviorStatus::Stopped);

    let mut try_all = GateBehavior::new(
        Vec::new(),
        Vec::new(),
        OrderPolicy::Ordered,
        RunningPolicy::TryAll,
        children(&log),
    );
    with_cx(&mut world, id, |cx| {
        try_all.try_start(cx, &mut memories, 0);
        try_all.tick_or_stop(cx, &mut memories, 0);
        assert_eq!(try_all.status, BehaviorStatus::Running, "c still runs");
        try_all.do_stop(cx, &mut memories, 1);
    });
    assert_eq!(
        take(&log),
        ["b start@0", "c start@0", "b stop@0", "c tick@0", "c stop@1"]
    );

    // A gate's own entry conditions are checked first.
    memories.register(IsPanicking);
    let mut entry = GateBehavior::run_one(
        vec![(IsPanicking, MemoryStatus::ValuePresent)],
        children(&log),
    );
    with_cx(&mut world, id, |cx| {
        assert!(!entry.try_start(cx, &mut memories, 0));
    });
    assert_eq!(entry.status, BehaviorStatus::Stopped);
}

#[test]
fn one_shots_in_a_gate_run_once_and_never_stay_running() {
    let (mut world, id) = level();
    let mut memories = Memories::default();
    memories.register(IsPanicking);
    memories.register(DangerDetectedRecently);
    let mut gate = GateBehavior::new(
        Vec::new(),
        Vec::new(),
        OrderPolicy::Ordered,
        RunningPolicy::RunOne,
        vec![(
            BehaviorNode::TestOneShot(ScriptedOneShot {
                accessors: &[Access::Absent(IsPanicking)],
                sets: DangerDetectedRecently,
            }),
            1,
        )],
    );
    with_cx(&mut world, id, |cx| {
        assert!(gate.try_start(cx, &mut memories, 0));
        gate.tick_or_stop(cx, &mut memories, 0);
    });
    assert!(memories.has(DangerDetectedRecently));
    assert_eq!(gate.status, BehaviorStatus::Stopped);
}

#[test]
fn shuffle_draws_one_g_float_per_entry_and_sorts_by_weighted_key() {
    let mut g = JavaRandom::new(77);
    let mut reference = g.clone();
    let mut entries: Vec<(usize, i32)> = (0..6).map(|i| (i, 1)).collect();
    shuffle(&mut entries, &mut g);
    // Weight 1: the key is -r, so the order is r descending.
    let mut draws: Vec<(f32, usize)> = (0..6).map(|i| (reference.next_float(), i)).collect();
    draws.sort_by(|a, b| b.0.total_cmp(&a.0));
    let expected: Vec<usize> = draws.iter().map(|&(_, i)| i).collect();
    assert_eq!(
        entries.iter().map(|&(i, _)| i).collect::<Vec<_>>(),
        expected
    );
    assert_eq!(g.next_long(), reference.next_long());

    // A heavier weight wins more often.
    let mut g = JavaRandom::new(5);
    let mut first_heavy = 0;
    for _ in 0..2000 {
        let mut entries = vec![("light", 1), ("heavy", 4)];
        shuffle(&mut entries, &mut g);
        if entries[0].0 == "heavy" {
            first_heavy += 1;
        }
    }
    assert!((1500..1700).contains(&first_heavy), "{first_heavy}");
}

// ---- brain ----

fn spec(log: &Log) -> BrainSpec {
    BrainSpec {
        sensors: &[],
        activities: vec![
            ActivitySpec::new(
                Activity::Idle,
                vec![
                    (0, node("i0", true, true, log)),
                    (1, node("i1", true, true, log)),
                ],
            )
            .with_erase_on_stop(vec![GazeCooldownTicks]),
            ActivitySpec::from_priority(
                Activity::Core,
                0,
                vec![
                    node("c0", true, true, log),
                    BehaviorNode::Test(Timed::new(
                        ScriptedLeaf {
                            entry: &[(GazeCooldownTicks, MemoryStatus::Registered)],
                            ..leaf("c1", true, true, log)
                        },
                        0,
                        0,
                    )),
                ],
            ),
            ActivitySpec::new(
                Activity::Panic,
                vec![(
                    0,
                    BehaviorNode::Test(Timed::new(
                        ScriptedLeaf {
                            entry: &[(DangerDetectedRecently, MemoryStatus::ValuePresent)],
                            ..leaf("p0", true, true, log)
                        },
                        100,
                        100,
                    )),
                )],
            )
            .with_requirements(vec![
                (DangerDetectedRecently, MemoryStatus::ValuePresent),
                (TemptationCooldownTicks, MemoryStatus::ValueAbsent),
            ]),
        ],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

#[test]
fn brain_tick_runs_priorities_then_activities_in_fixed_order() {
    let (mut world, id) = level();
    world.set_game_time(50);
    let log = log();
    let mut brain = Brain::new(&spec(&log), &mut JavaRandom::new(0));
    // Requirements do not register memories; entry conditions do.
    assert!(brain.memories.is_registered(DangerDetectedRecently));
    assert!(brain.memories.is_registered(GazeCooldownTicks));
    assert!(!brain.memories.is_registered(TemptationCooldownTicks));
    // Behaviors last 0 ticks: started and ticked at 50 (end 50), stopped at 51.
    with_cx(&mut world, id, |cx| brain.tick(cx));
    assert_eq!(
        take(&log),
        [
            "c0 start@50",
            "i0 start@50",
            "c1 start@50",
            "i1 start@50",
            "c0 tick@50",
            "i0 tick@50",
            "c1 tick@50",
            "i1 tick@50"
        ]
    );
    assert_eq!(brain.running().count(), 4);

    // Panic is valid (its unregistered "absent" requirement fails, so not yet).
    brain
        .memories
        .set(DangerDetectedRecently, MemoryValue::Bool(true));
    brain.memories.set(GazeCooldownTicks, MemoryValue::Int(3));
    brain.set_active_activity_to_first_valid(&[Activity::Panic, Activity::Idle]);
    assert_eq!(
        brain.active().collect::<Vec<_>>(),
        [Activity::Core, Activity::Idle]
    );
    assert!(!brain.requirements_met(Activity::Panic));
}

#[test]
fn switching_activity_erases_stop_memories_and_keeps_running_behaviors() {
    let (mut world, id) = level();
    world.set_game_time(0);
    let log = log();
    let mut spec = spec(&log);
    spec.activities[2].requirements = vec![(DangerDetectedRecently, MemoryStatus::ValuePresent)];
    let mut brain = Brain::new(&spec, &mut JavaRandom::new(0));
    // Long-running idle behaviors.
    with_cx(&mut world, id, |cx| brain.tick(cx));
    take(&log);
    brain.memories.set(GazeCooldownTicks, MemoryValue::Int(3));
    brain
        .memories
        .set(DangerDetectedRecently, MemoryValue::Bool(true));
    brain.set_active_activity_to_first_valid(&[Activity::Panic, Activity::Idle]);
    assert_eq!(
        brain.active().collect::<Vec<_>>(),
        [Activity::Core, Activity::Panic]
    );
    assert_eq!(brain.active_non_core(), Some(Activity::Panic));
    assert!(
        !brain.memories.has(GazeCooldownTicks),
        "idle's stop memory erased"
    );
    // The tick pass still ticks idle's running behaviors (timed out now, so they stop).
    world.set_game_time(1);
    with_cx(&mut world, id, |cx| brain.tick(cx));
    let events = take(&log);
    assert!(events.contains(&"p0 start@1".to_owned()), "{events:?}");
    assert!(events.contains(&"i0 stop@1".to_owned()), "{events:?}");
    assert!(
        !events.iter().any(|e| e.starts_with("i0 start")),
        "{events:?}"
    );
    // Setting the active activity again changes nothing.
    brain.memories.set(GazeCooldownTicks, MemoryValue::Int(3));
    brain.set_active_activity_to_first_valid(&[Activity::Panic]);
    assert!(brain.memories.has(GazeCooldownTicks));

    with_cx(&mut world, id, |cx| brain.stop_all(cx));
    assert_eq!(brain.running().count(), 0);
}

#[test]
fn the_default_brain_is_vanillas_empty_brain() {
    let brain = Brain::default();
    assert!(brain.is_dead());
    assert_eq!(
        brain.active().collect::<Vec<_>>(),
        [Activity::Core, Activity::Idle]
    );
    assert_eq!(
        Activity::ALL[..3],
        [Activity::Core, Activity::Idle, Activity::Panic]
    );
}

// ---- codec ----

fn keys(compound: &Compound) -> BTreeSet<String> {
    compound
        .compound("memories")
        .unwrap()
        .iter()
        .map(|(k, _)| k.to_owned())
        .collect()
}

fn armadillo_memories() -> Brain {
    let mut brain = Brain::default();
    for memory in [
        DangerDetectedRecently,
        IsPanicking,
        TemptationCooldownTicks,
        GazeCooldownTicks,
        MemoryId::WalkTarget,
        MemoryId::IsInWater,
    ] {
        brain.memories.register(memory);
    }
    brain
}

#[test]
fn brain_nbt_matches_vanillas_shape_and_round_trips() {
    let mut brain = armadillo_memories();
    brain
        .memories
        .set_with_expiry(DangerDetectedRecently, MemoryValue::Bool(true), 79);
    brain.memories.set(IsPanicking, MemoryValue::Bool(false));
    brain
        .memories
        .set(TemptationCooldownTicks, MemoryValue::Int(100));
    brain
        .memories
        .set(MemoryId::IsInWater, MemoryValue::Bool(true));
    brain.memories.set(
        MemoryId::WalkTarget,
        MemoryValue::WalkTarget(super::memory::WalkTarget {
            target: super::memory::PositionTracker::Point(Vec3::new(1.0, 2.0, 3.0)),
            speed: 1.0,
            close_enough: 0,
        }),
    );
    let encoded = nbt::encode(Some(&brain));
    // What vanilla writes for the same memories (key order is a hash order: compare sets).
    let Tag::Compound(vanilla) = plank_nbt::snbt::parse(
        "{memories:{\"minecraft:is_panicking\":{value:0b},\
         \"minecraft:temptation_cooldown_ticks\":{value:100},\
         \"minecraft:is_in_water\":{value:{}},\
         \"minecraft:danger_detected_recently\":{value:1b,ttl:79L}}}",
    )
    .unwrap() else {
        panic!("not a compound");
    };
    assert_eq!(keys(&encoded), keys(&vanilla));
    let ours = encoded.compound("memories").unwrap();
    for (key, tag) in vanilla.compound("memories").unwrap().iter() {
        assert_eq!(ours.get(key), Some(tag), "{key}");
    }

    let mut back = armadillo_memories();
    assert!(nbt::decode(&encoded, &mut back));
    let mut expected = brain.memories.clone();
    expected.erase(MemoryId::WalkTarget);
    assert_eq!(back.memories, expected);
    assert_eq!(back.memories.ttl(DangerDetectedRecently), Some(79));
    assert_eq!(nbt::encode(Some(&back)), encoded);

    // A goal mob.
    assert_eq!(
        nbt::encode(None),
        Compound::new().with("memories", Compound::new())
    );
    assert_eq!(
        nbt::encode(Some(&Brain::default())),
        Compound::new().with("memories", Compound::new())
    );
}

#[test]
fn brain_nbt_read_failures_leave_the_brain_unchanged() {
    let entry = |value: Tag| Compound::new().with("value", value);
    let read = |memories: Compound| {
        let mut brain = armadillo_memories();
        brain.memories.set(GazeCooldownTicks, MemoryValue::Int(7));
        let ok = nbt::decode(&Compound::new().with("memories", memories), &mut brain);
        (ok, brain)
    };
    let good = || Compound::new().with("minecraft:is_panicking", entry(Tag::Byte(1)));
    for bad in [
        good().with("minecraft:no_such_memory", entry(Tag::Byte(1))),
        good().with("minecraft:walk_target", entry(Tag::Byte(1))),
        good().with("minecraft:gaze_cooldown_ticks", Compound::new()),
        good().with(
            "minecraft:gaze_cooldown_ticks",
            entry(Tag::String("x".into())),
        ),
        good().with("minecraft:is_in_water", entry(Tag::Byte(1))),
    ] {
        let (ok, brain) = read(bad.clone());
        assert!(!ok, "{bad:?}");
        assert!(!brain.memories.has(IsPanicking), "{bad:?}");
        assert_eq!(brain.memories.int(GazeCooldownTicks), Some(7));
    }
    let mut no_memories = armadillo_memories();
    assert!(!nbt::decode(&Compound::new(), &mut no_memories));

    // Unregistered serialisable memories are dropped; numeric tags widen; a bad ttl is none.
    let (ok, brain) = read(
        good()
            .with("last_slept", entry(Tag::Long(5)))
            .with(
                "minecraft:temptation_cooldown_ticks",
                entry(Tag::Short(9)).with("ttl", Tag::String("x".into())),
            )
            .with(
                "minecraft:visited_block_positions",
                entry(Tag::Compound(Compound::new())),
            ),
    );
    assert!(ok);
    assert_eq!(brain.memories.bool(IsPanicking), Some(true));
    assert!(!brain.memories.is_registered(MemoryId::LastSlept));
    assert_eq!(brain.memories.int(TemptationCooldownTicks), Some(9));
    assert_eq!(brain.memories.ttl(TemptationCooldownTicks), None);
    assert_eq!(brain.memories.int(GazeCooldownTicks), Some(7), "untouched");
}
