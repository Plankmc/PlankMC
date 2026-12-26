//! `PanicGoal`, `BreedGoal`, `TemptGoal` and `FollowParentGoal`.

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::NavRequest;
use crate::entity::ai::goal::selector::WrappedGoal;
use crate::entity::ai::goal::target::gl_test_support::*;
use crate::entity::events::EntityEvent;
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;

fn hurt_by(h: &mut Harness, kind: &str) {
    let id = h.id;
    let now = h.world.game_time();
    mob_mut(h, id).living.last_damage = Some((DamageSource::of(kind), now));
}

use crate::entity::ai::test_support::Harness;

#[test]
fn panic_needs_a_recent_panic_cause() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = PanicGoal::new(2.0);
    assert!(!h.run(|cx| goal.can_use(cx)));
    hurt_by(&mut h, "minecraft:fall");
    assert!(!h.run(|cx| goal.can_use(cx)), "a fall is no panic cause");
    hurt_by(&mut h, "minecraft:mob_attack");
    // No random position: the recording navigator has no stable destination.
    assert!(!h.run(|cx| goal.can_use(cx)));
}

#[test]
fn burning_panic_runs_to_the_nearest_water() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = PanicGoal::new(2.0);
    hurt_by(&mut h, "minecraft:mob_attack");
    h.mob(|mob| mob.base_mut().remaining_fire_ticks = 40);
    let water = plank_data::blocks::default_state("minecraft:water").expect("water");
    h.world.put(BlockPos::new(3, 64, 1), water);
    h.world.put(BlockPos::new(-1, 63, 0), water);
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(
        goal.pos,
        Vec3::new(-1.0, 63.0, 0.0),
        "manhattan distance 2 before 4"
    );
    h.nav = crate::entity::ai::RecordingNavigator::accepting();
    h.run(|cx| goal.start(cx));
    assert!(goal.running);
    assert_eq!(
        h.nav.requests,
        [NavRequest::MoveToPos {
            x: -1.0,
            y: 63.0,
            z: 0.0,
            speed: 2.0
        }]
    );
    assert!(h.run(|cx| goal.can_continue(cx)));
    h.run(|cx| goal.stop(cx));
    assert!(!goal.running);
}

