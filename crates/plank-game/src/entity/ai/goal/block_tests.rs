//! `RemoveBlockGoal` (the zombie's turtle eggs).

use std::sync::Arc;

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::goal::target::gl_test_support::*;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

const EGG: BlockPos = BlockPos::new(2, 64, 0);

fn egg() -> u16 {
    plank_data::blocks::default_state("minecraft:turtle_egg").expect("egg")
}

#[test]
fn a_failed_search_waits_with_one_draw() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = RemoveBlockGoal::zombie_turtle_egg(1.0, 3);
    seed_e(&mut h, 6);
    assert!(!h.run(|cx| goal.can_use(cx)));
    let drawn = JavaRandom::new(6).next_int(200);
    assert_eq!(
        goal.next_start_tick,
        super::super::reduced_tick_delay(200 + drawn)
    );
    assert_eq!(
        next_e(&mut h),
        expected(6, |r| {
            r.next_int(200);
        })
    );
    // The delay counts down without drawing.
    seed_e(&mut h, 6);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(next_e(&mut h), expected(6, |_| {}));
    // No griefing, nothing at all.
    h.world.context().rules.mob_griefing = false;
    goal.next_start_tick = 0;
    seed_e(&mut h, 6);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.next_start_tick, 0);
}

#[test]
fn finds_an_egg_with_air_above() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = RemoveBlockGoal::zombie_turtle_egg(1.0, 3);
    h.world.put(EGG, egg());
    seed_e(&mut h, 6);
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.block_pos, EGG);
    assert_eq!(goal.next_start_tick, 10);
    assert_eq!(
        next_e(&mut h),
        expected(6, |_| {}),
        "a found egg draws nothing"
    );
    let stone = plank_data::blocks::default_state("minecraft:stone").expect("stone");
    h.world.put(BlockPos::new(2, 66, 0), stone);
    goal.next_start_tick = 0;
    assert!(
        !h.run(|cx| goal.can_use(cx)),
        "two blocks of air are needed"
    );
}

#[test]
fn stamps_on_the_egg_and_breaks_it_after_sixty_ticks() {
    let mut h = harness("zombie", Vec3::new(2.5, 64.4375, 0.5));
    let mut goal = RemoveBlockGoal::zombie_turtle_egg(1.0, 3);
    h.world.put(EGG, egg());
    assert!(h.run(|cx| goal.can_use(cx)));
    seed_e(&mut h, 1);
    h.run(|cx| goal.start(cx));
    let mut reference = JavaRandom::new(1);
    let inner = reference.next_int(1200) + 1200;
    assert_eq!(goal.max_stay_ticks, reference.next_int(inner) + 1200);
    for _ in 0..62 {
        assert!(h.run(|cx| goal.can_continue(cx)) || h.world.state(EGG) == 0);
        h.run(|cx| goal.tick(cx));
    }
    assert!(goal.reached_target);
    assert_eq!(h.world.state(EGG), 0, "the egg is gone");
    let sounds = h
        .world
        .context()
        .events
        .drain()
        .filter(|e| matches!(e, WorldEvent::Sound { .. }))
        .count();
    // The progress sound on ticks 0, 6, ..., 60 and the break sound.
    assert_eq!(sounds, 11 + 1);
    h.run(|cx| goal.stop(cx));
    assert_eq!(goal.block_pos, BlockPos::new(0, 0, 0));
    assert_eq!(h.mob(|mob| mob.base().fall_distance), 1.0);
}

#[test]
fn a_cancelled_interaction_keeps_the_egg() {
    let mut h = harness("zombie", Vec3::new(2.5, 64.4375, 0.5));
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityInteract, Answer::Cancel);
    h.world.context().hooks = hooks.clone();
    let mut goal = RemoveBlockGoal::zombie_turtle_egg(1.0, 3);
    h.world.put(EGG, egg());
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    goal.ticks_since_reached_goal = 61;
    h.run(|cx| goal.tick(cx));
    assert_ne!(h.world.state(EGG), 0);
    assert_eq!(goal.ticks_since_reached_goal, 62);
}

/// Gates audit: a silent zombie still makes the stamping and the break sounds in 26.3 and none
/// in 26.4 (`Zombie.ZombieAttackTurtleEggGoal`); the egg breaks either way.
#[test]
fn gates_a_silent_zombie_breaks_eggs_quietly_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let heard = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
        game_data::with_version(version, || {
            let mut h = harness("zombie", Vec3::new(2.5, 64.4375, 0.5));
            let id = h.id;
            h.world.context().entities.get_mut(id).unwrap().base.silent = true;
            let mut goal = RemoveBlockGoal::zombie_turtle_egg(1.0, 3);
            h.world.put(EGG, egg());
            assert!(h.run(|cx| goal.can_use(cx)));
            h.run(|cx| goal.start(cx));
            for _ in 0..62 {
                h.run(|cx| goal.tick(cx));
            }
            assert_eq!(h.world.state(EGG), 0, "the egg is gone");
            h.world
                .context()
                .events
                .drain()
                .filter(|event| matches!(event, WorldEvent::Sound { .. }))
                .count()
        })
    });
    assert_eq!(heard, [12, 0], "sounds (26.3, 26.4)");
}
