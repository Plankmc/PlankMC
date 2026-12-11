//! The selector's rules (A2.2, D13) with scripted goals.

use plank_types::Vec3;

use super::*;
use crate::entity::ai::goal::{JUMP, LOOK, MOVE, ScriptLog, ScriptedGoal, TARGET};
use crate::entity::ai::test_support::Harness;

fn harness() -> Harness {
    Harness::new("minecraft:zombie", Vec3::new(0.5, 64.0, 0.5))
}

fn goal(log: &ScriptLog, id: u8, flags: Flags) -> GoalKind {
    GoalKind::Scripted(ScriptedGoal {
        id,
        flags,
        can_use: true,
        can_continue: true,
        log: Some(log.clone()),
        ..ScriptedGoal::default()
    })
}

fn scripted(selector: &mut GoalSelector, index: usize) -> &mut ScriptedGoal {
    match &mut selector.goals[index].goal {
        GoalKind::Scripted(goal) => goal,
        other => panic!("not scripted: {other:?}"),
    }
}

fn take(log: &ScriptLog) -> Vec<(u8, &'static str)> {
    std::mem::take(&mut *log.lock().expect("log"))
}

fn running_ids(selector: &GoalSelector) -> Vec<u8> {
    selector
        .running()
        .map(|(_, goal)| match goal {
            GoalKind::Scripted(goal) => goal.id,
            _ => 0,
        })
        .collect()
}

#[test]
fn insertion_order_starts_then_preempts_in_one_tick() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut selector = GoalSelector::default();
    // The low-priority goal comes first in the set: it starts, then the later
    // higher-priority goal preempts it in the same tick.
    selector.add(5, goal(&log, 1, MOVE));
    selector.add(1, goal(&log, 2, MOVE));
    h.run(|cx| selector.tick(cx));
    assert_eq!(
        take(&log),
        [
            (1, "can_use"),
            (1, "start"),
            (2, "can_use"),
            (1, "stop"),
            (2, "start"),
            (2, "tick"),
        ]
    );
    assert_eq!(running_ids(&selector), [2]);
    assert_eq!(selector.locks[0], Some(1));
}

#[test]
fn priority_order_never_preempts_a_running_better_goal() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut selector = GoalSelector::default();
    selector.add(1, goal(&log, 1, MOVE));
    selector.add(5, goal(&log, 2, MOVE));
    h.run(|cx| selector.tick(cx));
    // The worse goal cannot take the lock, so its canUse is never asked.
    assert_eq!(take(&log), [(1, "can_use"), (1, "start"), (1, "tick")]);
}

#[test]
fn equal_priority_and_uninterruptable_holders_keep_their_locks() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut selector = GoalSelector::default();
    selector.add(3, goal(&log, 1, MOVE));
    selector.add(3, goal(&log, 2, MOVE));
    selector.add(2, goal(&log, 3, LOOK));
    scripted(&mut selector, 2).uninterruptable = true;
    selector.add(1, goal(&log, 4, LOOK));
    h.run(|cx| selector.tick(cx));
    assert_eq!(running_ids(&selector), [1, 3]);
    let log = take(&log);
    assert!(!log.contains(&(2, "can_use")));
    assert!(!log.contains(&(4, "can_use")));
}

#[test]
fn stale_locks_block_until_the_next_cleanup() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut selector = GoalSelector::default();
    selector.add(3, goal(&log, 1, MOVE | LOOK));
    selector.add(1, goal(&log, 2, MOVE));
    selector.add(4, goal(&log, 3, LOOK));
    scripted(&mut selector, 1).can_use = false;
    scripted(&mut selector, 2).can_use = false;
    h.run(|cx| selector.tick(cx));
    assert_eq!(running_ids(&selector), [1]);
    assert_eq!(selector.locks, [Some(0), Some(0), None, None]);
    take(&log);

    scripted(&mut selector, 1).can_use = true;
    scripted(&mut selector, 2).can_use = true;
    h.run(|cx| selector.tick(cx));
    // Goal 2 preempts goal 1 for MOVE; goal 1 keeps its stale LOOK lock, which still
    // blocks goal 3 (priority 4 is not better than 3): its canUse is not even asked.
    assert_eq!(running_ids(&selector), [2]);
    assert_eq!(selector.locks, [Some(1), Some(0), None, None]);
    let calls = take(&log);
    assert_eq!(
        calls,
        [
            (1, "can_continue"),
            (2, "can_use"),
            (1, "stop"),
            (2, "start"),
            (2, "tick"),
        ]
    );

    h.run(|cx| selector.tick(cx));
    // The cleanup dropped the stale lock: goal 3 starts now.
    assert_eq!(running_ids(&selector), [2, 3]);
    assert_eq!(selector.locks, [Some(1), Some(2), None, None]);
    let calls = take(&log);
    assert!(calls.contains(&(3, "can_use")));
    assert!(
        !calls.contains(&(1, "can_use")),
        "goal 1 cannot take MOVE back"
    );
}

