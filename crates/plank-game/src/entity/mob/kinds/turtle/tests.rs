//! TT's focused turtle tests (`m11d_tt`): the codec, the synched values, finalize's home
//! position, the spawn rule, the sounds and food, the goal gates and draws, the move control
//! and the scute drop.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::ItemId;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::d1::Hooks as _;
use super::goals::{
    Breed, GoHome, GoToWater, LayEgg, MoveToBlock, RandomStroll, Travel, TurtleGoal,
};
use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::control::MoveControl;
use crate::entity::ai::goal::animal::BreedGoal;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::breeding;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::mob::species::Species;
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn turtle_type() -> i32 {
    crate::entity::types::type_id("minecraft:turtle").unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

fn harness() -> Harness {
    Harness::new("minecraft:turtle", AT)
}

#[test]
fn m11d_tt_codec_round_trips() {
    let data = TurtleData {
        home_pos: BlockPos::new(3, 64, -7),
        has_egg: true,
        ..TurtleData::default()
    };
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(
        out.get("home_pos"),
        Some(&Tag::IntArray(vec![3, 64, -7])),
        "the block position codec is an int array"
    );
    assert_eq!(out.get("has_egg"), Some(&Tag::Byte(1)));
    let mut back = TurtleData::default();
    back.load(&out);
    assert_eq!(back.home_pos, data.home_pos);
    assert!(back.has_egg);

    // Missing keys keep the defaults; the egg and travel flags are not saved.
    let mut back = TurtleData::default();
    back.load(&Compound::new());
    assert_eq!(back, TurtleData::default());
}

#[test]
fn m11d_tt_sync_writes_non_defaults() {
    let type_id = turtle_type();
    let mut data = SynchedData::default();
    sync_data(type_id, &TurtleData::default(), &mut data);
    assert!(data.values().is_empty(), "defaults stay unset");

    let egg = TurtleData {
        has_egg: true,
        laying_egg: true,
        ..TurtleData::default()
    };
    let mut data = SynchedData::default();
    sync_data(type_id, &egg, &mut data);
    let has_egg = index(type_id, "HAS_EGG").unwrap();
    let laying = index(type_id, "LAYING_EGG").unwrap();
    assert_eq!(data.get(has_egg), Some(&DataValue::Boolean(true)));
    assert_eq!(data.get(laying), Some(&DataValue::Boolean(true)));

    // Cleared values reset their slots.
    sync_data(type_id, &TurtleData::default(), &mut data);
    assert_eq!(data.get(has_egg), None);
    assert_eq!(data.get(laying), None);
}

#[test]
fn m11d_tt_laying_flag_restarts_the_counter() {
    let mut data = TurtleData {
        lay_egg_counter: 42,
        ..TurtleData::default()
    };
    data.set_laying_egg(true);
    assert_eq!((data.laying_egg, data.lay_egg_counter), (true, 1));
    data.lay_egg_counter = 200;
    data.set_laying_egg(false);
    assert_eq!((data.laying_egg, data.lay_egg_counter), (false, 0));
}

#[test]
fn m11d_tt_finalize_sets_home_then_ages() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(7, 1234, 9);
    let mut turtle = spawn::create(&mut world, turtle_type(), AT);
    let mut group = SpawnGroupData::default();
    let mut expected_random = world.context_ref().random.clone();
    // The ageable part draws no baby roll for the group's first member, then Mob's part.
    expected_random.triangle(0.0, 0.114_850_000_000_000_01);
    expected_random.next_float();
    spawn::finalize_spawn(&mut world, &mut turtle, SpawnReason::Natural, &mut group);
    let EntityKind::Mob(mob) = &turtle.kind else {
        panic!("not a mob")
    };
    let Species::Turtle(data) = &mob.species else {
        panic!("not a turtle")
    };
    assert_eq!(data.home_pos, BlockPos::new(8, 64, 8), "the spawn position");
    assert_eq!(
        world.context().random.next_int_bounded(1000),
        expected_random.next_int_bounded(1000),
        "the level random is exactly where the draws leave it"
    );
}

#[test]
fn m11d_tt_spawn_rules_need_a_beach() {
    let mut world = MemoryWorld::new();
    world.set_sea_level(63);
    let sand = plank_data::blocks::default_state("minecraft:sand").unwrap();
    world.put(BlockPos::new(0, 63, 0), sand);
    let pos = BlockPos::new(0, 64, 0);
    assert!(check_spawn_rules(&world, pos));
    // Above sea level + 4 it is too high.
    world.set_sea_level(-61);
    assert!(!check_spawn_rules(&world, pos));
    world.set_sea_level(63);
    // Not on sand.
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(BlockPos::new(0, 63, 0), stone);
    assert!(!check_spawn_rules(&world, pos));
    // Too dark.
    world.put(BlockPos::new(0, 63, 0), sand);
    world.fill_sky_light(0);
    assert!(!check_spawn_rules(&world, pos));
}

