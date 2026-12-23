//! The movement goals, and the oracle's `canUse` lines (`U`) of the reference goal mobs.

use std::fmt::Write as _;

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::NavRequest;
use crate::entity::ai::goal::animal::{BreedGoal, FollowParentGoal, PanicGoal, TemptGoal};
use crate::entity::ai::goal::block::RemoveBlockGoal;
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind, SpearUseGoal};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::target::gl_test_support::*;
use crate::entity::ai::goal::target::{
    HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector,
};
use crate::entity::ai::goal::{GoalKind, LOOK, TARGET};
use crate::entity::ai::path::fixture::{load_digests, sha16};
use crate::entity::mob::kinds::fox::goals::FoxStrollThroughVillageGoal;
use crate::util::java_random::JavaRandom;
use crate::village::poi::PoiKind;

/// The world position of the fixture cell `(x, y, z)`, standing in its centre.
fn at(x: i32, y: i32, z: i32) -> Vec3 {
    Vec3::new(
        f64::from(64 + x) + 0.5,
        f64::from(64 + y),
        f64::from(64 + z) + 0.5,
    )
}

fn type_id(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).expect("type")
}

/// A goal list: `(priority, goal)` in insertion order.
type Goals = Vec<(i32, GoalKind)>;

/// The goals and target goals vanilla registers for the goal mobs, in insertion order.
#[allow(clippy::too_many_lines, reason = "one table per reference mob")]
fn reference_goals(name: &str) -> (Goals, Goals) {
    use EntityClass as C;
    let stroll = || GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0));
    let look_around = || GoalKind::RandomLookAround(RandomLookAroundGoal::default());
    match name {
        "zombie" | "husk" => (
            vec![
                (
                    4,
                    GoalKind::RemoveBlock(RemoveBlockGoal::zombie_turtle_egg(1.0, 3)),
                ),
                (
                    8,
                    GoalKind::LookAtPlayer(LookAtPlayerGoal::new(C::Player, 8.0)),
                ),
                (8, look_around()),
                (
                    2,
                    GoalKind::SpearUse(SpearUseGoal::new(1.0, 1.0, 10.0, 2.0)),
                ),
                (
                    3,
                    GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Zombie, 1.0, false)),
                ),
                (
                    6,
                    GoalKind::MoveThroughVillage(MoveThroughVillageGoal::new(1.0, true, 4)),
                ),
                (7, stroll()),
            ],
            vec![
                (
                    1,
                    GoalKind::HurtByTarget(
                        HurtByTargetGoal::new(Vec::new())
                            .alert_others(vec![type_id("zombified_piglin")]),
                    ),
                ),
                (
                    2,
                    GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
                        C::Player,
                        true,
                    )),
                ),
                (
                    3,
                    GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
                        C::AbstractVillager,
                        false,
                    )),
                ),
                (
                    3,
                    GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
                        C::IronGolem,
                        true,
                    )),
                ),
                (
                    5,
                    GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
                        C::Turtle,
                        10,
                        true,
                        false,
                        TargetSelector::TurtleBabyOnLand,
                    )),
                ),
            ],
        ),
        "skeleton" => (
            vec![
                (2, GoalKind::RestrictSun(RestrictSunGoal::default())),
                (3, GoalKind::FleeSun(FleeSunGoal::new(1.0))),
                (
                    3,
                    GoalKind::AvoidEntity(AvoidEntityGoal::new(C::Wolf, 6.0, 1.0, 1.2)),
                ),
                (5, stroll()),
                (
                    6,
                    GoalKind::LookAtPlayer(LookAtPlayerGoal::new(C::Player, 8.0)),
                ),
                (6, look_around()),
                (
                    4,
                    GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Skeleton, 1.2, false)),
                ),
            ],
            vec![
                (1, GoalKind::HurtByTarget(HurtByTargetGoal::new(Vec::new()))),
                (
                    2,
                    GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
                        C::Player,
                        true,
                    )),
                ),
                (
                    3,
                    GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
                        C::IronGolem,
                        true,
                    )),
                ),
                (
                    3,
                    GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
                        C::Turtle,
                        10,
                        true,
                        false,
                        TargetSelector::TurtleBabyOnLand,
                    )),
                ),
            ],
        ),
        "cow" | "chicken" => {
            let cow = name == "cow";
            let (panic, tempt, follow) = if cow {
                (2.0, 1.25, 1.25)
            } else {
                (1.4, 1.0, 1.1)
            };
            (
                vec![
                    (0, GoalKind::Float(FloatGoal::default())),
                    (1, GoalKind::Panic(PanicGoal::new(panic))),
                    (2, GoalKind::Breed(BreedGoal::new(1.0))),
                    (
                        3,
                        GoalKind::Tempt(TemptGoal::new(tempt, type_id(name), false)),
                    ),
                    (4, GoalKind::FollowParent(FollowParentGoal::new(follow))),
                    (5, stroll()),
                    (
                        6,
                        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(C::Player, 6.0)),
                    ),
                    (7, look_around()),
                ],
                Vec::new(),
            )
        }
        _ => (Vec::new(), Vec::new()),
    }
}

