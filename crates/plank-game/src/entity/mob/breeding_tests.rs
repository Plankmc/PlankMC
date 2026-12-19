//! The breeding core: age, love, mating, the child, the age lock and the hidden draws.

use std::sync::Arc;

use plank_types::Vec3;

use super::*;
use crate::entity::ai::goal::target::gl_test_support::*;
use crate::entity::ai::test_support::Harness;
use crate::entity::events::EntityEvent;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::util::java_random::JavaRandom;

fn ageable(h: &Harness, id: i32) -> super::super::state::AgeableState {
    mob(h, id).mob.ageable.expect("ageable")
}

fn edit(h: &mut Harness, id: i32, f: impl FnOnce(&mut super::super::state::AgeableState)) {
    f(mob_mut(h, id).mob.ageable.as_mut().expect("ageable"));
}

#[test]
fn babies_grow_one_tick_at_a_time_and_cross_into_adults() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    let adult_width = h.mob(|mob| mob.base().width);
    set_age_of(h.world.context().entities.get_mut(id).expect("cow"), -2);
    assert!(mob(&h, id).is_baby());
    assert!(h.mob(|mob| mob.base().width) < adult_width, "the baby box");
    h.mob(ai_step);
    assert_eq!(ageable(&h, id).age, -1);
    h.mob(ai_step);
    assert_eq!(ageable(&h, id).age, 0);
    assert!(!mob(&h, id).is_baby());
    assert_eq!(h.mob(|mob| mob.base().width), adult_width);
    // A locked baby stays a baby.
    edit(&mut h, id, |a| {
        a.age = -5;
        a.age_locked = true;
    });
    h.mob(ai_step);
    assert_eq!(ageable(&h, id).age, -5);
}

#[test]
fn parents_count_their_cooldown_down() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    edit(&mut h, id, |a| a.age = PARENT_AGE);
    h.mob(ai_step);
    assert_eq!(ageable(&h, id).age, PARENT_AGE - 1);
}

#[test]
fn love_counts_down_with_heart_draws_every_ten_ticks() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    edit(&mut h, id, |a| a.in_love = 21);
    seed_e(&mut h, 4);
    for _ in 0..21 {
        h.mob(ai_step);
    }
    assert_eq!(ageable(&h, id).in_love, 0);
    // Hearts at 20, 10 and 0: three gaussians and three doubles each.
    assert_eq!(
        next_e(&mut h),
        expected(4, |r| {
            for _ in 0..3 {
                for _ in 0..3 {
                    r.next_gaussian();
                }
                for _ in 0..3 {
                    r.next_double();
                }
            }
        })
    );
    // Any age but 0 ends love.
    edit(&mut h, id, |a| {
        a.in_love = 100;
        a.age = 50;
    });
    h.mob(ai_step);
    assert_eq!(ageable(&h, id).in_love, 0);
}

#[test]
fn forced_age_and_age_lock_particles_draw() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    edit(&mut h, id, |a| {
        a.forced_age_timer = 8;
        a.age_lock_cooldown = 4;
    });
    seed_e(&mut h, 2);
    for _ in 0..8 {
        h.mob(ai_step);
    }
    // Forced age at 8 and 4 (every 4), the lock at 4 and 2 (every 2): three doubles each.
    // Order per tick: forced age first, then the lock.
    assert_eq!(
        next_e(&mut h),
        expected(2, |r| {
            for _ in 0..12 {
                r.next_double();
            }
        })
    );
    assert_eq!(ageable(&h, id).forced_age_timer, 0);
    assert_eq!(ageable(&h, id).age_lock_cooldown, 0);
}

#[test]
fn feeding_a_baby_ages_it_up_a_tenth_with_forced_age() {
    assert_eq!(speed_up_seconds_when_feeding(24000), 120);
    assert_eq!(speed_up_seconds_when_feeding(19), 0);
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    edit(&mut h, id, |a| a.age = BABY_START_AGE);
    h.mob(|mob| age_up(mob, 120, true));
    let a = ageable(&h, id);
    assert_eq!(
        (a.age, a.forced_age, a.forced_age_timer),
        (-21600, 2400, 40)
    );
    // Reaching 0 jumps to the forced age.
    edit(&mut h, id, |a| a.age = -100);
    h.mob(|mob| age_up(mob, 10, true));
    let a = ageable(&h, id);
    assert_eq!(a.age, 2500, "forced age 2400 + 100");
}