#[test]
fn the_manhattan_box_walks_shells_x_then_y_then_z() {
    let out = manhattan_box(BlockPos::new(0, 0, 0), 1, 1);
    let first: Vec<(i32, i32, i32)> = out.iter().take(8).map(|p| (p.x, p.y, p.z)).collect();
    assert_eq!(
        first,
        [
            (0, 0, 0),
            (-1, 0, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
            (0, 1, 0),
            (1, 0, 0),
            (-1, -1, 0),
        ]
    );
    assert_eq!(out.len(), 27, "the whole 3x3x3 box");
}

#[test]
fn a_running_panic_goal_or_the_brain_memory_means_panicking() {
    let mut ai = crate::entity::ai::MobAi::default();
    assert!(!is_panicking(&ai));
    ai.goals.goals.push(WrappedGoal {
        priority: 1,
        goal: GoalKind::Panic(PanicGoal::new(2.0)),
        running: true,
    });
    assert!(is_panicking(&ai));
}

fn love(h: &mut Harness, id: i32) {
    let ageable = mob_mut(h, id).mob.ageable.as_mut().expect("ageable");
    ageable.in_love = 600;
}

#[test]
fn breed_finds_the_nearest_partner_and_makes_a_child_after_thirty_full_ticks() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = BreedGoal::new(1.0);
    let me = h.id;
    let far = add_mob(&mut h, "cow", Vec3::new(5.5, 64.0, 0.5));
    let near = add_mob(&mut h, "cow", Vec3::new(2.5, 64.0, 0.5));
    let _chicken = add_mob(&mut h, "chicken", Vec3::new(1.5, 64.0, 0.5));
    assert!(!h.run(|cx| goal.can_use(cx)), "not in love");
    love(&mut h, me);
    assert!(!h.run(|cx| goal.can_use(cx)), "nobody else in love");
    love(&mut h, far);
    love(&mut h, near);
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.partner, Some(near));
    h.run(|cx| goal.start(cx));
    h.world.context().events.entities.take();
    for tick in 1..=30 {
        assert!(h.run(|cx| goal.can_continue(cx)), "tick {tick}");
        h.run(|cx| goal.tick(cx));
    }
    assert!(
        !h.run(|cx| goal.can_continue(cx)),
        "the partner is out of love"
    );
    let parents = [me, near].map(|id| mob(&h, id).mob.ageable.expect("ageable"));
    for parent in parents {
        assert_eq!((parent.age, parent.in_love), (6000, 0));
    }
    let child = h
        .world
        .context_ref()
        .entities
        .iter()
        .find(|e| {
            matches!(&e.kind, crate::entity::EntityKind::Mob(m) if m.is_baby())
                && e.base.type_id
                    == h.world
                        .context_ref()
                        .entities
                        .get(me)
                        .expect("me")
                        .base
                        .type_id
        })
        .map(|e| e.base.id)
        .expect("a child");
    assert_eq!(mob(&h, child).mob.ageable.expect("ageable").age, -24000);
    let orbs = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter(|e| matches!(e.kind, crate::entity::EntityKind::ExperienceOrb(_)))
        .count();
    assert_eq!(orbs, 1);
    let events = &h.world.context_ref().events.entities;
    assert!(
        events
            .events()
            .contains(&EntityEvent::EntityEvent { id: me, event: 18 })
    );
    // The navigation was asked every tick, the look too.
    assert!(
        h.nav
            .requests
            .iter()
            .all(|r| matches!(r, NavRequest::MoveToEntity { speed, .. } if (*speed - 1.0).abs() < f64::EPSILON))
    );
    h.run(|cx| goal.stop(cx));
    assert_eq!((goal.partner, goal.love_time), (None, 0));
}

#[test]
fn breed_skips_a_panicking_partner() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = BreedGoal::new(1.0);
    let me = h.id;
    let partner = add_mob(&mut h, "cow", Vec3::new(2.5, 64.0, 0.5));
    love(&mut h, me);
    love(&mut h, partner);
    if let Some(ai) = mob_mut(&mut h, partner).ai.as_mut() {
        ai.goals.goals.push(WrappedGoal {
            priority: 1,
            goal: GoalKind::Panic(PanicGoal::new(2.0)),
            running: true,
        });
    }
    assert!(!h.run(|cx| goal.can_use(cx)));
}

#[test]
fn tempt_calms_down_and_stops_navigation() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let cow = crate::entity::types::type_id("minecraft:cow").expect("cow");
    let mut goal = TemptGoal::new(1.25, cow, false);
    goal.calm_down = 2;
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.calm_down, 0);
    assert!(!h.run(|cx| goal.can_use(cx)), "nobody holds food");
    h.run(|cx| goal.stop(cx));
    assert_eq!(goal.calm_down, 50);
    assert_eq!(h.nav.requests, [NavRequest::Stop]);
}

#[test]
fn tempt_walks_to_the_player_and_stops_close() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = TemptGoal::new(1.25, -1, false);
    add_player(
        &mut h,
        100,
        Vec3::new(5.5, 64.0, 0.5),
        plank_items::ItemId::AIR,
    );
    goal.player = Some(EntityRef::Player(100));
    h.run(|cx| goal.start(cx));
    assert_eq!(goal.player_pos, Vec3::new(5.5, 64.0, 0.5));
    h.run(|cx| goal.tick(cx));
    assert_eq!(
        h.nav.requests,
        [NavRequest::MoveToEntity {
            target: EntityRef::Player(100),
            speed: 1.25
        }]
    );
    h.world
        .set_players(vec![crate::world::PlayerFacts::standing(
            100,
            Vec3::new(2.0, 64.0, 0.5),
        )]);
    h.run(|cx| goal.tick(cx));
    assert_eq!(h.nav.requests.last(), Some(&NavRequest::Stop));
}