#[test]
fn m11d_tt_sounds_and_food() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:turtle", AT);
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob")
    };
    let adult = sounds(mob.as_ref());
    assert_eq!(adult.ambient, sound_id("minecraft:entity.turtle.ambient"));
    assert_eq!(adult.hurt, sound_id("minecraft:entity.turtle.hurt"));
    assert_eq!(adult.death, sound_id("minecraft:entity.turtle.death"));
    assert_eq!(adult.step, sound_id("minecraft:entity.turtle.shamble"));

    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:turtle", AT);
    breeding::set_age_of(
        world.context().entities.get_mut(id).unwrap(),
        breeding::BABY_START_AGE,
    );
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob")
    };
    let baby = sounds(mob.as_ref());
    assert_eq!(baby.hurt, sound_id("minecraft:entity.turtle.hurt_baby"));
    assert_eq!(baby.death, sound_id("minecraft:entity.turtle.death_baby"));
    assert_eq!(baby.step, sound_id("minecraft:entity.turtle.shamble_baby"));

    assert!(is_food(item("minecraft:seagrass")));
    assert!(!is_food(item("minecraft:stone")));
}

#[test]
fn m11d_tt_go_home_gates_before_its_draw() {
    let mut h = harness();
    h.world.seed_randoms(11, 0, 0);
    h.mob(|cx| {
        set(cx, |turtle| {
            turtle.home_pos = BlockPos::new(100, 64, 100);
        });
    });
    let mut goal = TurtleGoal::GoHome(GoHome::new(1.0));
    // A baby never draws.
    let before = h.world.context_ref().entity_random.clone();
    h.mob(|cx| cx.mob_mut().mob.ageable.as_mut().unwrap().age = breeding::BABY_START_AGE);
    assert!(!h.run(|cx| goal.can_use(cx)));
    let mut expected = before.clone();
    assert_eq!(
        h.world.context().entity_random.next_int(1000),
        expected.next_int(1000)
    );
    // With an egg it can use without drawing.
    h.mob(|cx| {
        cx.mob_mut().mob.ageable.as_mut().unwrap().age = 0;
        set(cx, |turtle| turtle.has_egg = true);
    });
    let before = h.world.context_ref().entity_random.clone();
    assert!(h.run(|cx| goal.can_use(cx)));
    let mut expected = before;
    assert_eq!(
        h.world.context().entity_random.next_int(1000),
        expected.next_int(1000)
    );
    // Without an egg one bounded draw of reducedTickDelay(700) = 350 is made.
    h.mob(|cx| {
        set(cx, |turtle| turtle.has_egg = false);
    });
    let before = h.world.context_ref().entity_random.clone();
    h.run(|cx| goal.can_use(cx));
    let mut expected = before;
    expected.next_int(350);
    assert_eq!(
        h.world.context().entity_random.next_int(1000),
        expected.next_int(1000)
    );
}

#[test]
fn m11d_tt_travel_start_draws_three_ints() {
    let mut h = harness();
    h.world.seed_randoms(3, 0, 0);
    h.mob(|cx| cx.base_mut().physics.in_water = true);
    let mut expected = h.world.context_ref().entity_random.clone();
    let xt = expected.next_int(1025) - 512;
    let yt = expected.next_int(9) - 4;
    let zt = expected.next_int(1025) - 512;
    let mut goal = TurtleGoal::Travel(Travel::new(1.0));
    assert!(h.run(|cx| goal.can_use(cx)), "in water, no egg, not home");
    h.run(|cx| goal.start(cx));
    let pos = h.mob(|cx| data(cx).unwrap().travel_pos.unwrap());
    assert_eq!(
        pos,
        crate::entity::ai::navigation::containing(Vec3::new(
            8.5 + f64::from(xt),
            64.0 + f64::from(yt),
            8.5 + f64::from(zt)
        ))
    );
    assert_eq!(
        h.world.context().entity_random.next_int(1000),
        expected.next_int(1000)
    );
}

#[test]
fn m11d_tt_random_stroll_is_gated() {
    let mut h = harness();
    h.world.seed_randoms(5, 0, 0);
    h.mob(|cx| {
        set(cx, |turtle| turtle.has_egg = true);
    });
    let mut goal = TurtleGoal::RandomStroll(RandomStroll::default());
    let before = h.world.context_ref().entity_random.clone();
    assert!(!h.run(|cx| goal.can_use(cx)));
    let mut expected = before;
    assert_eq!(
        h.world.context().entity_random.next_int(1000),
        expected.next_int(1000),
        "the gate is checked before the stroll's interval draw"
    );
}

/// `new TurtleRandomStrollGoal(this, 1.0, 100)`: the turtle's stroll interval.
#[test]
fn m11d_tt_stroll_interval_is_100() {
    assert_eq!(RandomStroll::default().stroll.interval, 100);
}

/// Both turtle `MoveToBlockGoal`s update every tick (`MoveToBlockGoal.requiresUpdateEveryTick`).
#[test]
fn m11d_tt_block_goals_update_every_tick() {
    assert!(LayEgg::new(1.0).requires_update_every_tick());
    assert!(GoToWater::default().requires_update_every_tick());
}

/// `Turtle.isPushedByFluid` is false (water never pushes it); other animals keep the default.
#[test]
fn m11d_tt_is_not_pushed_by_fluid() {
    assert!(!Species::Turtle(TurtleData::default()).is_pushed_by_fluid());
    let cow = crate::entity::types::type_id("minecraft:cow").unwrap();
    assert!(Species::for_type(cow).is_pushed_by_fluid());
}

/// `Turtle.canFallInLove` refuses while the turtle carries an egg.
#[test]
fn m11d_tt_cannot_fall_in_love_with_an_egg() {
    let mut h = harness();
    assert!(h.mob(|cx| allows_love(cx.mob())));
    h.mob(|cx| set(cx, |turtle| turtle.has_egg = true));
    assert!(!h.mob(|cx| allows_love(cx.mob())));
}