#[test]
fn set_in_love_runs_the_hook_and_sends_hearts() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    h.mob(|mob| set_in_love(mob, None));
    assert_eq!(ageable(&h, id).in_love, LOVE_TICKS);
    assert!(
        h.world
            .context_ref()
            .events
            .entities
            .events()
            .contains(&EntityEvent::EntityEvent { id, event: 18 })
    );
    edit(&mut h, id, |a| a.in_love = 0);
    hooks.answer(HookId::EnterLoveMode, Answer::Int(30));
    h.mob(|mob| set_in_love(mob, None));
    assert_eq!(ageable(&h, id).in_love, 30);
    edit(&mut h, id, |a| a.in_love = 0);
    hooks.answer(HookId::EnterLoveMode, Answer::Cancel);
    h.mob(|mob| set_in_love(mob, None));
    assert_eq!(ageable(&h, id).in_love, 0);
}

#[test]
fn mating_makes_a_baby_parents_age_6000_and_an_orb() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let partner = add_mob(&mut h, "cow", Vec3::new(1.5, 64.0, 0.5));
    edit(&mut h, me, |a| a.in_love = 600);
    assert!(
        !h.mob(|mob| can_mate(mob, partner)),
        "the partner is not in love"
    );
    edit(&mut h, partner, |a| a.in_love = 600);
    assert!(h.mob(|mob| can_mate(mob, partner)));
    assert!(!h.mob(|mob| can_mate(mob, me)), "not with itself");
    seed_e(&mut h, 12);
    let child = h.mob(|mob| spawn_child(mob, partner)).expect("child");
    let baby = ageable(&h, child);
    assert_eq!(baby.age, BABY_START_AGE);
    assert_eq!(
        h.world
            .context_ref()
            .entities
            .get(child)
            .expect("child")
            .base
            .pos,
        Vec3::new(0.5, 64.0, 0.5)
    );
    for parent in [me, partner] {
        let a = ageable(&h, parent);
        assert_eq!((a.age, a.in_love), (PARENT_AGE, 0));
    }
    let orb = h
        .world
        .context_ref()
        .entities
        .iter()
        .find_map(|e| match &e.kind {
            crate::entity::EntityKind::ExperienceOrb(orb) => Some(orb.value),
            _ => None,
        })
        .expect("an orb");
    // The draws: the child's UUID and yaw, the variant boolean, then the experience.
    let mut reference = JavaRandom::new(12);
    crate::util::uuid::insecure_uuid(&mut reference);
    reference.next_float();
    reference.next_boolean();
    assert_eq!(orb, reference.next_int(7) + 1);
}

#[test]
fn a_kind_child_replaces_the_generic_one() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let partner = add_mob(&mut h, "cow", Vec3::new(1.5, 64.0, 0.5));
    edit(&mut h, me, |a| a.in_love = 600);
    edit(&mut h, partner, |a| a.in_love = 600);
    seed_e(&mut h, 12);
    let chicken = crate::entity::types::type_id("minecraft:chicken").unwrap();
    let child = h
        .mob(|mob| {
            spawn_child_with(mob, partner, |cx, _| {
                let child =
                    crate::entity::mob::spawn::create(cx.world, chicken, Vec3::new(0.5, 64.0, 0.5));
                BreedOffspring::Child(Box::new(child))
            })
        })
        .expect("child");
    // The kind's child is kept (a chicken, not a cow) and is a baby at the parent.
    let child_entity = h.world.context_ref().entities.get(child).expect("child");
    let EntityKind::Mob(child_mob) = &child_entity.kind else {
        panic!("a mob child");
    };
    assert!(matches!(
        child_mob.species,
        crate::entity::mob::species::Species::Chicken(_)
    ));
    assert!(mob(&h, child).is_baby());
    // The draws: the kind child's UUID and yaw, the chicken's egg timer, then the
    // experience (no variant boolean).
    let mut reference = JavaRandom::new(12);
    crate::util::uuid::insecure_uuid(&mut reference);
    reference.next_float();
    reference.next_int(6000);
    let expected_experience = reference.next_int(7) + 1;
    let orb = h
        .world
        .context_ref()
        .entities
        .iter()
        .find_map(|e| match &e.kind {
            crate::entity::EntityKind::ExperienceOrb(orb) => Some(orb.value),
            _ => None,
        })
        .expect("an orb");
    assert_eq!(orb, expected_experience);
}

