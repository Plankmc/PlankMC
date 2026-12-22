//! `TargetGoal`'s rules, `HurtByTargetGoal` and `NearestAttackableTargetGoal`.

use std::sync::Arc;

use plank_items::ItemId;
use plank_types::Vec3;

use super::gl_test_support::*;
use super::*;
use crate::hooks::HookId;
use crate::hooks::recording::{Call, RecordingHooks};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

fn type_id(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).expect("type")
}

/// A seed whose first `nextInt(5)` is 0.
fn lucky() -> i64 {
    (0..1000)
        .find(|seed| JavaRandom::new(*seed).next_int(5) == 0)
        .expect("seed")
}

#[test]
fn classes_match_their_types() {
    assert!(EntityClass::Zombie.matches(type_id("husk")));
    assert!(EntityClass::Zombie.matches(type_id("zombified_piglin")));
    assert!(!EntityClass::Zombie.matches(type_id("skeleton")));
    assert!(EntityClass::AbstractVillager.matches(type_id("wandering_trader")));
    assert_eq!(
        EntityClass::of_type(type_id("husk")),
        EntityClass::Exact(type_id("husk"))
    );
    assert_eq!(EntityClass::of_type(type_id("zombie")), EntityClass::Zombie);
}

#[test]
fn nearest_attackable_draws_first_then_takes_the_nearest_villager() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = NearestAttackableTargetGoal::simple(EntityClass::AbstractVillager, false);
    assert_eq!(goal.random_interval, 5);
    let far = add_mob(&mut h, "villager", Vec3::new(10.5, 64.0, 0.5));
    let near = add_mob(&mut h, "villager", Vec3::new(5.5, 64.0, 0.5));
    let _ = far;
    let unlucky = (0..1000)
        .find(|seed| JavaRandom::new(*seed).next_int(5) != 0)
        .expect("seed");
    seed_e(&mut h, unlucky);
    assert!(!h.run(|cx| goal.can_use(cx)));
    seed_e(&mut h, lucky());
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.target, Some(EntityRef::Stored(near)));
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    h.run(|cx| goal.start(cx));
    assert_eq!(h.mob(|mob| mob.target()), Some(EntityRef::Stored(near)));
    assert!(matches!(
        hooks.calls_of(HookId::EntityTarget).as_slice(),
        [Call::EntityTarget(_, event)] if event.reason == TargetReason::ClosestEntity
    ));
    // Keeps it while in range; forgets it on stop.
    assert!(h.run(|cx| goal.can_continue(cx)));
    h.run(|cx| goal.stop(cx));
    assert_eq!(h.mob(|mob| mob.target()), None);
}

#[test]
fn nearest_player_skips_creative_players() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = NearestAttackableTargetGoal::simple(EntityClass::Player, true);
    let mut creative = crate::world::PlayerFacts::standing(100, Vec3::new(2.5, 64.0, 0.5));
    creative.game_mode = plank_types::GameMode::Creative;
    h.world.add_player(creative);
    add_player(&mut h, 101, Vec3::new(6.5, 64.0, 0.5), ItemId::AIR);
    seed_e(&mut h, lucky());
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.target, Some(EntityRef::Player(101)));
    h.run(|cx| goal.start(cx));
    assert_eq!(h.mob(|mob| mob.target()), Some(EntityRef::Player(101)));
}

#[test]
fn unseen_targets_are_forgotten_after_thirty_full_ticks() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let villager = add_mob(&mut h, "villager", Vec3::new(5.5, 64.0, 0.5));
    let target = EntityRef::Stored(villager);
    set_target(&mut h, Some(target));
    let mut base = TargetBase::new(true, false);
    // A wall blocks the sight.
    let stone = plank_data::blocks::default_state("minecraft:stone").expect("stone");
    for y in 63..68 {
        h.world.put(plank_types::BlockPos::new(3, y, 0), stone);
    }
    for tick in 1..=30 {
        h.sensing.clear();
        assert!(h.run(|cx| base.can_continue(cx)), "tick {tick}");
    }
    h.sensing.clear();
    assert!(!h.run(|cx| base.can_continue(cx)));
}

#[test]
fn targets_out_of_follow_range_are_dropped() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let villager = add_mob(&mut h, "villager", Vec3::new(40.5, 64.0, 0.5));
    set_target(&mut h, Some(EntityRef::Stored(villager)));
    let mut base = TargetBase::new(false, false);
    assert!(
        !h.run(|cx| base.can_continue(cx)),
        "35 blocks of follow range"
    );
}

#[test]
fn must_reach_caches_a_path_test_with_one_draw() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let villager = add_mob(&mut h, "villager", Vec3::new(5.5, 64.0, 0.5));
    let facts = h
        .mob(|mob| mob.living(EntityRef::Stored(villager)))
        .expect("facts");
    let mut base = TargetBase::new(false, true);
    let conditions = TargetingConditions::combat();
    seed_e(&mut h, 3);
    assert!(
        !h.run(|cx| base.can_attack(cx, &facts, &conditions)),
        "no path"
    );
    assert_eq!(base.reach_cache, 2);
    let drawn = JavaRandom::new(3).next_int(5);
    assert_eq!(base.reach_cache_time, reduced_tick_delay(10 + drawn));
    // The cache answers without a new search until it runs out.
    let searches = h.nav.requests.len();
    assert!(!h.run(|cx| base.can_attack(cx, &facts, &conditions)));
    assert_eq!(h.nav.requests.len(), searches);
}