/// `EnumSet<Goal.Flag>.toString()`.
fn flag_names(flags: super::Flags) -> String {
    let names: Vec<&str> = ["MOVE", "LOOK", "JUMP", "TARGET"]
        .iter()
        .enumerate()
        .filter(|(bit, _)| flags & (1 << bit) != 0)
        .map(|(_, name)| *name)
        .collect();
    format!("[{}]", names.join(", "))
}

/// The `U` lines of a `case canuse` of `walk_flat_open`: each goal's `canUse` from a freshly
/// seeded `E`, then the next `nextInt()`.
fn canuse_lines(name: &str, idx: usize, start: (i32, i32, i32), seed: i64, dummy: bool) -> String {
    let mut h = harness(name, at(start.0, start.1, start.2));
    if dummy {
        let villager = add_mob(&mut h, "villager", at(8, 0, 3));
        mob_mut(&mut h, villager).mob.no_ai = true;
        set_target(&mut h, Some(crate::entity::EntityRef::Stored(villager)));
    }
    let (goals, targets) = reference_goals(name);
    let mut out = String::new();
    for (label, list) in [("goal", goals), ("target", targets)] {
        for (priority, mut goal) in list {
            seed_e(&mut h, seed);
            let used = h.run(|cx| goal.can_use(cx));
            let next = next_e(&mut h);
            let _ = writeln!(
                out,
                "U walk_flat_open {name} {idx} {label} p={priority} {} flags={} canUse={used} next={next:x}",
                goal.java_name(),
                flag_names(goal.flags()),
            );
        }
    }
    out.trim_end().to_owned()
}

/// D18: the five goal mobs' `canUse` lines hash to the oracle's (`canuse.digest`).
#[test]
fn canuse_lines_match_the_oracle() {
    let digests = load_digests(include_str!("../testdata/canuse.digest"));
    let cases = [
        ("zombie", 7, (3, 0, 3), 21, true),
        ("skeleton", 8, (3, 0, 3), 22, false),
        ("cow", 9, (10, 0, 10), 23, false),
        ("chicken", 10, (10, 0, 10), 24, false),
        ("husk", 12, (3, 0, 3), 26, true),
    ];
    let mut bad = Vec::new();
    for (name, idx, start, seed, dummy) in cases {
        let text = canuse_lines(name, idx, start, seed, dummy);
        let key = format!("walk_flat_open:{name}:{idx}");
        if digests.get(&key) != Some(&sha16(&text)) {
            bad.push(format!("{key}:\n{text}"));
        }
    }
    assert!(bad.is_empty(), "canUse lines differ:\n{}", bad.join("\n"));
}