#[test]
fn a_kind_without_a_child_still_ages_the_parents_and_draws_the_experience() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let partner = add_mob(&mut h, "cow", Vec3::new(1.5, 64.0, 0.5));
    edit(&mut h, me, |a| a.in_love = 600);
    edit(&mut h, partner, |a| a.in_love = 600);
    seed_e(&mut h, 12);
    let mobs = |h: &Harness| {
        h.world
            .context_ref()
            .entities
            .iter()
            .filter(|e| matches!(e.kind, EntityKind::Mob(_)))
            .count()
    };
    let before = mobs(&h);
    assert_eq!(
        h.mob(|mob| spawn_child_with(mob, partner, |_, _| BreedOffspring::None)),
        None
    );
    assert_eq!(mobs(&h), before, "no child was added");
    for parent in [me, partner] {
        assert_eq!(ageable(&h, parent).age, PARENT_AGE);
    }
    let orb = h
        .world
        .context_ref()
        .entities
        .iter()
        .find_map(|e| match &e.kind {
            crate::entity::EntityKind::ExperienceOrb(orb) => Some(orb.value),
            _ => None,
        })
        .expect("an orb");
    // One draw: the experience (the orb's own constructor random follows it).
    assert_eq!(orb, JavaRandom::new(12).next_int(7) + 1);
}

#[test]
fn the_d1_default_offspring_is_generic() {
    // The iron golem does not breed: its hook stays the D1 default.
    let mut h = harness("iron_golem", Vec3::new(0.5, 64.0, 0.5));
    let partner = add_mob(&mut h, "iron_golem", Vec3::new(1.5, 64.0, 0.5));
    assert!(matches!(
        h.mob(|mob| crate::entity::mob::kinds::get_breed_offspring(mob, partner)),
        BreedOffspring::Generic
    ));
}

#[test]
fn a_cancelled_breed_resets_love_and_adds_nothing() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let partner = add_mob(&mut h, "cow", Vec3::new(1.5, 64.0, 0.5));
    edit(&mut h, me, |a| a.in_love = 600);
    edit(&mut h, partner, |a| a.in_love = 600);
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityBreed, Answer::Cancel);
    h.world.context().hooks = hooks.clone();
    let before = h.world.context_ref().entities.len();
    assert_eq!(h.mob(|mob| spawn_child(mob, partner)), None);
    assert_eq!(h.world.context_ref().entities.len(), before);
    assert_eq!(ageable(&h, me).in_love, 0);
    assert_eq!(ageable(&h, partner).in_love, 0);
    assert_eq!(ageable(&h, me).age, 0);
}