/// `can_continue` with the real player port (the harness runs on a no-players port, which
/// never reports a pose, so the scare branch cannot be reached through it).
fn tempt_continue(
    h: &mut Harness,
    goal: &mut TemptGoal,
    port: &mut crate::world::memory::MemoryPlayers,
) -> bool {
    let mut mob = crate::entity::mob::MobCtx {
        world: &mut h.world,
        players: port,
        id: h.id,
    };
    let mut cx = crate::entity::ai::AiCx {
        mob: &mut mob,
        nav: &mut h.nav,
        moves: &mut h.moves,
        look: &mut h.look,
        jump: &mut h.jump,
        sensing: &mut h.sensing,
    };
    goal.can_continue(&mut cx)
}

#[test]
fn tempt_scare_reacts_to_a_close_player_who_moved_or_turned() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let cow = crate::entity::types::type_id("minecraft:cow").expect("cow");
    let mut goal = TemptGoal::new(1.25, cow, true);
    let mut facts = crate::world::PlayerFacts::standing(100, Vec3::new(2.5, 64.0, 0.5));
    facts.hands[0] = item("wheat");
    let mut port = crate::world::memory::MemoryPlayers::new();
    port.add(facts);
    h.world.add_player(facts);
    goal.player = Some(EntityRef::Player(100));
    // Close, and the remembered spot is elsewhere: scared off, and the remembered
    // rotation is left alone (the scare exit comes before the rotation update).
    goal.player_pos = Vec3::new(10.5, 64.0, 0.5);
    goal.player_rot = (1.0, 2.0);
    assert!(!tempt_continue(&mut h, &mut goal, &mut port));
    assert_eq!(goal.player_rot, (1.0, 2.0));
    assert_eq!(goal.player_pos, Vec3::new(10.5, 64.0, 0.5));
    // Close, same spot, but the player turned: also scared off before any update.
    goal.player_pos = Vec3::new(2.5, 64.0, 0.5);
    goal.player_rot = (0.0, 0.0);
    port.get_mut(100).expect("player").yaw = 30.0;
    assert!(!tempt_continue(&mut h, &mut goal, &mut port));
    assert_eq!(goal.player_rot, (0.0, 0.0));
    assert_eq!(goal.player_pos, Vec3::new(2.5, 64.0, 0.5));
    // Close, same spot, same look: falls through to the use check, which finds the
    // wheat holder, and the rotation is refreshed.
    port.get_mut(100).expect("player").yaw = 0.0;
    assert!(tempt_continue(&mut h, &mut goal, &mut port));
    assert_eq!(goal.player_rot, (0.0, 0.0));
    // Six blocks or more away the spot is refreshed instead of scaring, even after a
    // jump; the use check then still finds the holder within tempt range.
    let far = Vec3::new(7.5, 64.0, 0.5);
    port.get_mut(100).expect("player").facts.feet = far;
    let mut world_facts = crate::world::PlayerFacts::standing(100, far);
    world_facts.hands[0] = item("wheat");
    h.world.set_players(vec![world_facts]);
    goal.player_rot = (30.0, 0.0);
    assert!(tempt_continue(&mut h, &mut goal, &mut port));
    assert_eq!(goal.player_pos, far);
    assert_eq!(goal.player_rot, (0.0, 0.0));
}

#[test]
fn follow_parent_rejects_an_adult_closer_than_three_blocks() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let mut goal = FollowParentGoal::new(1.25);
    add_mob(&mut h, "cow", Vec3::new(2.5, 64.0, 0.5));
    crate::entity::mob::breeding::set_age_of(
        h.world.context().entities.get_mut(me).expect("me"),
        -24000,
    );
    assert!(
        !h.run(|cx| goal.can_use(cx)),
        "two blocks away is too close"
    );
    assert_eq!(goal.parent, None);
}