#[test]
fn holders_stop_lowest_flag_first() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut selector = GoalSelector::default();
    selector.add(5, goal(&log, 1, LOOK));
    selector.add(5, goal(&log, 2, MOVE));
    selector.add(1, goal(&log, 3, LOOK | MOVE));
    scripted(&mut selector, 2).can_use = false;
    h.run(|cx| selector.tick(cx));
    assert_eq!(running_ids(&selector), [1, 2]);
    take(&log);
    scripted(&mut selector, 2).can_use = true;
    h.run(|cx| selector.tick(cx));
    let calls = take(&log);
    let stops: Vec<_> = calls
        .iter()
        .filter(|(_, call)| *call == "stop" || *call == "start")
        .copied()
        .collect();
    // MOVE (bit 0) is handled before LOOK (bit 1): goal 2 stops before goal 1.
    assert_eq!(stops, [(2, "stop"), (1, "stop"), (3, "start")]);
}

#[test]
fn a_goal_without_flags_always_starts_and_stops_nobody() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut selector = GoalSelector::default();
    selector.add(9, goal(&log, 1, MOVE));
    selector.add(10, goal(&log, 2, 0));
    h.run(|cx| selector.tick(cx));
    assert_eq!(running_ids(&selector), [1, 2]);
    assert!(!take(&log).contains(&(1, "stop")));
}

#[test]
fn cleanup_stops_goals_that_cannot_continue_or_have_a_disabled_flag() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut selector = GoalSelector::default();
    selector.add(1, goal(&log, 1, MOVE));
    selector.add(2, goal(&log, 2, LOOK));
    selector.add(3, goal(&log, 3, JUMP));
    h.run(|cx| selector.tick(cx));
    assert_eq!(running_ids(&selector), [1, 2, 3]);
    take(&log);

    scripted(&mut selector, 0).can_continue = false;
    scripted(&mut selector, 0).can_use = false;
    selector.disable_flag(LOOK);
    h.run(|cx| selector.tick(cx));
    assert_eq!(running_ids(&selector), [3]);
    assert_eq!(selector.locks, [None, None, Some(2), None]);
    let calls = take(&log);
    // A goal with a disabled flag is stopped without asking canContinueToUse, and is not
    // asked canUse while the flag stays disabled.
    assert_eq!(
        calls,
        [
            (1, "can_continue"),
            (1, "stop"),
            (2, "stop"),
            (3, "can_continue"),
            (1, "can_use"),
            (3, "tick"),
        ]
    );

    selector.enable_flag(LOOK);
    h.run(|cx| selector.tick(cx));
    assert_eq!(running_ids(&selector), [2, 3]);
}

#[test]
fn alternate_ticks_only_tick_every_tick_goals() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut selector = GoalSelector::default();
    selector.add(1, goal(&log, 1, MOVE));
    selector.add(2, goal(&log, 2, LOOK));
    scripted(&mut selector, 1).every_tick = true;
    selector.add(3, goal(&log, 3, JUMP));
    scripted(&mut selector, 2).can_use = false;
    h.run(|cx| selector.tick(cx));
    take(&log);
    scripted(&mut selector, 0).can_continue = false;
    scripted(&mut selector, 2).can_use = true;
    h.run(|cx| selector.tick_running(cx, false));
    // No cleanup, no starts: a goal that cannot continue keeps running until a full tick.
    assert_eq!(take(&log), [(2, "tick")]);
    assert_eq!(running_ids(&selector), [1, 2]);
    h.run(|cx| selector.tick_running(cx, true));
    assert_eq!(take(&log), [(1, "tick"), (2, "tick")]);
}

#[test]
fn remove_where_stops_in_order_remaps_locks_and_readds_last() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut selector = GoalSelector::default();
    selector.add(2, goal(&log, 1, MOVE));
    selector.add(1, goal(&log, 2, LOOK));
    selector.add(3, goal(&log, 3, JUMP));
    selector.add(4, goal(&log, 4, TARGET));
    scripted(&mut selector, 3).can_use = false;
    h.run(|cx| selector.tick(cx));
    take(&log);
    let is_2_or_4 =
        |goal: &GoalKind| matches!(goal, GoalKind::Scripted(goal) if goal.id == 2 || goal.id == 4);
    h.run(|cx| selector.remove_where(cx, is_2_or_4));
    // Only the running match stops; both leave.
    assert_eq!(take(&log), [(2, "stop")]);
    assert_eq!(running_ids(&selector), [1, 3]);
    assert_eq!(selector.locks, [Some(0), None, Some(1), None]);

    selector.add(1, goal(&log, 2, LOOK));
    h.run(|cx| selector.tick(cx));
    assert_eq!(running_ids(&selector), [1, 3, 2]);
    assert_eq!(selector.locks, [Some(0), Some(2), Some(1), None]);
}