#[test]
fn no_orb_without_mob_drops() {
    let mut h = harness("chicken", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let partner = add_mob(&mut h, "chicken", Vec3::new(1.5, 64.0, 0.5));
    edit(&mut h, me, |a| a.in_love = 600);
    edit(&mut h, partner, |a| a.in_love = 600);
    h.world.context().rules.mob_drops = false;
    assert!(h.mob(|mob| spawn_child(mob, partner)).is_some());
    assert!(
        !h.world
            .context_ref()
            .entities
            .iter()
            .any(|e| matches!(e.kind, crate::entity::EntityKind::ExperienceOrb(_)))
    );
}

/// Paper's `EntityFertilizeEggEvent` for a frog: a cancel stops the whole breeding
/// (the factory reset both loves; no ageing, no orb, no pregnancy).
#[test]
fn a_cancelled_fertilize_egg_stops_frog_breeding() {
    let mut h = harness("frog", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let partner = add_mob(&mut h, "frog", Vec3::new(1.5, 64.0, 0.5));
    edit(&mut h, me, |a| a.in_love = 600);
    edit(&mut h, partner, |a| a.in_love = 600);
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityFertilizeEgg, Answer::Cancel);
    h.world.context().hooks = hooks;
    assert_eq!(h.mob(|mob| spawn_child(mob, partner)), None);
    for parent in [me, partner] {
        let a = ageable(&h, parent);
        assert_eq!(
            (a.age, a.in_love),
            (0, 0),
            "no ageing; loves reset by the cancel"
        );
    }
    assert!(
        !h.world
            .context_ref()
            .entities
            .iter()
            .any(|e| matches!(e.kind, crate::entity::EntityKind::ExperienceOrb(_))),
        "no orb"
    );
}

/// The turtle's own breed goal sends no heart event (18); the frog's, through
/// `finalizeSpawnChildFromBreeding`, does. A cancelled turtle fertilize also
/// stops the whole breeding (no egg, no ageing).
#[test]
fn turtle_breeding_sends_no_heart_event_and_a_cancel_stops_it() {
    let mut h = harness("turtle", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let partner = add_mob(&mut h, "turtle", Vec3::new(1.5, 64.0, 0.5));
    edit(&mut h, me, |a| a.in_love = 600);
    edit(&mut h, partner, |a| a.in_love = 600);
    assert_eq!(h.mob(|mob| spawn_child(mob, partner)), None);
    assert!(
        !h.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(event, EntityEvent::EntityEvent { event: 18, .. })),
        "no heart event for a turtle"
    );
    {
        let entity = h.world.context_ref().entities.get(me).unwrap();
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("not a mob")
        };
        assert!(
            matches!(&mob.species, crate::entity::mob::species::Species::Turtle(d) if d.has_egg),
            "the egg was set"
        );
    }

    let mut h = harness("turtle", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let partner = add_mob(&mut h, "turtle", Vec3::new(1.5, 64.0, 0.5));
    edit(&mut h, me, |a| a.in_love = 600);
    edit(&mut h, partner, |a| a.in_love = 600);
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityFertilizeEgg, Answer::Cancel);
    h.world.context().hooks = hooks;
    assert_eq!(h.mob(|mob| spawn_child(mob, partner)), None);
    for parent in [me, partner] {
        let a = ageable(&h, parent);
        assert_eq!(
            (a.age, a.in_love),
            (0, 0),
            "the cancel stopped the breeding"
        );
    }
    let entity = h.world.context_ref().entities.get(me).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    assert!(
        matches!(&mob.species, crate::entity::mob::species::Species::Turtle(d) if !d.has_egg),
        "no egg on a cancel"
    );

    // The frog control: its breeding does send the heart event.
    let mut h = harness("frog", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let partner = add_mob(&mut h, "frog", Vec3::new(1.5, 64.0, 0.5));
    edit(&mut h, me, |a| a.in_love = 600);
    edit(&mut h, partner, |a| a.in_love = 600);
    assert_eq!(h.mob(|mob| spawn_child(mob, partner)), None);
    assert!(
        h.world
            .context_ref()
            .events
            .entities
            .events()
            .contains(&EntityEvent::EntityEvent { id: me, event: 18 }),
        "the frog sends the heart event"
    );
}

#[test]
fn a_golden_dandelion_toggles_the_age_lock_of_a_baby() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    add_player(
        &mut h,
        100,
        Vec3::new(2.5, 64.0, 0.5),
        item("golden_dandelion"),
    );
    let mut players = std::mem::take(h.world.memory_players_mut());
    let mut interact_now = |h: &mut Harness| {
        let mut cx = MobCtx {
            world: &mut h.world,
            players: &mut players,
            id,
        };
        interact(&mut cx, 100, Hand::Main)
    };
    assert_eq!(interact_now(&mut h), InteractionResult::Pass, "an adult");
    edit(&mut h, id, |a| a.age = -100);
    assert!(interact_now(&mut h).consumes_action());
    let a = ageable(&h, id);
    assert!(a.age_locked);
    assert_eq!(
        (a.age, a.age_lock_cooldown),
        (BABY_START_AGE, AGE_LOCK_COOLDOWN)
    );
    assert!(mob(&h, id).mob.persistence_required);
    assert_eq!(interact_now(&mut h), InteractionResult::Pass, "on cooldown");
    edit(&mut h, id, |a| a.age_lock_cooldown = 0);
    assert!(interact_now(&mut h).consumes_action());
    assert!(!ageable(&h, id).age_locked);
    // A cancelled toggle answers success and changes nothing.
    edit(&mut h, id, |a| a.age_lock_cooldown = 0);
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::ToggleAgeLock, Answer::Cancel);
    h.world.context().hooks = hooks;
    assert!(interact_now(&mut h).consumes_action());
    assert!(!ageable(&h, id).age_locked);
}

#[test]
fn hurt_ends_love_only_when_the_damage_went_through() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    edit(&mut h, id, |a| a.in_love = 600);
    let source = DamageSource::of("minecraft:generic");
    h.mob(|mob| on_hurt(mob, &source, &HurtOutcome::default()));
    assert_eq!(ageable(&h, id).in_love, 600);
    let hurt = HurtOutcome {
        hurt: true,
        ..HurtOutcome::default()
    };
    h.mob(|mob| on_hurt(mob, &source, &hurt));
    assert_eq!(ageable(&h, id).in_love, 0);
}