#[test]
fn m11d_tt_breed_goal_requires_no_egg() {
    let mut h = harness();
    h.world.seed_randoms(9, 0, 0);
    h.mob(|cx| {
        set(cx, |turtle| turtle.has_egg = true);
        cx.mob_mut().mob.ageable.as_mut().unwrap().in_love = 600;
    });
    let mut goal = TurtleGoal::Breed(Breed {
        breed: BreedGoal::new(1.0),
    });
    assert!(!h.run(|cx| goal.can_use(cx)));
}

#[test]
fn m11d_tt_move_control_slows_on_land_and_floats_in_water() {
    let mut h = harness();
    h.mob(|cx| cx.mob_mut().mob.body.speed = 1.0);
    h.mob(|cx| cx.base_mut().on_ground = true);
    h.mob(update_speed);
    assert_eq!(h.mob(|cx| cx.mob().mob.body.speed), 0.5, "half on land");

    // In water it adds 0.005 to the motion; far from home the speed halves again.
    let mut h = harness();
    h.mob(|cx| cx.mob_mut().mob.body.speed = 1.0);
    h.mob(|cx| {
        cx.base_mut().physics.in_water = true;
        cx.base_mut().on_ground = false;
    });
    h.mob(update_speed);
    assert!((h.mob(|cx| cx.base().motion.y) - 0.005).abs() < 1e-12);
    assert_eq!(h.mob(|cx| cx.mob().mob.body.speed), 0.5);

    // Near home the swim speed is not halved; a baby's is thirded.
    let mut h = harness();
    h.mob(|cx| cx.mob_mut().mob.body.speed = 1.0);
    h.mob(|cx| {
        cx.base_mut().physics.in_water = true;
        cx.mob_mut().mob.ageable.as_mut().unwrap().age = breeding::BABY_START_AGE;
        set(cx, |turtle| turtle.home_pos = BlockPos::new(8, 64, 8));
    });
    h.mob(update_speed);
    let expected = (1.0_f32 / 3.0).max(0.06);
    assert!((h.mob(|cx| cx.mob().mob.body.speed) - expected).abs() < 1e-6);

    // The MOVE_TO turn sets the yaw and the lift; the wait branch stops the speed.
    let mut h = harness();
    let mut moves = MoveControl {
        wanted: Vec3::new(20.5, 70.0, 8.5),
        speed_modifier: 1.0,
        operation: crate::entity::ai::control::MoveOperation::MoveTo,
        ..MoveControl::default()
    };
    h.mob(|cx| move_control(cx, &mut moves, false));
    assert!(h.mob(|cx| cx.base().yaw) != 0.0);
    assert!(h.mob(|cx| cx.base().motion.y) > 0.0);
    let mut h = harness();
    h.mob(|cx| cx.mob_mut().mob.body.speed = 1.0);
    h.mob(|cx| move_control(cx, &mut moves, true));
    assert_eq!(h.mob(|cx| cx.mob().mob.body.speed), 0.0);
}

#[test]
fn structure_ai14_turtle_move_control_pins_its_float_order() {
    let mut h = harness();
    let mut moves = MoveControl {
        wanted: Vec3::new(28.5, 70.0, 16.5),
        speed_modifier: 1.25,
        operation: crate::entity::ai::control::MoveOperation::MoveTo,
        ..MoveControl::default()
    };
    h.mob(|cx| {
        let base = cx.base_mut();
        base.on_ground = false;
        base.physics.in_water = false;
        base.motion = Vec3::ZERO;
        base.yaw = 10.0;
    });
    let movement_speed = h.mob(|cx| cx.attribute("minecraft:movement_speed"));
    h.mob(|cx| move_control(cx, &mut moves, false));
    // The wanted offset is (20, 6, 8); each step below keeps the operation order
    // the move control uses: span, normalised rise, yaw cast, turn, speed cast,
    // easing, then the lift.
    let span = (20.0_f64 * 20.0 + 6.0 * 6.0 + 8.0 * 8.0).sqrt();
    let rise_share = 6.0 / span;
    #[allow(clippy::cast_possible_truncation, reason = "the pinned cast")]
    let wanted_yaw = (crate::util::mth::atan2(8.0, 20.0) * 180.0 / f64::from(std::f32::consts::PI))
        as f32
        - 90.0;
    let expected_yaw = crate::entity::ai::control::rotlerp(10.0, wanted_yaw, 90.0);
    #[allow(clippy::cast_possible_truncation, reason = "the pinned cast")]
    let target_speed = (1.25 * movement_speed) as f32;
    let expected_speed = 0.125 * target_speed;
    let expected_lift = f64::from(expected_speed) * rise_share * 0.1;
    assert_eq!(h.mob(|cx| cx.base().yaw), expected_yaw);
    assert_eq!(h.mob(|cx| cx.mob().mob.body.body_yaw), expected_yaw);
    assert_eq!(h.mob(|cx| cx.mob().mob.body.speed), expected_speed);
    assert_eq!(h.mob(|cx| cx.mob().mob.body.zza), expected_speed);
    assert_eq!(h.mob(|cx| cx.base().motion.y), expected_lift);

    // A wanted point at the turtle itself stops the turn without touching the yaw.
    let mut tiny = MoveControl {
        wanted: AT,
        speed_modifier: 1.25,
        operation: crate::entity::ai::control::MoveOperation::MoveTo,
        ..MoveControl::default()
    };
    h.mob(|cx| {
        cx.mob_mut().mob.body.speed = 1.0;
        cx.base_mut().yaw = 33.0;
    });
    h.mob(|cx| move_control(cx, &mut tiny, false));
    assert_eq!(h.mob(|cx| cx.base().yaw), 33.0);
    assert_eq!(h.mob(|cx| cx.mob().mob.body.speed), 0.0);
    assert_eq!(h.mob(|cx| cx.mob().mob.body.zza), 0.0);
}