/// The flags, every-tick answers and trace names of the library (A5).
#[test]
#[allow(clippy::too_many_lines, reason = "one row per goal")]
fn flags_and_every_tick_follow_the_catalogue() {
    use crate::entity::ai::goal::combat::RangedBowAttackGoal;
    use crate::entity::ai::goal::door::BreakDoorGoal;
    let table: Vec<(GoalKind, super::Flags, bool, &str)> = vec![
        (
            GoalKind::Float(FloatGoal::default()),
            JUMP,
            true,
            "FloatGoal",
        ),
        (
            GoalKind::Panic(PanicGoal::new(2.0)),
            MOVE,
            false,
            "PanicGoal",
        ),
        (
            GoalKind::Breed(BreedGoal::new(1.0)),
            MOVE | LOOK,
            false,
            "BreedGoal",
        ),
        (
            GoalKind::Tempt(TemptGoal::default()),
            MOVE | LOOK,
            false,
            "TemptGoal",
        ),
        (
            GoalKind::FollowParent(FollowParentGoal::new(1.0)),
            0,
            false,
            "FollowParentGoal",
        ),
        (
            GoalKind::RandomStroll(RandomStrollGoal::new(1.0)),
            MOVE,
            false,
            "RandomStrollGoal",
        ),
        (
            GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0)),
            MOVE,
            false,
            "WaterAvoidingRandomStrollGoal",
        ),
        (
            GoalKind::LookAtPlayer(LookAtPlayerGoal::default()),
            LOOK,
            false,
            "LookAtPlayerGoal",
        ),
        (
            GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
            MOVE | LOOK,
            true,
            "RandomLookAroundGoal",
        ),
        (
            GoalKind::RestrictSun(RestrictSunGoal::default()),
            0,
            false,
            "RestrictSunGoal",
        ),
        (
            GoalKind::FleeSun(FleeSunGoal::new(1.0)),
            MOVE,
            false,
            "FleeSunGoal",
        ),
        (
            GoalKind::AvoidEntity(AvoidEntityGoal::default()),
            MOVE,
            false,
            "AvoidEntityGoal",
        ),
        (
            GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Plain, 1.0, true)),
            MOVE | LOOK,
            true,
            "MeleeAttackGoal",
        ),
        (
            GoalKind::RangedBowAttack(RangedBowAttackGoal::default()),
            MOVE | LOOK,
            true,
            "RangedBowAttackGoal",
        ),
        (
            GoalKind::SpearUse(SpearUseGoal::default()),
            MOVE | LOOK,
            false,
            "SpearUseGoal",
        ),
        (
            GoalKind::MoveThroughVillage(MoveThroughVillageGoal::default()),
            MOVE,
            false,
            "MoveThroughVillageGoal",
        ),
        (
            GoalKind::BreakDoor(BreakDoorGoal::default()),
            0,
            true,
            "BreakDoorGoal",
        ),
        (
            GoalKind::RemoveBlock(RemoveBlockGoal::default()),
            MOVE | JUMP,
            true,
            "ZombieAttackTurtleEggGoal",
        ),
        (
            GoalKind::HurtByTarget(HurtByTargetGoal::default()),
            TARGET,
            false,
            "HurtByTargetGoal",
        ),
        (
            GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::default()),
            TARGET,
            false,
            "NearestAttackableTargetGoal",
        ),
    ];
    for (goal, flags, every_tick, name) in table {
        assert_eq!(goal.flags(), flags, "{name} flags");
        assert_eq!(
            goal.requires_update_every_tick(),
            every_tick,
            "{name} every tick"
        );
        assert_eq!(goal.java_name(), name);
        assert!(goal.is_interruptable(), "{name} interruptable");
    }
}

fn water() -> u16 {
    plank_data::blocks::default_state("minecraft:water").expect("water")
}

#[test]
fn float_needs_deep_water_and_jumps_on_eight_tenths() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = FloatGoal::new(&mut h.nav);
    assert!(h.nav.float, "the navigation can float");
    assert!(!h.run(|cx| goal.can_use(cx)));
    h.world.put(BlockPos::new(0, 64, 0), water());
    assert!(
        h.run(|cx| goal.can_use(cx)),
        "a source block is deeper than 0.4"
    );
    // The jump: one float per tick, jumping under 0.8.
    for seed in 0..20 {
        seed_e(&mut h, seed);
        let mut reference = crate::util::java_random::JavaRandom::new(seed);
        let jumps = reference.next_float() < 0.8;
        h.run(|cx| goal.tick(cx));
        assert_eq!(h.jump.step(), jumps, "seed {seed}");
        assert_eq!(next_e(&mut h), reference.next_int_unbounded());
    }
}