#[test]
fn follow_parent_continue_needs_a_living_parent() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let mut goal = FollowParentGoal::new(1.25);
    crate::entity::mob::breeding::set_age_of(
        h.world.context().entities.get_mut(me).expect("me"),
        -24000,
    );
    assert!(!h.run(|cx| goal.can_continue(cx)), "no parent chosen");
    goal.parent = Some(9999);
    assert!(!h.run(|cx| goal.can_continue(cx)), "parent unknown");
}

#[test]
fn follow_parent_follows_the_nearest_adult_from_three_blocks() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = FollowParentGoal::new(1.25);
    let me = h.id;
    let adult = add_mob(&mut h, "cow", Vec3::new(5.5, 64.0, 0.5));
    assert!(!h.run(|cx| goal.can_use(cx)), "an adult follows nobody");
    crate::entity::mob::breeding::set_age_of(
        h.world.context().entities.get_mut(me).expect("me"),
        -24000,
    );
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.parent, Some(adult));
    h.run(|cx| goal.start(cx));
    h.run(|cx| goal.tick(cx));
    h.run(|cx| goal.tick(cx));
    h.run(|cx| goal.tick(cx));
    h.run(|cx| goal.tick(cx));
    h.run(|cx| goal.tick(cx));
    h.run(|cx| goal.tick(cx));
    // Repaths on the first tick and every 5 full ticks after.
    let moves = h
        .nav
        .requests
        .iter()
        .filter(|r| matches!(r, NavRequest::MoveToEntity { .. }))
        .count();
    assert_eq!(moves, 2);
    assert!(h.run(|cx| goal.can_continue(cx)));
    move_to(&mut h, adult, Vec3::new(2.0, 64.0, 0.5));
    assert!(!h.run(|cx| goal.can_continue(cx)), "closer than 3");
    assert!(!h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.stop(cx));
    assert_eq!(goal.parent, None);
}

/// Whether the panic goal `type_name` registers starts after `damage`, the mob burning beside
/// water so that no random position is needed.
fn registered_panic_starts(type_name: &str, damage: &str, baby: bool) -> bool {
    let mut h = Harness::new(type_name, Vec3::new(0.5, 64.0, 0.5));
    let water = plank_data::blocks::default_state("minecraft:water").expect("water");
    for pos in [BlockPos::new(-1, 63, 0), BlockPos::new(-1, 64, 0)] {
        h.world.put(pos, water);
    }
    let id = h.id;
    if baby {
        mob_mut(&mut h, id).mob.ageable.as_mut().unwrap().age = -100;
    }
    let mut goal = mob_mut(&mut h, id)
        .ai
        .as_ref()
        .unwrap()
        .goals
        .goals
        .iter()
        .find(|wrapped| wrapped.goal.java_name().ends_with("PanicGoal"))
        .map(|wrapped| wrapped.goal.clone())
        .expect("a panic goal");
    hurt_by(&mut h, damage);
    h.mob(|mob| mob.base_mut().remaining_fire_ticks = 40);
    h.run(|cx| goal.can_use(cx))
}

/// Each mob names the damage it flees from: every panic cause, or only the environmental ones.
#[test]
fn a_hit_starts_the_panic_only_of_the_mobs_that_flee_from_it() {
    for (type_name, baby, flees_from_a_hit) in [
        ("minecraft:cow", false, true),
        ("minecraft:wolf", false, false),
        ("minecraft:panda", false, false),
        ("minecraft:polar_bear", false, false),
        ("minecraft:polar_bear", true, true),
    ] {
        for hit in [
            "minecraft:mob_attack",
            "minecraft:player_attack",
            "minecraft:arrow",
        ] {
            assert_eq!(
                registered_panic_starts(type_name, hit, baby),
                flees_from_a_hit,
                "{type_name} baby={baby} after {hit}"
            );
        }
        assert!(
            registered_panic_starts(type_name, "minecraft:on_fire", baby),
            "{type_name} baby={baby} flees from fire"
        );
    }
}