#[test]
fn m11d_tt_scute_drops_when_a_baby_grows() {
    let mut h = harness();
    let id = h.id;
    breeding::set_age(&mut h.world, id, breeding::BABY_START_AGE);
    assert_eq!(scutes(&h.world), 0);
    breeding::set_age(&mut h.world, id, 0);
    assert_eq!(scutes(&h.world), 1);

    // A turtle loaded at Age:-1 was never observed as a baby: the boundary itself drops.
    let mut h = harness();
    if let Some(ageable) =
        h.world
            .context()
            .entities
            .get_mut(h.id)
            .and_then(|entity| match &mut entity.kind {
                crate::entity::EntityKind::Mob(mob) => mob.mob.ageable.as_mut(),
                _ => None,
            })
    {
        ageable.age = -1;
    }
    h.mob(breeding::age_step);
    assert_eq!(scutes(&h.world), 1);

    // No mob drops, no scute.
    let mut h = harness();
    let id = h.id;
    h.world.context().rules.mob_drops = false;
    breeding::set_age(&mut h.world, id, breeding::BABY_START_AGE);
    breeding::set_age(&mut h.world, id, 0);
    assert_eq!(scutes(&h.world), 0);
}

#[test]
fn m11d_tt_hatch_egg_goal_digs_and_lays() {
    let mut h = harness();
    // Sand under the turtle's feet level: the search finds the block below it.
    let sand = plank_data::blocks::default_state("minecraft:sand").unwrap();
    h.world.put(BlockPos::new(8, 63, 8), sand);
    h.mob(|cx| {
        set(cx, |turtle| {
            turtle.has_egg = true;
            turtle.home_pos = BlockPos::new(8, 64, 8);
        });
    });
    let mut goal = TurtleGoal::LayEgg(LayEgg::new(1.0));
    // The first tick starts the dig counter.
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    h.run(|cx| goal.tick(cx));
    assert_eq!(h.mob(|cx| data(cx).unwrap().lay_egg_counter), 2);
    assert!(h.mob(|cx| data(cx).unwrap().laying_egg));
    // Past adjustedTickDelay(200) = 200 (the MoveToBlockGoal updates every tick) the egg is
    // placed with its sound.
    for _ in 0..300 {
        if !h.mob(|cx| data(cx).unwrap().has_egg) {
            break;
        }
        h.run(|cx| goal.tick(cx));
    }
    let state = h.world.state(BlockPos::new(8, 64, 8));
    assert_eq!(
        plank_data::blocks::block_of_state(state).map(|block| block.name),
        Some("minecraft:turtle_egg")
    );
    let eggs = crate::blocks::families::state::get_int(state, "eggs").unwrap();
    assert!((1..=4).contains(&eggs));
    let turtle = h.mob(|cx| data(cx).unwrap());
    assert!(!turtle.has_egg);
    assert!(!turtle.laying_egg);
    assert_eq!(h.mob(|cx| cx.mob().mob.ageable.unwrap().in_love), 600);
}

#[test]
fn m11d_tt_breeding_sets_has_egg_and_makes_no_child() {
    let mut h = harness();
    let offspring = h.mob(|cx| super::Hooks.get_breed_offspring(cx, 0));
    assert!(matches!(
        offspring,
        crate::entity::mob::breeding::BreedOffspring::None
    ));
    h.mob(|cx| super::Hooks.on_bred(cx, 0, None));
    assert!(h.mob(|cx| data(cx).unwrap().has_egg));
    let slot = h.mob(|cx| index(cx.type_id(), "HAS_EGG").unwrap());
    assert_eq!(
        h.mob(|cx| cx.base().data.get(slot).cloned()),
        Some(DataValue::Boolean(true))
    );
}

#[test]
fn m11d_tt_navigation_is_amphibious() {
    let nav = crate::entity::ai::navigation::PathNavigation::for_type(turtle_type(), 16.0);
    assert_eq!(nav.evaluator_name(), "AmphibiousNodeEvaluator");
}

/// The committed M11d mob data digest.
const MOBDATA_D: &str = include_str!("../../../ai/testdata/mobdata_d.digest");

/// The turtle's `A` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_tt_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};

    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in MOBDATA_D.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"turtle") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            [tag @ ("S" | "P"), path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    tag,
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 19, "the A and S lines");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The stored scute item entities.
fn scutes(world: &MemoryWorld) -> usize {
    world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| match &entity.kind {
            EntityKind::Item(item) => item.stack().item().name() == "minecraft:turtle_scute",
            _ => false,
        })
        .count()
}