#[test]
fn float_in_lava() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = FloatGoal::default();
    let lava = plank_data::blocks::default_state("minecraft:lava").expect("lava");
    h.world.put(BlockPos::new(0, 64, 0), lava);
    assert!(h.run(|cx| goal.can_use(cx)));
}

#[test]
fn stroll_idles_without_drawing_after_a_hundred_idle_ticks() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = RandomStrollGoal::new(1.0);
    let id = h.id;
    mob_mut(&mut h, id).mob.body.no_action_time = 100;
    seed_e(&mut h, 5);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(next_e(&mut h), expected(5, |_| {}));
    // Forced: no idle checks, straight to the position search (ten refused candidates: the
    // recording navigator reports no stable destination).
    goal.trigger();
    seed_e(&mut h, 5);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert!(goal.force_trigger, "kept until a position is found");
    assert_eq!(next_e(&mut h), expected(5, |r| ten_directions(r, 10, 7)));
}

/// The draws of a random position search whose ten candidates are all refused: one
/// `generateRandomDirection(h, v)` each (no home, so no pull towards it).
fn ten_directions(r: &mut crate::util::java_random::JavaRandom, h: i32, v: i32) {
    for _ in 0..10 {
        r.next_int(2 * h + 1);
        r.next_int(2 * v + 1);
        r.next_int(2 * h + 1);
    }
}

#[test]
fn stroll_draws_its_interval_then_the_land_probability() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = RandomStrollGoal::water_avoiding(1.0);
    // A seed whose first `nextInt(60)` is 0 reaches the position draw.
    let seed = (0..10_000)
        .find(|seed| crate::util::java_random::JavaRandom::new(*seed).next_int(60) == 0)
        .expect("seed");
    seed_e(&mut h, seed);
    assert!(
        !h.run(|cx| goal.can_use(cx)),
        "the recording navigator has no stable destination"
    );
    // `LandRandomPos(10, 7)` (or the default one below the probability) draws the same ten
    // directions.
    assert_eq!(
        next_e(&mut h),
        expected(seed, |r| {
            r.next_int(60);
            r.next_float();
            ten_directions(r, 10, 7);
        })
    );
    // Any other seed stops after the interval draw.
    seed_e(&mut h, seed + 1);
    if crate::util::java_random::JavaRandom::new(seed + 1).next_int(60) != 0 {
        h.run(|cx| goal.can_use(cx));
        assert_eq!(
            next_e(&mut h),
            expected(seed + 1, |r| {
                r.next_int(60);
            })
        );
    }
}

#[test]
fn stroll_starts_continues_and_stops_on_the_navigation() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = RandomStrollGoal::new(1.25);
    goal.wanted = Vec3::new(3.0, 64.0, 4.0);
    h.nav = crate::entity::ai::RecordingNavigator::accepting();
    h.run(|cx| goal.start(cx));
    assert_eq!(
        h.nav.requests,
        [NavRequest::MoveToPos {
            x: 3.0,
            y: 64.0,
            z: 4.0,
            speed: 1.25
        }]
    );
    assert!(h.run(|cx| goal.can_continue(cx)));
    h.run(|cx| goal.stop(cx));
    assert_eq!(h.nav.requests.last(), Some(&NavRequest::Stop));
    assert!(!h.run(|cx| goal.can_continue(cx)));
}