#[test]
fn custom_server_ai_step_ends_love_for_a_baby() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    edit(&mut h, id, |a| {
        a.in_love = 600;
        a.age = -10;
    });
    h.run(custom_server_ai_step);
    assert_eq!(ageable(&h, id).in_love, 0);
}

/// MV-B2: a silent mob's golden dandelion toggle plays no sound in 26.4; 26.3 plays it.
#[test]
fn mv_b2_golden_dandelion_sound_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let run = |silent: bool| -> bool {
        let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
        let id = h.id;
        edit(&mut h, id, |a| a.age = -100);
        h.world.context().entities.get_mut(id).unwrap().base.silent = silent;
        add_player(
            &mut h,
            100,
            Vec3::new(2.5, 64.0, 0.5),
            item("golden_dandelion"),
        );
        let mut players = std::mem::take(h.world.memory_players_mut());
        let mut cx = MobCtx {
            world: &mut h.world,
            players: &mut players,
            id,
        };
        let golden =
            crate::combat::attack::sound_id("minecraft:item.golden_dandelion.use").unwrap();
        assert!(interact(&mut cx, 100, Hand::Main).consumes_action());
        cx.world
            .context_ref()
            .events
            .events()
            .iter()
            .any(|event| matches!(event, WorldEvent::Sound { sound, .. } if *sound == golden))
    };
    assert!(run(true), "26.3 plays it for a silent mob");
    game_data::with_version(GameVersion::V26_4, || {
        assert!(!run(true), "26.4 skips it");
        assert!(run(false), "a loud mob still hears it");
    });
}

#[test]
fn forced_age_timer_starts_only_when_it_was_zero() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    edit(&mut h, id, |a| {
        a.age = BABY_START_AGE;
        a.forced_age_timer = 7;
    });
    h.mob(|mob| age_up(mob, 120, true));
    let a = ageable(&h, id);
    assert_eq!(
        (a.age, a.forced_age, a.forced_age_timer),
        (-21600, 2400, 7),
        "a running timer is not restarted"
    );
    // The cap at 0 comes first, the gain of 100 joins the remembered age, and only then
    // does the adult age become that remembered age.
    edit(&mut h, id, |a| a.age = -100);
    h.mob(|mob| age_up(mob, 10, true));
    let a = ageable(&h, id);
    assert_eq!((a.age, a.forced_age, a.forced_age_timer), (2500, 2500, 7));
}

#[test]
fn mating_needs_the_same_breed_before_either_love_matters() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let pig = add_mob(&mut h, "pig", Vec3::new(1.5, 64.0, 0.5));
    edit(&mut h, me, |a| a.in_love = 600);
    edit(&mut h, pig, |a| a.in_love = 600);
    assert!(
        !h.mob(|mob| can_mate(mob, pig)),
        "both in love, but not the same breed"
    );
    let cow = add_mob(&mut h, "cow", Vec3::new(2.5, 64.0, 0.5));
    edit(&mut h, cow, |a| a.in_love = 600);
    assert!(h.mob(|mob| can_mate(mob, cow)));
}

#[test]
fn feeding_prefers_love_for_an_adult_and_ageing_for_a_baby() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let id = h.id;
    add_player(
        &mut h,
        100,
        Vec3::new(2.5, 64.0, 0.5),
        plank_items::ItemId::from_name("minecraft:wheat").unwrap(),
    );
    let result = h.mob(|cx| interact(cx, 100, crate::interaction::place_context::Hand::Main));
    assert_eq!(
        result,
        crate::interaction::use_on::InteractionResult::Success(
            crate::interaction::use_on::SwingSource::Server
        ),
        "an adult that can fall in love"
    );
    let a = ageable(&h, id);
    assert_eq!((a.age, a.in_love), (0, LOVE_TICKS));

    edit(&mut h, id, |a| {
        a.age = BABY_START_AGE;
        a.in_love = 0;
    });
    let result = h.mob(|cx| interact(cx, 100, crate::interaction::place_context::Hand::Main));
    assert_eq!(
        result,
        crate::interaction::use_on::InteractionResult::Success(
            crate::interaction::use_on::SwingSource::Client
        ),
        "a baby grows instead"
    );
    let a = ageable(&h, id);
    assert_eq!((a.age, a.forced_age), (-21600, 2400));
}
