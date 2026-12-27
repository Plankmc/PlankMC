//! `TargetGoal`'s rules, `HurtByTargetGoal` and `NearestAttackableTargetGoal`.

use std::sync::Arc;

use plank_items::ItemId;
use plank_types::Vec3;

use super::gl_test_support::*;
use super::*;
use crate::entity::ai::test_support::Harness;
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

/// The harness mob was just hit by `attacker`.
fn hit_by(h: &mut Harness, attacker: EntityRef) {
    let me = h.id;
    let state = &mut mob_mut(h, me).mob;
    state.last_hurt_by_mob = Some((attacker, 5));
    state.last_hurt_by_mob_stamp = 5;
}

/// Gives the tamed wolf `id` the player `owner` as its owner.
fn own_wolf(h: &mut Harness, id: i32, owner: i32) {
    let crate::entity::mob::species::Species::Wolf(wolf) = &mut mob_mut(h, id).species else {
        panic!("{id} is not a wolf");
    };
    wolf.tame.set_owner(Some(u128::from(owner.cast_unsigned())));
    wolf.tame.tame = true;
}

/// `IronGolem.canAttack` in the shared rules: a golem built by a player takes no player who
/// hits it as its target, a village's golem does.
#[test]
fn a_built_golem_does_not_strike_back_at_a_player() {
    let mut h = harness("iron_golem", Vec3::new(0.5, 64.0, 0.5));
    add_player(&mut h, 100, Vec3::new(2.5, 64.0, 0.5), ItemId::AIR);
    let player = EntityRef::Player(100);
    hit_by(&mut h, player);
    let mut goal = HurtByTargetGoal::new(Vec::new());
    assert!(h.run(|cx| goal.can_use(cx)), "a village's golem");
    h.run(|cx| goal.start(cx));
    assert_eq!(h.mob(|mob| mob.target()), Some(player));

    // Built by a player now: neither a new target nor the held one stays.
    h.mob(|mob| crate::entity::mob::kinds::iron_golem::set_player_created(mob, true));
    assert_eq!(h.mob(|mob| mob.target()), None, "getTarget asks the rule");
    assert!(!h.run(|cx| goal.can_continue(cx)));
    let mut goal = HurtByTargetGoal::new(Vec::new());
    assert!(!h.run(|cx| goal.can_use(cx)), "a built golem");
    set_target(&mut h, None);
    h.mob(|mob| mob.set_target(Some(player), TargetReason::Unknown));
    let me = h.id;
    assert_eq!(mob(&h, me).mob.target, None, "setTarget refuses it");
}

/// The golem's hostile search takes a zombie farther away than a creeper: never a creeper.
#[test]
fn a_golem_leaves_creepers_alone() {
    let mut h = harness("iron_golem", Vec3::new(0.5, 64.0, 0.5));
    let creeper = add_mob(&mut h, "creeper", Vec3::new(3.5, 64.0, 0.5));
    let mut goal =
        NearestAttackableTargetGoal::new(EntityClass::Mob, 0, false, false, TargetSelector::Enemy);
    assert!(!h.run(|cx| goal.can_use(cx)), "only a creeper");
    let zombie = add_mob(&mut h, "zombie", Vec3::new(7.5, 64.0, 0.5));
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.target, Some(EntityRef::Stored(zombie)));
    hit_by(&mut h, EntityRef::Stored(creeper));
    let mut goal = HurtByTargetGoal::new(Vec::new());
    assert!(!h.run(|cx| goal.can_use(cx)), "hurt by a creeper");
}

/// `TamableAnimal.canAttack` in the shared rules: a wolf hit by its owner does not turn on
/// them; hit by another player it does, and calls the wolves of its owner only.
#[test]
fn a_tamed_wolf_does_not_turn_on_its_owner() {
    let mut h = harness("wolf", Vec3::new(0.5, 64.0, 0.5));
    let me = h.id;
    add_player(&mut h, 100, Vec3::new(2.5, 64.0, 0.5), ItemId::AIR);
    add_player(&mut h, 101, Vec3::new(3.5, 64.0, 0.5), ItemId::AIR);
    own_wolf(&mut h, me, 100);
    hit_by(&mut h, EntityRef::Player(100));
    let mut goal = HurtByTargetGoal::new(Vec::new()).alert_others(Vec::new());
    assert!(!h.run(|cx| goal.can_use(cx)), "its owner");

    let fellow = add_mob(&mut h, "wolf", Vec3::new(1.5, 64.0, 2.5));
    own_wolf(&mut h, fellow, 100);
    let theirs = add_mob(&mut h, "wolf", Vec3::new(1.5, 64.0, 4.5));
    own_wolf(&mut h, theirs, 101);
    let wild = add_mob(&mut h, "wolf", Vec3::new(1.5, 64.0, 6.5));
    hit_by(&mut h, EntityRef::Player(101));
    assert!(h.run(|cx| goal.can_use(cx)), "another player");
    h.run(|cx| goal.start(cx));
    let hunted = Some(EntityRef::Player(101));
    assert_eq!(mob(&h, me).mob.target, hunted);
    assert_eq!(mob(&h, fellow).mob.target, hunted, "the same owner's");
    assert_eq!(mob(&h, theirs).mob.target, None, "the other player's");
    assert_eq!(mob(&h, wild).mob.target, None, "a wild one");
}