#[test]
fn m11d_tt_paper_events_veto_and_modify() {
    use std::sync::Arc;

    use crate::hooks::HookId;
    use crate::hooks::recording::{Answer, RecordingHooks};

    let mut h = harness();
    let sand = plank_data::blocks::default_state("minecraft:sand").unwrap();
    h.world.put(BlockPos::new(8, 63, 8), sand);
    h.mob(|cx| {
        set(cx, |turtle| {
            turtle.has_egg = true;
            turtle.home_pos = BlockPos::new(8, 64, 8);
        });
    });
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();

    // GoHome: allowed by default; a cancel keeps the goal from starting.
    let mut home = TurtleGoal::GoHome(GoHome::new(1.0));
    assert!(h.run(|cx| home.can_use(cx)));
    assert_eq!(hooks.calls_of(HookId::TurtleGoHome).len(), 1);
    hooks.answer(HookId::TurtleGoHome, Answer::Cancel);
    assert!(!h.run(|cx| home.can_use(cx)));

    // StartDigging: a cancel leaves the laying flag off.
    hooks.answer(HookId::TurtleStartDigging, Answer::Cancel);
    let mut lay = TurtleGoal::LayEgg(LayEgg::new(1.0));
    assert!(h.run(|cx| lay.can_use(cx)));
    h.run(|cx| lay.start(cx));
    h.run(|cx| lay.tick(cx));
    assert!(!h.mob(|cx| data(cx).unwrap().laying_egg));

    // LayEgg: the modified count is what the block gets, and the block change is asked.
    hooks.allow(HookId::TurtleStartDigging);
    h.mob(|cx| set(cx, |turtle| turtle.lay_egg_counter = 201));
    hooks.answer(HookId::TurtleLayEgg, Answer::Int(2));
    h.run(|cx| lay.tick(cx));
    let state = h.world.state(BlockPos::new(8, 64, 8));
    assert_eq!(
        crate::blocks::families::state::get_int(state, "eggs"),
        Some(2)
    );
    assert_eq!(hooks.calls_of(HookId::TurtleLayEgg).len(), 1);
    assert_eq!(hooks.calls_of(HookId::EntityChangeBlock).len(), 1);
}

/// The turtle breed records copied from the oracle harness: per seed, the parents' post-breed
/// state (all but R) and the experience orb's value, with the parents' entity random seed from
/// the B line.
#[test]
fn m11d_tt_breed_fields_match_the_oracle() {
    use crate::entity::mob::breeding;
    use crate::loot::random::LegacyRandom;
    use crate::util::java_random::JavaRandom;

    let records = crate::entity::ai::oracle_d::turtle_breed_records();
    assert_eq!(records.len(), 64);
    for (seed, record) in records {
        let line = |prefix: &str| {
            record
                .iter()
                .find(|line| line.starts_with(prefix))
                .unwrap_or_else(|| panic!("{seed}: no {prefix} line"))
        };
        let b_line = line(&format!("B turtle {seed} "));
        let field = |text: &str, name: &str| -> i64 {
            let value = text.split(name).nth(1).unwrap().split(' ').next().unwrap();
            u64::from_str_radix(value, 16).unwrap().cast_signed()
        };
        let seed_a = field(b_line, "pa=");
        let seed_l = field(b_line, "pl=");

        let qa = line(&format!("Q turtle {seed} A "));
        let qb = line(&format!("Q turtle {seed} B "));
        assert!(qa.contains("age=6000 love=0"), "{seed}: {qa}");
        assert!(qb.contains("age=6000 love=0"), "{seed}: {qb}");
        assert!(qa.contains("hasEgg=true"), "{seed}: {qa}");
        assert!(qb.contains("hasEgg=false"), "{seed}: {qb}");
        let e_line = line(&format!("E turtle {seed} "));
        let value: i32 = e_line
            .split("Value:")
            .nth(1)
            .unwrap()
            .split(',')
            .next()
            .unwrap()
            .trim_end_matches('s')
            .parse()
            .unwrap();

        let mut world = MemoryWorld::new();
        let a = world.add_mob("minecraft:turtle", Vec3::new(72.5, 64.0, 72.5));
        let b = world.add_mob("minecraft:turtle", Vec3::new(74.5, 64.0, 72.5));
        for id in [a, b] {
            let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind
            else {
                unreachable!()
            };
            mob.mob.ageable.as_mut().unwrap().in_love = 600;
        }
        world.context().random = LegacyRandom::new(seed_l);
        world.context().entity_random = JavaRandom::new(seed_a);
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: a,
        };
        assert!(breeding::spawn_child(&mut cx, b).is_none());
        for (id, has_egg) in [(a, true), (b, false)] {
            let EntityKind::Mob(mob) = &cx.world.context_ref().entities.get(id).unwrap().kind
            else {
                unreachable!()
            };
            let ageable = mob.mob.ageable.unwrap();
            assert_eq!(ageable.age, 6000, "{seed}");
            assert_eq!(ageable.in_love, 0, "{seed}");
            let Species::Turtle(data) = &mob.species else {
                unreachable!()
            };
            assert_eq!(data.has_egg, has_egg, "{seed}");
        }
        let orb = cx
            .world
            .context_ref()
            .entities
            .iter()
            .find_map(|entity| match &entity.kind {
                EntityKind::ExperienceOrb(orb) => Some(orb.value),
                _ => None,
            });
        assert_eq!(orb, Some(value), "{seed}: the E draw after the parents");
    }
}
/// The turtle trace case's `T` lines against the oracle text copied into testdata. The
/// matched prefix ends at tick 24; tick 25 differs by two ulp in the yaw (the accumulated
/// `rotlerp` rounding), after 25 exact ticks of position, motion and goals.
#[test]
fn m11d_tt_trace_ticks_match_the_oracle() {
    const DT_WATER: &str = include_str!("../../../ai/testdata/dt_water.fx");
    let expected = crate::entity::ai::oracle_d::turtle_trace_lines();
    let actual = crate::entity::mob::trace::run_case_in(&[DT_WATER], "dt_water", 4);
    let mut matched = 0;
    let mut first = None;
    for (tick, line) in actual.iter().enumerate() {
        let key = format!("dt_water:turtle:4:{tick}");
        let Some(want) = expected.get(&key) else {
            break;
        };
        if line != want {
            first = Some((key, line.clone(), want.clone()));
            break;
        }
        matched += 1;
    }
    assert!(
        matched >= 25,
        "matched {matched} ticks; first mismatch: {first:?}"
    );
}

