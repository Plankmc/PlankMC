//! `BreakDoorGoal`.

use std::sync::Arc;

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::goal::raider::RaiderGoal;
use crate::entity::ai::goal::target::gl_test_support::*;
use crate::entity::ai::path::path::{Path, PathNode};
use crate::entity::ai::test_support::Harness;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::village::raid::RaidData;
use crate::village::raid_raider::join_raid;
use crate::village::raid_store::RaidsStore;
use crate::world::BlockWorld;

const LOWER: BlockPos = BlockPos::new(1, 64, 0);
const UPPER: BlockPos = BlockPos::new(1, 65, 0);

fn door(name: &str, half: &str) -> u16 {
    plank_data::blocks::block(&format!("minecraft:{name}"))
        .and_then(|b| b.state_with(&[("half", half), ("open", "false")]))
        .expect("door state")
}

/// A zombie bumping into an oak door one block east, on hard.
fn setup(name: &str) -> Harness {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    h.world.context().environment.difficulty = 3;
    h.world.put(LOWER, door(name, "lower"));
    h.world.put(UPPER, door(name, "upper"));
    let node = PathNode {
        x: 1,
        y: 64,
        z: 0,
        ..PathNode::default()
    };
    h.nav.path = Some(Path::new(vec![node], LOWER, true));
    h.mob(|mob| mob.base_mut().horizontal_collision = true);
    h
}

#[test]
fn wooden_doors_only() {
    assert!(is_wooden_door(door("oak_door", "upper")));
    assert!(is_wooden_door(door("copper_door", "lower")));
    assert!(!is_wooden_door(door("iron_door", "lower")));
    assert!(!is_wooden_door(0));
}

/// `LevelEvent.playParticlesAndSoundDestroyBlock` and the 26.4 crash guard: a silent zombie
/// breaking the door sends the particles-only event 2014 in 26.4 and the full 2001 in 26.3,
/// and the 1021 crash only when 26.4 does not silence it.
#[test]
fn silent_breaker_sends_2014_only_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let run = |version: GameVersion| {
        game_data::with_version(version, || {
            let mut h = setup("oak_door");
            h.mob(|mob| mob.base_mut().silent = true);
            let mut goal = BreakDoorGoal::default();
            assert!(h.run(|cx| goal.can_use(cx)));
            h.run(|cx| goal.start(cx));
            for _ in 0..240 {
                h.run(|cx| goal.tick(cx));
            }
            let events: Vec<_> = h.world.context().events.drain().collect();
            let has = |id: i32| {
                events.iter().any(|e| match e {
                    // The crash event carries no data; the particle events the door state.
                    WorldEvent::LevelEvent { event, data, .. } if *event == id => {
                        id == 1021 || *data == i32::from(door("oak_door", "upper"))
                    }
                    _ => false,
                })
            };
            (has(2001), has(2014), has(1021))
        })
    };
    assert_eq!(run(GameVersion::V26_3), (true, false, true));
    assert_eq!(run(GameVersion::V26_4), (false, true, false));
}

#[test]
fn can_use_needs_a_collision_a_door_ahead_griefing_and_hard() {
    let mut h = setup("oak_door");
    let mut goal = BreakDoorGoal::default();
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.door_pos, UPPER);
    h.world.context().environment.difficulty = 2;
    assert!(!h.run(|cx| goal.can_use(cx)), "normal difficulty");
    h.world.context().environment.difficulty = 3;
    h.world.context().rules.mob_griefing = false;
    assert!(!h.run(|cx| goal.can_use(cx)), "no griefing");
    h.world.context().rules.mob_griefing = true;
    h.mob(|mob| mob.base_mut().horizontal_collision = false);
    assert!(!h.run(|cx| goal.can_use(cx)), "no collision");
    let mut h = setup("iron_door");
    assert!(!h.run(|cx| goal.can_use(cx)), "an iron door");
}

#[test]
fn breaks_the_door_after_240_ticks() {
    let mut h = setup("oak_door");
    let mut goal = BreakDoorGoal::default();
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    seed_e(&mut h, 8);
    for tick in 1..=240 {
        assert!(h.run(|cx| goal.can_continue(cx)), "tick {tick}");
        h.run(|cx| goal.tick(cx));
    }
    assert_eq!(h.world.state(UPPER), 0, "the door is gone");
    let events: Vec<_> = h.world.context().events.drain().collect();
    let level = |id: i32| {
        events
            .iter()
            .filter(|e| matches!(e, WorldEvent::LevelEvent { event, .. } if *event == id))
            .count()
    };
    let mut reference = crate::util::java_random::JavaRandom::new(8);
    let knocks = (0..240).filter(|_| reference.next_int(20) == 0).count();
    assert_eq!(level(1019), knocks);
    assert_eq!(level(1021), 1);
    assert!(events.iter().any(|e| matches!(
        e,
        WorldEvent::LevelEvent { event: 2001, data, .. } if *data == i32::from(door("oak_door", "upper"))
    )));
    // The crack stages 0 to 10.
    let stages = events
        .iter()
        .filter(|e| matches!(e, WorldEvent::BlockDestruction { .. }))
        .count();
    assert_eq!(stages, 11);
    // Vanilla keeps going one more tick (240 is not past the break time).
    assert!(h.run(|cx| goal.can_continue(cx)));
    h.run(|cx| goal.tick(cx));
    assert!(!h.run(|cx| goal.can_continue(cx)), "past the break time");
    h.run(|cx| goal.stop(cx));
    assert!(
        h.world
            .context()
            .events
            .drain()
            .any(|e| matches!(e, WorldEvent::BlockDestruction { progress: -1, .. }))
    );
}