#[test]
fn can_attack_rejects_on_conditions_before_touching_the_reach_cache() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let villager = add_mob(&mut h, "villager", Vec3::new(5.5, 64.0, 0.5));
    let facts = h
        .mob(|mob| mob.living(EntityRef::Stored(villager)))
        .expect("facts");
    let mut base = TargetBase::new(false, true);
    base.reach_cache = 1;
    base.reach_cache_time = 7;
    // A range the villager is outside: the condition test rejects first, so the reach
    // cache (its countdown included) is untouched and no path search happens.
    let conditions = TargetingConditions::combat().range(1.0);
    let searches = h.nav.requests.len();
    assert!(!h.run(|cx| base.can_attack(cx, &facts, &conditions)));
    assert_eq!(base.reach_cache, 1);
    assert_eq!(base.reach_cache_time, 7);
    assert_eq!(h.nav.requests.len(), searches);
    // With conditions the villager passes, the countdown ticks down by one and the
    // cached success answers without a new search.
    let conditions = TargetingConditions::combat().range(35.0);
    assert!(h.run(|cx| base.can_attack(cx, &facts, &conditions)));
    assert_eq!(base.reach_cache_time, 6);
    assert_eq!(h.nav.requests.len(), searches);
}

#[test]
fn hurt_by_targets_the_attacker_once_per_hit_and_alerts_the_same_class() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    let attacker = add_mob(&mut h, "skeleton", Vec3::new(3.5, 64.0, 0.5));
    let friend = add_mob(&mut h, "husk", Vec3::new(-3.5, 64.0, 0.5));
    let piglin = add_mob(&mut h, "zombified_piglin", Vec3::new(-4.5, 64.0, 0.5));
    let mut goal =
        HurtByTargetGoal::new(Vec::new()).alert_others(vec![type_id("zombified_piglin")]);
    assert!(!h.run(|cx| goal.can_use(cx)), "never hurt");
    {
        let state = &mut mob_mut(&mut h, me).mob;
        state.last_hurt_by_mob = Some((EntityRef::Stored(attacker), 5));
        state.last_hurt_by_mob_stamp = 5;
    }
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    assert_eq!(h.mob(|mob| mob.target()), Some(EntityRef::Stored(attacker)));
    assert_eq!(goal.base.unseen_memory_ticks, 300);
    assert_eq!(goal.timestamp, 5);
    assert_eq!(
        mob(&h, friend).mob.target,
        Some(EntityRef::Stored(attacker))
    );
    assert_eq!(mob(&h, piglin).mob.target, None, "an excepted type");
    assert!(!h.run(|cx| goal.can_use(cx)), "the same hit");
}

#[test]
fn hurt_by_ignores_players_under_universal_anger() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    add_player(&mut h, 100, Vec3::new(2.5, 64.0, 0.5), ItemId::AIR);
    {
        let state = &mut mob_mut(&mut h, me).mob;
        state.last_hurt_by_mob = Some((EntityRef::Player(100), 5));
        state.last_hurt_by_mob_stamp = 5;
    }
    let mut goal = HurtByTargetGoal::new(Vec::new());
    assert!(h.run(|cx| goal.can_use(cx)));
    h.world.context().rules.universal_anger = true;
    assert!(!h.run(|cx| goal.can_use(cx)));
}

/// V1: `Turtle.BABY_ON_LAND_SELECTOR`: a baby turtle is a target on land, not in water, and an
/// adult is never one; the stored turtle's facts carry its water state.
#[test]
fn turtle_baby_on_land_needs_a_baby_not_in_water() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let turtle = h
        .world
        .add_mob("minecraft:turtle", Vec3::new(5.5, 64.0, 0.5));
    h.world
        .context()
        .entities
        .get_mut(turtle)
        .map(crate::entity::mob::kinds::turtle::set_baby);
    let mut goal = NearestAttackableTargetGoal::new(
        EntityClass::Turtle,
        10,
        false,
        false,
        TargetSelector::TurtleBabyOnLand,
    );
    seed_e(&mut h, lucky());
    assert!(h.run(|cx| goal.can_use(cx)), "a baby on land");
    assert_eq!(goal.target, Some(EntityRef::Stored(turtle)));

    h.world
        .context()
        .entities
        .get_mut(turtle)
        .unwrap()
        .base
        .physics
        .in_water = true;
    goal.target = None;
    seed_e(&mut h, lucky());
    assert!(!h.run(|cx| goal.can_use(cx)), "a baby in water");
    let facts = h
        .world
        .context_ref()
        .entities
        .get(turtle)
        .and_then(crate::entity::mob::mob_facts)
        .unwrap();
    assert!(facts.baby && facts.in_water);

    if let Some(entity) = h.world.context().entities.get_mut(turtle) {
        crate::entity::mob::breeding::set_age_of(entity, 0);
    }
    h.world
        .context()
        .entities
        .get_mut(turtle)
        .unwrap()
        .base
        .physics
        .in_water = false;
    goal.target = None;
    seed_e(&mut h, lucky());
    assert!(!h.run(|cx| goal.can_use(cx)), "an adult on land");
}