#[test]
fn restrict_sun_toggles_sun_avoidance_by_day() {
    let mut h = harness("skeleton", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = RestrictSunGoal::default();
    assert!(!h.run(|cx| goal.can_use(cx)), "night");
    day(&mut h);
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    assert!(h.nav.avoid_sun);
    h.run(|cx| goal.stop(cx));
    assert!(!h.nav.avoid_sun);
    // A helmet, or another navigation, keeps it off.
    let id = h.id;
    mob_mut(&mut h, id).mob.equipment.set(
        plank_items::components::equippable::EquipmentSlot::Head,
        plank_items::ItemStack::of(item("iron_helmet"), 1),
    );
    assert!(!h.run(|cx| goal.can_use(cx)));
    mob_mut(&mut h, id).mob.equipment = crate::entity::mob::equipment::Equipment::default();
    h.nav.ground = false;
    assert!(!h.run(|cx| goal.can_use(cx)));
}

#[test]
fn flee_sun_searches_ten_shelters_while_burning() {
    let mut h = harness("skeleton", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = FleeSunGoal::new(1.0);
    day(&mut h);
    assert!(!h.run(|cx| goal.can_use(cx)), "not burning");
    h.mob(|mob| mob.base_mut().remaining_fire_ticks = 100);
    seed_e(&mut h, 3);
    // An empty level is open sky everywhere: ten tries, three draws each, no shelter.
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(
        next_e(&mut h),
        expected(3, |r| {
            for _ in 0..10 {
                r.next_int(20);
                r.next_int(6);
                r.next_int(20);
            }
        })
    );
    // A target stops it before any draw.
    let other = add_mob(&mut h, "cow", Vec3::new(3.5, 64.0, 0.5));
    set_target(&mut h, Some(crate::entity::EntityRef::Stored(other)));
    seed_e(&mut h, 3);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(next_e(&mut h), expected(3, |_| {}));
}

#[test]
fn flee_sun_guards_spend_no_draws_at_night_or_with_a_helmet() {
    let mut h = harness("skeleton", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = FleeSunGoal::new(1.0);
    let id = h.id;
    h.mob(|mob| mob.base_mut().remaining_fire_ticks = 100);
    seed_e(&mut h, 3);
    assert!(!h.run(|cx| goal.can_use(cx)), "night");
    assert_eq!(next_e(&mut h), expected(3, |_| {}));
    day(&mut h);
    mob_mut(&mut h, id).mob.equipment.set(
        plank_items::components::equippable::EquipmentSlot::Head,
        plank_items::ItemStack::of(item("iron_helmet"), 1),
    );
    seed_e(&mut h, 3);
    assert!(!h.run(|cx| goal.can_use(cx)), "helmet on");
    assert_eq!(next_e(&mut h), expected(3, |_| {}));
}

#[test]
fn avoid_entity_finds_the_nearest_wolf() {
    let mut h = harness("skeleton", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = AvoidEntityGoal::new(EntityClass::Wolf, 6.0, 1.0, 1.2);
    assert!(!h.run(|cx| goal.can_use(cx)));
    let far = add_mob(&mut h, "wolf", Vec3::new(5.5, 64.0, 0.5));
    let near = add_mob(&mut h, "wolf", Vec3::new(3.5, 64.0, 0.5));
    let _ = far;
    // No position away from it: the recording navigator has no stable destination.
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.to_avoid, Some(crate::entity::EntityRef::Stored(near)));
    h.run(|cx| goal.tick(cx));
    assert_eq!(h.nav.speed, 1.2, "sprints within 7 blocks");
    move_to(&mut h, near, Vec3::new(30.5, 64.0, 0.5));
    h.run(|cx| goal.tick(cx));
    assert_eq!(h.nav.speed, 1.0);
    h.run(|cx| goal.stop(cx));
    assert_eq!(goal.to_avoid, None);
}

#[test]
fn move_through_village_never_finds_a_village() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = MoveThroughVillageGoal::new(1.0, true, 4);
    goal.visited = (0..17).map(|i| BlockPos::new(i, 0, 0)).collect();
    seed_e(&mut h, 1);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.visited.len(), 16, "one visited point dropped");
    assert_eq!(next_e(&mut h), expected(1, |_| {}));
}

/// `Wolf.WolfAvoidEntityGoal`: after the plain test passes, an untamed wolf rolls
/// `nextInt(5)` against the llama's strength; a tamed wolf rolls nothing. The goal drops the
/// wolf's target when it starts and on every tick.
#[test]
fn a_wolf_rolls_against_the_llama_strength_after_the_base_test() {
    use crate::entity::mob::species::Species;

    let mut h = harness("wolf", Vec3::new(0.5, 64.0, 0.5));
    let llama = add_mob(&mut h, "llama", Vec3::new(5.5, 64.0, 0.5));
    h.nav.stable = true;
    h.nav.path = Some(crate::entity::ai::path::path::Path::new(
        Vec::new(),
        BlockPos::new(0, 64, 0),
        true,
    ));
    let plain = || AvoidEntityGoal::new(EntityClass::Llama, 24.0, 1.5, 1.5);
    let wild = || plain().with_predicate(AvoidPredicate::WolfLlama);
    let mut outcomes = [0; 2];
    for strength in [1, 3, 5] {
        if let Species::Llama(data) = &mut mob_mut(&mut h, llama).species {
            data.set_strength(strength);
        }
        for seed in 0..40 {
            seed_e(&mut h, seed);
            let mut base = plain();
            if !h.run(|cx| base.can_use(cx)) {
                continue;
            }
            let mut after_base = h.world.context().entity_random.clone();
            let avoids = strength >= after_base.next_int(5);
            seed_e(&mut h, seed);
            let mut goal = wild();
            assert_eq!(h.run(|cx| goal.can_use(cx)), avoids, "{strength} {seed}");
            assert_eq!(next_e(&mut h), after_base.next_int_unbounded());
            assert!(strength < 5 || avoids, "the strongest llama always wins");
            outcomes[usize::from(avoids)] += 1;
        }
    }
    assert!(outcomes[0] > 0 && outcomes[1] > 0, "{outcomes:?}");

    let id = h.id;
    let villager = add_mob(&mut h, "villager", Vec3::new(3.5, 64.0, 0.5));
    let target = Some(crate::entity::EntityRef::Stored(villager));
    let mut goal = wild();
    set_target(&mut h, target);
    h.run(|cx| goal.start(cx));
    assert_eq!(mob_mut(&mut h, id).mob.target, None);
    set_target(&mut h, target);
    h.run(|cx| goal.tick(cx));
    assert_eq!(mob_mut(&mut h, id).mob.target, None);
    // The plain goal leaves the target alone.
    let mut goal = plain();
    set_target(&mut h, target);
    h.run(|cx| goal.start(cx));
    h.run(|cx| goal.tick(cx));
    assert_eq!(mob_mut(&mut h, id).mob.target, target);

    // A tamed wolf: the base test's draws and no roll.
    if let Species::Wolf(data) = &mut mob_mut(&mut h, id).species {
        data.tame.tame = true;
    }
    seed_e(&mut h, 2);
    let mut base = plain();
    assert!(h.run(|cx| base.can_use(cx)));
    let drawn = next_e(&mut h);
    seed_e(&mut h, 2);
    let mut goal = wild();
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(next_e(&mut h), drawn);
}

/// A home at `pos`, claimed by someone unless `free`.
fn home(h: &mut crate::entity::ai::test_support::Harness, pos: BlockPos, free: bool) {
    let poi = h.world.poi_mut();
    poi.add(pos, PoiKind::Home);
    if !free {
        poi.take(|_| true, |_, _| true, pos, 1, 0);
    }
}

/// A navigator that accepts any destination and finds a path to it.
fn pathing(h: &mut crate::entity::ai::test_support::Harness, target: BlockPos) {
    h.nav.stable = true;
    h.nav.accept = true;
    h.nav.path = Some(Path {
        nodes: Vec::new(),
        next: 0,
        target,
        reached: true,
        dist_to_target: 0.0,
    });
}

#[test]
fn move_through_village_paths_to_an_occupied_point_of_interest() {
    let poi = BlockPos::new(8, 64, 0);
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    home(&mut h, poi, false);
    pathing(&mut h, poi);
    let mut goal = MoveThroughVillageGoal::new(1.0, true, 4);
    seed_e(&mut h, 1);
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.poi, Some(poi));
    assert_eq!(
        h.nav.requests,
        [NavRequest::CreatePathToPos { pos: poi, reach: 0 }]
    );
    // The zombie does not break doors, and doors are left open to plan through after.
    assert!(h.nav.open_doors);
    h.run(|cx| goal.start(cx));
    assert!(h.run(|cx| goal.can_continue(cx)));
    h.nav.done = true;
    assert!(!h.run(|cx| goal.can_continue(cx)));
    h.run(|cx| goal.stop(cx));
    assert_eq!(goal.visited, [poi]);
    // The only point of interest has been visited.
    assert!(!h.run(|cx| goal.can_use(cx)));
}