/// `AbstractIllager.RaiderOpenDoorGoal`: `OpenDoorGoal(false)` gated on an active raid --
/// with a door ahead it starts only in a raid, `start` opens the door and `stop` closes it.
#[test]
fn raider_open_door_needs_an_active_raid_and_a_door_ahead() {
    let mut h = setup("oak_door");
    let mut goal = RaiderGoal::RaiderOpenDoor(OpenDoorGoal::new(false));
    assert!(
        !h.run(|cx| goal.can_use(cx)),
        "no raid: the goal refuses despite the door ahead"
    );
    // Join an active raid as wave 1.
    let uuid = h.mob(|mob| mob.base().uuid);
    let mut store = RaidsStore::new();
    store.put(RaidData::create(2, BlockPos::new(0, 64, 0), 2));
    h.world.set_raids(store);
    assert!(
        join_raid(&mut h.world, 2, 1, uuid, false),
        "the mob joins the raid"
    );
    assert!(
        h.run(|cx| goal.can_use(cx)),
        "active raid and a door ahead: the goal starts"
    );
    assert!(
        !h.run(|cx| goal.can_continue(cx)),
        "closeDoor=false never continues"
    );
    h.run(|cx| goal.start(cx));
    assert_eq!(
        plank_data::blocks::property_of(h.world.state(UPPER), "open"),
        Some("true"),
        "start opens the door"
    );
    h.run(|cx| goal.stop(cx));
    assert_eq!(
        plank_data::blocks::property_of(h.world.state(UPPER), "open"),
        Some("false"),
        "stop closes the door"
    );
}

#[test]
fn a_cancelled_break_restarts_the_goal() {
    let mut h = setup("oak_door");
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityBreakDoor, Answer::Cancel);
    h.world.context().hooks = hooks.clone();
    let mut goal = BreakDoorGoal::default();
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    goal.break_time = 239;
    h.run(|cx| goal.tick(cx));
    assert_eq!(goal.break_time, 0);
    assert_ne!(h.world.state(UPPER), 0, "the door stays");
    assert_eq!(hooks.calls_of(HookId::EntityBreakDoor).len(), 1);
}

/// The search reads the path nodes up to the next index plus two, takes the first wooden
/// door in reach, then tries above the mob; a finished path ends it before any of that.
#[test]
fn structure_gm32_door_search_order_and_fallback() {
    let node = |x: i32, z: i32| PathNode {
        x,
        y: 64,
        z,
        ..PathNode::default()
    };
    let search = |h: &mut Harness| {
        let mut door_pos = BlockPos::new(0, 0, 0);
        let mut has_door = false;
        let found = h.run(|cx| door_ahead(cx, &mut door_pos, &mut has_door));
        assert_eq!(found, has_door);
        (found, door_pos)
    };

    let mut h = setup("oak_door");
    h.world
        .put(BlockPos::new(0, 65, 1), door("oak_door", "upper"));
    h.nav.path = Some(Path::new(vec![node(0, 1), node(1, 0)], LOWER, true));
    assert_eq!(search(&mut h), (true, BlockPos::new(0, 65, 1)), "the first");

    // Only the first two nodes are read at next index 0; the door is at the third.
    h.world.put(BlockPos::new(0, 65, 1), 0);
    h.nav.path = Some(Path::new(
        vec![node(0, 0), node(0, 1), node(1, 0)],
        LOWER,
        true,
    ));
    assert_eq!(search(&mut h), (false, UPPER_ABOVE_MOB), "feet fallback");

    h.world.put(UPPER_ABOVE_MOB, door("oak_door", "upper"));
    assert_eq!(search(&mut h), (true, UPPER_ABOVE_MOB));

    let mut done = Path::new(vec![node(1, 0)], LOWER, true);
    done.next = 1;
    h.nav.path = Some(done);
    assert_eq!(search(&mut h), (false, BlockPos::new(0, 0, 0)));
}

/// The block one above the mob of [`setup`].
const UPPER_ABOVE_MOB: BlockPos = BlockPos::new(0, 65, 0);