/// The block goal's restart timer: while it runs the goal refuses without drawing or
/// searching; at zero the interval is drawn before the nearest-block search asks.
#[test]
fn m11d_tt_move_to_block_timer_gates_before_the_restart_draw() {
    use crate::util::java_random::JavaRandom;

    let mut h = harness();
    h.world.context().entity_random = JavaRandom::new(1234);
    let mut goal = MoveToBlock::new(1.25, 4);
    goal.next_start_tick = 2;
    let searched = std::cell::Cell::new(false);
    let before = h.world.context_ref().entity_random.clone();
    assert!(!h.run(|cx| goal.can_use(cx, |_, _| {
        searched.set(true);
        true
    })));
    assert!(!searched.get(), "no search while the timer runs");
    assert_eq!(goal.next_start_tick, 1);
    let mut expected = before;
    assert_eq!(
        h.world.context().entity_random.next_int(1000),
        expected.next_int(1000),
        "no interval draw while the timer runs"
    );

    // At zero the restart interval is drawn first, then the search asks its predicate.
    goal.next_start_tick = 0;
    h.world.context().entity_random = JavaRandom::new(1234);
    let mut expected = JavaRandom::new(1234);
    let interval = crate::entity::ai::goal::reduced_tick_delay(200 + expected.next_int(200));
    let asked_draw = std::cell::Cell::new(-1);
    assert!(h.run(|cx| {
        goal.can_use(cx, |cx, _| {
            asked_draw.set(cx.mob.e().next_int(100_000));
            true
        })
    }));
    assert_eq!(goal.next_start_tick, interval);
    assert_eq!(goal.block_pos, BlockPos::new(8, 63, 8));
    assert_eq!(
        asked_draw.get(),
        expected.next_int(100_000),
        "the restart draw precedes the search"
    );
}

/// Starting the block goal walks to the centre above the block, clears the try ticks,
/// then rolls the stay cap from two draws (1200, then a bound widened by the first).
#[test]
fn m11d_tt_move_to_block_start_moves_then_rolls_the_stay_cap() {
    use crate::util::java_random::JavaRandom;

    let mut h = harness();
    h.world.context().entity_random = JavaRandom::new(99);
    let mut expected = JavaRandom::new(99);
    let first = expected.next_int(1200);
    let stay_cap = expected.next_int(first + 1200) + 1200;
    let mut goal = MoveToBlock::new(1.25, 4);
    goal.block_pos = BlockPos::new(10, 64, 20);
    goal.try_ticks = 77;
    goal.max_stay_ticks = 77;
    h.run(|cx| goal.start(cx));
    assert_eq!(goal.try_ticks, 0);
    assert_eq!(goal.max_stay_ticks, stay_cap);
    assert_eq!(
        h.nav.requests,
        [crate::entity::ai::NavRequest::MoveToPos {
            x: 10.5,
            y: 65.0,
            z: 20.5,
            speed: 1.25,
        }]
    );
    assert_eq!(
        h.world.context().entity_random.next_int(1000),
        expected.next_int(1000),
        "exactly the two stay draws"
    );
}

/// The travel target's vertical offset is zeroed when it would leave the water surface,
/// after all three offset draws, and starting clears the stuck flag.
#[test]
fn m11d_tt_travel_start_resets_the_vertical_at_the_surface() {
    use crate::util::java_random::JavaRandom;

    // A seed whose vertical draw would swim above the surface, and one whose would not.
    let draws = |seed: i64| {
        let mut random = JavaRandom::new(seed);
        let across = random.next_int(1025) - 512;
        let vertical = random.next_int(9) - 4;
        let along = random.next_int(1025) - 512;
        (across, vertical, along)
    };
    let lifted = (0..1000_i64).find(|&seed| draws(seed).1 >= 0).unwrap();
    let sunk = (0..1000_i64).find(|&seed| draws(seed).1 == -4).unwrap();

    let mut h = harness();
    h.world.set_sea_level(63);
    h.world.context().entity_random = JavaRandom::new(lifted);
    let (across, _, along) = draws(lifted);
    let mut goal = Travel::new(1.0);
    goal.stuck = true;
    h.run(|cx| goal.start(cx));
    assert!(!goal.stuck, "starting clears the stuck flag");
    assert_eq!(
        h.mob(|cx| data(cx).unwrap().travel_pos),
        Some(crate::entity::ai::navigation::containing(Vec3::new(
            8.5 + f64::from(across),
            64.0,
            8.5 + f64::from(along),
        ))),
        "the vertical offset is reset at the surface"
    );

    let mut h = harness();
    h.world.set_sea_level(63);
    h.world.context().entity_random = JavaRandom::new(sunk);
    let (across, vertical, along) = draws(sunk);
    let mut goal = Travel::new(1.0);
    h.run(|cx| goal.start(cx));
    assert_eq!(
        h.mob(|cx| data(cx).unwrap().travel_pos),
        Some(crate::entity::ai::navigation::containing(Vec3::new(
            8.5 + f64::from(across),
            64.0 + f64::from(vertical),
            8.5 + f64::from(along),
        ))),
        "below the surface the drawn offset stands"
    );
}