/// A tamed nautilus spares its owner too.
#[test]
fn a_tamed_nautilus_spares_its_owner() {
    for kind in ["nautilus", "zombie_nautilus"] {
        let mut h = harness(kind, Vec3::new(0.5, 64.0, 0.5));
        let me = h.id;
        add_player(&mut h, 100, Vec3::new(2.5, 64.0, 0.5), ItemId::AIR);
        let facts = h
            .mob(|mob| mob.living(EntityRef::Player(100)))
            .expect("facts");
        let conditions = TargetingConditions::combat();
        assert!(h.run(|cx| conditions.test(cx.mob, None, &facts)), "{kind}");
        let base = mob_mut(&mut h, me)
            .species
            .nautilus_base_mut()
            .expect("nautilus");
        base.tame.set_owner(Some(100));
        base.tame.tame = true;
        assert!(!h.run(|cx| conditions.test(cx.mob, None, &facts)), "{kind}");
    }
}

/// `Breeze.canAttack` in the sensors' rule: another mob nearer than the player is not the
/// nearest attackable.
#[test]
fn a_breeze_is_not_kept_busy_by_other_mobs() {
    let mut h = harness("breeze", Vec3::new(0.5, 64.0, 0.5));
    let other = add_mob(&mut h, "breeze", Vec3::new(2.5, 64.0, 0.5));
    add_player(&mut h, 100, Vec3::new(5.5, 64.0, 0.5), ItemId::AIR);
    let mut attackable = |entity: EntityRef| {
        let facts = h.mob(|mob| mob.living(entity)).expect("facts");
        h.run(|cx| {
            crate::entity::ai::brain::sensors::players::is_entity_attackable(
                cx.mob, cx.sensing, None, &facts,
            )
        })
    };
    assert!(!attackable(EntityRef::Stored(other)));
    assert!(attackable(EntityRef::Player(100)));
}

/// `AbstractIllager.canAttack` in the shared rules: the adult villager behind a baby.
#[test]
fn illagers_spare_baby_villagers() {
    for kind in ["vindicator", "pillager", "evoker", "illusioner"] {
        let mut h = harness(kind, Vec3::new(0.5, 64.0, 0.5));
        let baby = add_mob(&mut h, "villager", Vec3::new(3.5, 64.0, 0.5));
        if let Some(entity) = h.world.context().entities.get_mut(baby) {
            crate::entity::mob::breeding::set_age_of(entity, -24_000);
        }
        let mut goal = NearestAttackableTargetGoal::new(
            EntityClass::AbstractVillager,
            0,
            false,
            false,
            TargetSelector::None,
        );
        assert!(!h.run(|cx| goal.can_use(cx)), "{kind}: only a baby");
        let adult = add_mob(&mut h, "villager", Vec3::new(6.5, 64.0, 0.5));
        assert!(h.run(|cx| goal.can_use(cx)), "{kind}");
        assert_eq!(goal.target, Some(EntityRef::Stored(adult)), "{kind}");
    }
}

/// The wither searches no undead, but strikes back at one: the exception is the search's
/// selector, not `canAttack`.
#[test]
fn a_wither_strikes_back_at_the_undead() {
    let mut h = harness("wither", Vec3::new(0.5, 64.0, 0.5));
    let skeleton = add_mob(&mut h, "skeleton", Vec3::new(3.5, 64.0, 0.5));
    let mut search = NearestAttackableTargetGoal::new(
        EntityClass::Living,
        0,
        false,
        false,
        TargetSelector::NotWitherFriends,
    );
    assert!(!h.run(|cx| search.can_use(cx)));
    hit_by(&mut h, EntityRef::Stored(skeleton));
    let mut goal = HurtByTargetGoal::new(Vec::new());
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    assert_eq!(h.mob(|mob| mob.target()), Some(EntityRef::Stored(skeleton)));
}

/// `NearestAttackableTargetGoal` of `LivingEntity`: the nearest of all living entities, the
/// players among them, but no creative one.
#[test]
fn a_wither_searches_players_too() {
    let mut h = harness("wither", Vec3::new(0.5, 64.0, 0.5));
    let mut creative = crate::world::PlayerFacts::standing(100, Vec3::new(3.5, 64.0, 0.5));
    creative.game_mode = plank_types::GameMode::Creative;
    h.world.add_player(creative);
    add_player(&mut h, 101, Vec3::new(8.5, 64.0, 0.5), ItemId::AIR);
    add_mob(&mut h, "pig", Vec3::new(14.5, 64.0, 0.5));
    let search = || {
        NearestAttackableTargetGoal::new(
            EntityClass::Living,
            0,
            false,
            false,
            TargetSelector::NotWitherFriends,
        )
    };
    let mut goal = search();
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.target, Some(EntityRef::Player(101)));
    let near = add_mob(&mut h, "pig", Vec3::new(5.5, 64.0, 0.5));
    let mut goal = search();
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.target, Some(EntityRef::Stored(near)));
}