#[test]
fn a_goal_that_removes_its_mob_stops_the_running_tick() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut selector = GoalSelector::default();
    // The first goal removes the mob (a parrot landing on a shoulder); the second one reads
    // it, which panics if the selector keeps ticking goals of a removed record.
    selector.add(1, goal(&log, 1, MOVE));
    selector.add(2, goal(&log, 2, LOOK));
    scripted(&mut selector, 0).removes_mob = true;
    scripted(&mut selector, 1).reads_mob = true;
    h.run(|cx| selector.tick(cx));
    let calls = take(&log);
    assert!(calls.contains(&(1, "tick")), "{calls:?}");
    assert!(!calls.contains(&(2, "tick")), "{calls:?}");
}

#[test]
fn a_goal_that_removes_its_mob_on_start_ends_the_selection() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut selector = GoalSelector::default();
    // A bee entering its hive removes itself in `start`; the goals after it must not ask
    // the removed record (`can_use` reads the mob, which panicked).
    selector.add(1, goal(&log, 1, MOVE));
    selector.add(2, goal(&log, 2, LOOK));
    scripted(&mut selector, 0).removes_mob_on_start = true;
    scripted(&mut selector, 1).reads_mob = true;
    h.run(|cx| selector.tick(cx));
    let calls = take(&log);
    assert!(calls.contains(&(1, "start")), "{calls:?}");
    assert!(!calls.contains(&(2, "can_use")), "{calls:?}");
}

#[test]
fn inactive_tick_is_true_every_third_call() {
    let mut selector = GoalSelector::default();
    let answers: Vec<bool> = (0..7).map(|_| selector.inactive_tick()).collect();
    assert_eq!(answers, [false, false, true, false, false, true, false]);
}

#[test]
fn has_running_and_set_flag() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut selector = GoalSelector::default();
    assert!(!selector.has_running());
    selector.add(1, goal(&log, 1, TARGET));
    h.run(|cx| selector.tick(cx));
    assert!(selector.has_running());
    selector.set_flag(MOVE | JUMP, false);
    assert_eq!(selector.disabled, MOVE | JUMP);
    selector.set_flag(MOVE, true);
    assert_eq!(selector.disabled, JUMP);
}

#[test]
fn alternate_tick_rule() {
    // Full ticks while tickCount <= 1, then by the parity of tickCount + id.
    assert!(is_full_tick(0, 1));
    assert!(is_full_tick(1, 0));
    assert!(is_full_tick(1, 2));
    assert!(!is_full_tick(2, 1));
    assert!(is_full_tick(2, 0));
    assert!(!is_full_tick(3, 0));
    assert!(is_full_tick(3, 1));
    assert!(!is_full_tick(4, -1));
}

#[test]
fn target_selector_ticks_first() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut goals = GoalSelector::default();
    let mut targets = GoalSelector::default();
    goals.add(1, goal(&log, 1, MOVE));
    targets.add(1, goal(&log, 2, TARGET));
    h.run(|cx| tick_selectors(&mut targets, &mut goals, cx, 0, 7));
    assert_eq!(
        take(&log),
        [
            (2, "can_use"),
            (2, "start"),
            (2, "tick"),
            (1, "can_use"),
            (1, "start"),
            (1, "tick"),
        ]
    );
    scripted(&mut goals, 0).every_tick = true;
    // tickCount 2 + id 7 is odd: only the every-tick goals tick.
    h.run(|cx| tick_selectors(&mut targets, &mut goals, cx, 2, 7));
    assert_eq!(take(&log), [(1, "tick")]);
}

#[test]
fn inactive_ticks_run_goals_then_targets_every_third_call() {
    let mut h = harness();
    let log = ScriptLog::default();
    let mut goals = GoalSelector::default();
    let mut targets = GoalSelector::default();
    goals.add(1, goal(&log, 1, MOVE));
    targets.add(1, goal(&log, 2, TARGET));
    for _ in 0..2 {
        h.run(|cx| inactive_tick_selectors(&mut goals, &mut targets, cx));
    }
    assert!(take(&log).is_empty());
    h.run(|cx| inactive_tick_selectors(&mut goals, &mut targets, cx));
    assert_eq!(
        take(&log),
        [
            (1, "can_use"),
            (1, "start"),
            (1, "tick"),
            (2, "can_use"),
            (2, "start"),
            (2, "tick"),
        ]
    );
}