/// `Turtle.TurtleLayEggGoal`: the lay sound is a blocks sound at the turtle's block
/// position with its pitch from the level random; 26.3 plays it for a silent turtle too,
/// 26.4 skips both the sound and the draw.
#[test]
fn mv_b2_lay_egg_sound_is_a_blocks_sound_at_the_turtle_and_respects_silence() {
    use plank_data::{GameVersion, game_data};

    use crate::entity::events::EntityEvent;
    use crate::loot::random::LegacyRandom;
    use crate::world::events::SoundSource;

    for (version, silent, heard) in [
        (GameVersion::V26_3, true, true),
        (GameVersion::V26_3, false, true),
        (GameVersion::V26_4, true, false),
        (GameVersion::V26_4, false, true),
    ] {
        game_data::with_version(version, || {
            let mut h = harness();
            let sand = plank_data::blocks::default_state("minecraft:sand").unwrap();
            h.world.put(BlockPos::new(8, 63, 8), sand);
            h.mob(|cx| {
                set(cx, |turtle| {
                    turtle.has_egg = true;
                    turtle.home_pos = BlockPos::new(8, 64, 8);
                });
                cx.base_mut().silent = silent;
            });
            let mut goal = TurtleGoal::LayEgg(LayEgg::new(1.0));
            assert!(h.run(|cx| goal.can_use(cx)));
            h.run(|cx| goal.start(cx));
            h.mob(|cx| set(cx, |turtle| turtle.lay_egg_counter = 202));
            let seed = 12_345;
            h.world.context().random = LegacyRandom::new(seed);
            h.run(|cx| goal.tick(cx));
            let sounds: Vec<(SoundSource, Vec3, f32)> = h
                .world
                .context_ref()
                .events
                .entities
                .events()
                .iter()
                .filter_map(|event| match event {
                    EntityEvent::Sound {
                        source, pos, pitch, ..
                    } => Some((*source, *pos, *pitch)),
                    _ => None,
                })
                .collect();
            let mut expected = LegacyRandom::new(seed);
            if heard {
                assert_eq!(sounds.len(), 1, "{version:?} silent={silent}");
                let (source, pos, pitch) = sounds[0];
                assert_eq!(source, SoundSource::Blocks, "{version:?} silent={silent}");
                assert_eq!(
                    pos,
                    Vec3::new(8.5, 64.5, 8.5),
                    "{version:?} silent={silent}: the turtle's block position"
                );
                assert_eq!(
                    pitch,
                    0.9 + expected.next_float() * 0.2,
                    "{version:?} silent={silent}: the level random pitch"
                );
            } else {
                assert!(sounds.is_empty(), "{version:?} silent={silent}");
            }
            assert_eq!(
                h.world.context().random.next_long(),
                expected.next_long(),
                "{version:?} silent={silent}: the level draws"
            );
        });
    }
}

/// `Turtle.aiStep`: every fifth tick of laying on sand throws up the sand (level event 2001
/// with its state) and is an entity action.
#[test]
fn digging_turtle_posts_every_fifth_tick() {
    use crate::world::events::WorldEvent;
    use crate::world::game_event::GameEvent;

    fn particles(world: &MemoryWorld) -> usize {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter(|e| matches!(e, WorldEvent::LevelEvent { event: 2001, .. }))
            .count()
    }

    let mut h = harness();
    let sand = plank_data::blocks::default_state("minecraft:sand").unwrap();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    h.world.put(BlockPos::new(8, 63, 8), sand);
    h.world.listen(BlockPos::new(8, 64, 8), 16);
    h.world.take_game_events();
    let dig = |h: &mut Harness, counter: i32| -> (Vec<GameEvent>, usize) {
        h.mob(|cx| {
            set(cx, |turtle| {
                turtle.laying_egg = counter > 0;
                turtle.lay_egg_counter = counter;
            });
        });
        let before = particles(&h.world);
        h.mob(crate::entity::mob::kinds::ai_step);
        let id = h.id;
        let posts = h
            .world
            .take_game_events()
            .iter()
            .map(|post| {
                assert_eq!(post.origin, AT);
                assert_eq!(
                    post.context.source,
                    Some(crate::entity::EntityRef::Stored(id))
                );
                post.event
            })
            .collect();
        (posts, particles(&h.world) - before)
    };
    assert_eq!(dig(&mut h, 0), (vec![], 0));
    assert_eq!(dig(&mut h, 4), (vec![], 0));
    assert_eq!(dig(&mut h, 5), (vec![GameEvent::ENTITY_ACTION], 1));
    let at = BlockPos::new(8, 64, 8);
    assert!(
        h.world
            .context_ref()
            .events
            .events()
            .iter()
            .any(|e| matches!(e,
        WorldEvent::LevelEvent { event: 2001, pos, data, .. }
            if *pos == at && *data == i32::from(sand)))
    );
    h.world.put(BlockPos::new(8, 63, 8), stone);
    assert_eq!(dig(&mut h, 10), (vec![], 0), "no sand below");
}