#[test]
fn move_through_village_ignores_free_places_and_the_day() {
    let poi = BlockPos::new(8, 64, 0);
    for (free, daytime) in [(true, false), (false, true)] {
        let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
        home(&mut h, poi, free);
        pathing(&mut h, poi);
        if daytime {
            day(&mut h);
        }
        let mut goal = MoveThroughVillageGoal::new(1.0, true, 4);
        seed_e(&mut h, 1);
        assert!(!h.run(|cx| goal.can_use(cx)), "{free} {daytime}");
        assert!(h.nav.requests.is_empty(), "{free} {daytime}");
        // No draw: there is no village to walk through, or it is day.
        assert_eq!(next_e(&mut h), expected(1, |_| {}), "{free} {daytime}");
    }
}

#[test]
fn a_fox_strolls_towards_a_village_at_night() {
    let poi = BlockPos::new(40, 64, 0);
    let interval = FoxStrollThroughVillageGoal::default().interval;
    let seed = (0..100_000)
        .find(|&seed| JavaRandom::new(seed).next_int(interval) == 0)
        .unwrap();
    for village in [true, false] {
        let mut h = harness("fox", Vec3::new(0.5, 64.0, 0.5));
        if village {
            home(&mut h, poi, false);
        }
        pathing(&mut h, poi);
        let mut goal = FoxStrollThroughVillageGoal::default();
        seed_e(&mut h, seed);
        assert_eq!(h.run(|cx| goal.can_use(cx)), village);
        if !village {
            continue;
        }
        // The land position nearest the village in sections.
        let wanted = goal.wanted.unwrap();
        assert!(wanted.x > 0, "{wanted:?}");
        h.nav.done = true;
        h.run(|cx| goal.tick(cx));
        let moved = h
            .nav
            .requests
            .iter()
            .any(|request| matches!(request, NavRequest::MoveToPos { .. }));
        let near = closer_to_center_than(wanted, Vec3::new(0.5, 64.0, 0.5), 10.0);
        assert_eq!(moved, !near, "{wanted:?}");
    }
}