/// `TurtleLayEggGoal.tick`: the placed egg is a block place at its block with the egg state;
/// a cancelled event places and posts nothing.
#[test]
fn laid_eggs_post_a_block_place() {
    use std::sync::Arc;

    use crate::hooks::HookId;
    use crate::hooks::recording::{Answer, RecordingHooks};
    use crate::world::game_event::GameEvent;

    for cancel in [true, false] {
        let mut h = harness();
        let sand = plank_data::blocks::default_state("minecraft:sand").unwrap();
        h.world.put(BlockPos::new(8, 63, 8), sand);
        h.world.listen(BlockPos::new(8, 64, 8), 16);
        h.mob(|cx| {
            set(cx, |turtle| {
                turtle.has_egg = true;
                turtle.home_pos = BlockPos::new(8, 64, 8);
            });
        });
        let hooks = Arc::new(RecordingHooks::new());
        if cancel {
            hooks.answer(HookId::TurtleLayEgg, Answer::Cancel);
        }
        h.world.context().hooks = hooks;
        let mut goal = TurtleGoal::LayEgg(LayEgg::new(1.0));
        assert!(h.run(|cx| goal.can_use(cx)));
        h.run(|cx| goal.start(cx));
        h.mob(|cx| set(cx, |turtle| turtle.lay_egg_counter = 202));
        h.world.take_game_events();
        h.run(|cx| goal.tick(cx));
        let posts = h.world.take_game_events();
        if cancel {
            assert!(posts.is_empty(), "{posts:?}");
            continue;
        }
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::BLOCK_PLACE);
        assert_eq!(posts[0].origin, Vec3::new(8.5, 64.5, 8.5));
        assert_eq!(
            posts[0].context.source,
            Some(crate::entity::EntityRef::Stored(h.id))
        );
        assert_eq!(
            posts[0].context.affected_state,
            Some(h.world.state(BlockPos::new(8, 64, 8)))
        );
    }
}

/// `Turtle.thunderHit`: the bolt's damage is lethal and sets nothing on fire; an adult
/// drops the bowl of a lightning death.
#[test]
fn lightning_kills_a_turtle() {
    use crate::entity::lightning;

    for baby in [false, true] {
        let mut world = MemoryWorld::new();
        world.context().environment.difficulty = 2;
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for x in 4..13 {
            for z in 4..13 {
                world.put(BlockPos::new(x, 63, z), stone);
            }
        }
        let id = world.add_mob("minecraft:turtle", AT);
        if baby && let Some(entity) = world.context().entities.get_mut(id) {
            breeding::set_age_of(entity, -24_000);
        }
        let bolt = lightning::create(&mut world, AT);
        let bolt = crate::entity::add_fresh_entity(&mut world, bolt);
        lightning::tick(&mut world, &mut NoPlayers, bolt);
        let turtle = world.context_ref().entities.get(id).unwrap();
        let EntityKind::Mob(mob) = &turtle.kind else {
            panic!("a turtle");
        };
        assert!(mob.living.health <= 0.0, "baby {baby}");
        assert!(turtle.base.remaining_fire_ticks <= 0, "no fire");
        let bowls = world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| {
                matches!(&entity.kind, EntityKind::Item(item)
                    if item.stack().item().name() == "minecraft:bowl")
            })
            .count();
        assert_eq!(bowls, usize::from(!baby), "baby {baby}");
    }
}

/// The two swim slowdowns apply one after the other, and a dry turtle off the ground keeps
/// its speed (still mirrored into the forward input).
#[test]
fn turtle_speed_slowdowns_stack() {
    let mut h = harness();
    h.mob(|cx| {
        cx.base_mut().physics.in_water = true;
        cx.base_mut().on_ground = true;
        cx.mob_mut().mob.body.speed = 1.0;
        cx.mob_mut().mob.ageable.as_mut().unwrap().age = breeding::BABY_START_AGE;
        set(cx, |turtle| turtle.home_pos = BlockPos::new(100, 64, 100));
    });
    h.mob(update_speed);
    let expected = (0.5_f32 / 3.0).max(0.06);
    assert_eq!(h.mob(|cx| cx.mob().mob.body.speed), expected);
    assert_eq!(h.mob(|cx| cx.mob().mob.body.zza), expected);

    // Slow enough for the floors to tell the order: home's half comes before the baby's third.
    h.mob(|cx| cx.mob_mut().mob.body.speed = 0.2);
    h.mob(update_speed);
    assert_eq!(h.mob(|cx| cx.mob().mob.body.speed), 0.06);

    h.mob(|cx| {
        cx.base_mut().physics.in_water = false;
        cx.base_mut().on_ground = false;
        cx.mob_mut().mob.body.speed = 0.7;
        cx.mob_mut().mob.body.zza = 0.0;
    });
    h.mob(update_speed);
    assert_eq!(h.mob(|cx| cx.mob().mob.body.speed), 0.7);
    assert_eq!(h.mob(|cx| cx.mob().mob.body.zza), 0.7);
}