/// A home claimed in the section `sections` east of the mob's.
fn village_east(h: &mut crate::entity::ai::test_support::Harness, sections: i32) {
    home(h, BlockPos::new(sections * 16 + 8, 64, 0), false);
}

#[test]
fn a_village_six_sections_away_draws_the_zombie_but_not_seven() {
    for (sections, looks) in [(6, true), (7, false)] {
        let mut h = harness("zombie", Vec3::new(12.5, 64.0, 0.5));
        village_east(&mut h, sections);
        pathing(&mut h, BlockPos::new(8, 64, 0));
        let mut goal = MoveThroughVillageGoal::new(1.0, true, 4);
        seed_e(&mut h, 1);
        // No point of interest is in reach from here, so no path either way.
        assert!(!h.run(|cx| goal.can_use(cx)), "{sections}");
        assert!(h.nav.requests.is_empty(), "{sections}");
        // Land positions are drawn only within six sections.
        assert_eq!(next_e(&mut h) != expected(1, |_| {}), looks, "{sections}");
    }
}

#[test]
fn a_fox_six_sections_from_a_village_strolls_towards_it_but_not_seven() {
    let interval = FoxStrollThroughVillageGoal::default().interval;
    let seed = (0..100_000)
        .find(|&seed| JavaRandom::new(seed).next_int(interval) == 0)
        .unwrap();
    for (sections, strolls) in [(6, true), (7, false)] {
        let mut h = harness("fox", Vec3::new(12.5, 64.0, 0.5));
        village_east(&mut h, sections);
        pathing(&mut h, BlockPos::new(8, 64, 0));
        let mut goal = FoxStrollThroughVillageGoal::default();
        seed_e(&mut h, seed);
        assert_eq!(h.run(|cx| goal.can_use(cx)), strolls, "{sections}");
        if strolls {
            // A position five sections from the village beats those six away.
            let wanted = goal.wanted.unwrap();
            assert!(wanted.x >= 16, "{wanted:?}");
        }
    }
}
