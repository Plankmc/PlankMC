//! PH's suite: the phantom (record, goals, controls, travel, burning) and its oracle lines.
//! The spawner and the time since rest are the application's (`game/spawning/phantom.rs`,
//! `game/player/rest.rs`).

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::fmt::Write as _;

use plank_nbt::Compound;
use plank_types::{BlockPos, GameMode, Vec3};
use sha2::{Digest, Sha256};

use crate::entity::EntityRef;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::oracle_c1;
use crate::entity::ai::path::fixture;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::Mob;
use crate::entity::mob::kinds::phantom::{self, AttackPhase, PhantomGoal};
use crate::entity::mob::placement::{
    Placement, check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
    placement_for,
};
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, data::index};
use crate::hooks::SpawnReason;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const AT: Vec3 = Vec3::new(0.5, 100.0, 0.5);

fn ty(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn mob(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn base(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::EntityBase {
    &mut world.context().entities.get_mut(id).unwrap().base
}

fn fields(world: &mut MemoryWorld, id: i32) -> &mut phantom::PhantomData {
    phantom::data_mut(&mut mob(world, id).species).unwrap()
}

/// A phantom at [`AT`] over a stone floor at y 63.
fn harness() -> Harness {
    let mut h = Harness::new("minecraft:phantom", AT);
    for x in -4..=4 {
        for z in -4..=4 {
            h.world.put(
                BlockPos::new(x, 63, z),
                plank_data::blocks::default_state("minecraft:stone").unwrap(),
            );
        }
    }
    h
}

/// An insomniac player: Paper only lets phantoms target those.
fn add_player(world: &mut MemoryWorld, id: i32, feet: Vec3) {
    let mut player = PlayerFacts::standing(id, feet);
    player.time_since_rest = 72_000;
    world.add_player(player);
}

// =============================================================================================
// Record
// =============================================================================================

#[test]
fn size_scales_the_box_and_the_damage_and_is_clamped() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:phantom", AT);
    assert_eq!(
        (base(&mut world, id).width, base(&mut world, id).height),
        (0.9, 0.5)
    );
    for (size, want) in [(5, 5), (100, 64), (-3, 0)] {
        let entity = world.context().entities.get_mut(id).unwrap();
        phantom::set_size_entity(entity, size);
        let b = &entity.base;
        #[allow(clippy::cast_precision_loss, reason = "a size of at most 64")]
        let scale = 1.0_f32 + 0.15_f32 * want as f32;
        assert_eq!((b.width, b.height), (0.9 * scale, 0.5 * scale), "{size}");
        let slot = index(b.type_id, "ID_SIZE").unwrap();
        // Size 0 is the slot's default: left out, as vanilla never sends it.
        let stored = (want != 0).then_some(crate::entity::data::DataValue::Int(want));
        assert_eq!(b.data.get(slot), stored.as_ref());
        let attack = mob(&mut world, id)
            .living
            .attributes
            .value("minecraft:attack_damage");
        assert_eq!(attack, f64::from(6 + want), "{size}");
    }
}

#[test]
fn nbt_round_trips_the_size_the_anchor_and_paper_keys() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:phantom", AT);
    let data = fields(&mut world, id);
    data.anchor = Some(BlockPos::new(3, 80, -7));
    data.spawning_entity = Some(0x0123_4567_89ab_cdef_0011_2233_4455_6677);
    data.should_burn_in_day = false;
    phantom::set_size_entity(world.context().entities.get_mut(id).unwrap(), 9);
    let mut out = Compound::new();
    mob(&mut world, id).species.save(&mut out);
    assert_eq!(out.int("size"), Some(9));
    assert_eq!(out.int_array("anchor_pos"), Some(&[3, 80, -7][..]));
    assert_eq!(out.boolean("Paper.ShouldBurnInDay"), Some(false));
    assert!(out.int_array("Paper.SpawningEntity").is_some());
    // Loading restores them (the size through `after_load`, which also sets the damage).
    let mut fresh = MemoryWorld::new();
    let other = fresh.add_mob("minecraft:phantom", AT);
    mob(&mut fresh, other).species.load(&out);
    phantom::after_load(mob(&mut fresh, other), &out);
    let data = fields(&mut fresh, other).clone();
    assert_eq!(data.size, 9);
    assert_eq!(data.anchor, Some(BlockPos::new(3, 80, -7)));
    assert_eq!(
        data.spawning_entity,
        Some(0x0123_4567_89ab_cdef_0011_2233_4455_6677)
    );
    assert!(!data.should_burn_in_day);
    assert_eq!(
        mob(&mut fresh, other)
            .living
            .attributes
            .value("minecraft:attack_damage"),
        15.0
    );
    // A phantom with no anchor writes none, and the keys are the codec's.
    let mut empty = Compound::new();
    phantom::PhantomData::default().save(&mut empty);
    assert!(empty.int_array("anchor_pos").is_none());
    for key in phantom::KEYS {
        assert!(out.contains_key(key), "{key}");
    }
    assert!(crate::entity::mob::species::Species::for_type(ty("phantom")).has_runtime_codec());
}

#[test]
fn finalize_puts_the_anchor_five_blocks_up() {
    let mut world = MemoryWorld::new();
    let mut entity = spawn::create(&mut world, ty("phantom"), Vec3::new(10.5, 90.0, -3.5));
    spawn::finalize_spawn(
        &mut world,
        &mut entity,
        SpawnReason::Natural,
        &mut SpawnGroupData::default(),
    );
    let EntityKind::Mob(m) = &entity.kind else {
        unreachable!()
    };
    let data = phantom::data(&m.species).unwrap();
    assert_eq!(data.anchor, Some(BlockPos::new(10, 95, -4)));
    assert_eq!(data.size, 0);
}

#[test]
fn spawn_rule_wants_a_floor_or_a_spawner() {
    let mut world = MemoryWorld::new();
    world.put(
        BlockPos::new(0, 63, 0),
        plank_data::blocks::default_state("minecraft:stone").unwrap(),
    );
    let mut l = LegacyRandom::new(1);
    let at = |y| BlockPos::new(0, y, 0);
    let t = ty("phantom");
    assert!(phantom::check_spawn_rules(
        &world,
        t,
        SpawnReason::Natural,
        at(64),
        &mut l
    ));
    assert!(!phantom::check_spawn_rules(
        &world,
        t,
        SpawnReason::Natural,
        at(80),
        &mut l
    ));
    assert!(phantom::check_spawn_rules(
        &world,
        t,
        SpawnReason::Spawner,
        at(80),
        &mut l
    ));
    // It never draws.
    assert_eq!(l.next_long(), LegacyRandom::new(1).next_long());
}

#[test]
fn goals_register_in_vanillas_order() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:phantom", AT);
    let ai = mob(&mut world, id).ai.as_deref().unwrap();
    let names: Vec<(i32, &str)> = ai
        .goals
        .goals
        .iter()
        .map(|w| (w.priority, w.goal.java_name()))
        .collect();
    assert_eq!(
        names,
        [
            (1, "PhantomAttackStrategyGoal"),
            (2, "PhantomSweepAttackGoal"),
            (3, "PhantomCircleAroundAnchorGoal")
        ]
    );
    let targets: Vec<(i32, &str)> = ai
        .targets
        .goals
        .iter()
        .map(|w| (w.priority, w.goal.java_name()))
        .collect();
    assert_eq!(targets, [(1, "PhantomAttackPlayerTargetGoal")]);
    let flags: Vec<u8> = ai.goals.goals.iter().map(|w| w.goal.flags()).collect();
    assert_eq!(flags, [0, 1, 1]);
}

// =============================================================================================
// Circling
// =============================================================================================

#[test]
fn circling_draws_the_orbit_and_aims_around_the_anchor() {
    let mut h = harness();
    fields(&mut h.world, h.id).anchor = Some(BlockPos::new(0, 110, 0));
    h.world.context().entity_random.set_seed(5);
    let mut goal = PhantomGoal::CircleAroundAnchor {
        angle: 0.0,
        distance: 0.0,
        height: 0.0,
        clockwise: 0.0,
    };
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    let mut e = JavaRandom::new(5);
    let distance = 5.0 + e.next_float() * 10.0;
    let height = -4.0 + e.next_float() * 9.0;
    let clockwise = if e.next_boolean() { 1.0_f32 } else { -1.0 };
    let PhantomGoal::CircleAroundAnchor {
        angle,
        distance: d,
        height: hgt,
        clockwise: c,
    } = goal.clone()
    else {
        unreachable!()
    };
    assert_eq!((d, hgt, c), (distance, height, clockwise));
    assert!((angle - clockwise * 15.0_f32.to_radians()).abs() < 1e-5);
    let target = fields(&mut h.world, h.id).move_target;
    let horizontal = (target.x * target.x + target.z * target.z).sqrt();
    assert!((horizontal - f64::from(distance)).abs() < 1e-3);
    assert_eq!(target.y, 110.0 + f64::from(-4.0_f32 + height));
    assert_eq!(h.world.context().entity_random.next_long(), e.next_long());
}

#[test]
fn circling_without_an_anchor_anchors_at_the_phantom() {
    let mut h = harness();
    assert_eq!(fields(&mut h.world, h.id).anchor, None);
    let mut goal = PhantomGoal::CircleAroundAnchor {
        angle: 0.0,
        distance: 5.0,
        height: 0.0,
        clockwise: 1.0,
    };
    h.run(|cx| goal.start(cx));
    assert_eq!(
        fields(&mut h.world, h.id).anchor,
        Some(BlockPos::new(0, 100, 0))
    );
}

#[test]
fn circling_near_the_ground_rises_and_under_a_roof_sinks() {
    // The floor at y 63 and a phantom hugging it, aiming below its feet: the height is raised
    // to at least 1 and a new point picked.
    let mut h = harness();
    base(&mut h.world, h.id).pos = Vec3::new(0.5, 64.0, 0.5);
    h.world.context().entities.moved(h.id);
    fields(&mut h.world, h.id).anchor = Some(BlockPos::new(0, 60, 0));
    fields(&mut h.world, h.id).move_target = Vec3::new(0.5, 50.0, 0.5);
    let mut goal = PhantomGoal::CircleAroundAnchor {
        angle: 0.0,
        distance: 5.0,
        height: -4.0,
        clockwise: 1.0,
    };
    h.world.context().entity_random.set_seed(77);
    h.run(|cx| goal.tick(cx));
    let PhantomGoal::CircleAroundAnchor { height, .. } = goal else {
        unreachable!()
    };
    assert!(height >= 1.0, "{height}");
    assert!(fields(&mut h.world, h.id).move_target.y > 50.0);
}

#[test]
fn circling_under_a_roof_sinks_the_height_and_repicks() {
    let mut h = harness();
    base(&mut h.world, h.id).pos = Vec3::new(0.5, 64.0, 0.5);
    h.world.context().entities.moved(h.id);
    h.world
        .put(BlockPos::new(0, 65, 0), fixture::state("stone"));
    fields(&mut h.world, h.id).anchor = Some(BlockPos::new(0, 60, 0));
    fields(&mut h.world, h.id).move_target = Vec3::new(0.5, 80.0, 0.5);
    let mut goal = PhantomGoal::CircleAroundAnchor {
        angle: 0.0,
        distance: 5.0,
        height: 4.0,
        clockwise: 1.0,
    };
    h.world.context().entity_random.set_seed(77);
    h.run(|cx| goal.tick(cx));
    let PhantomGoal::CircleAroundAnchor { height, .. } = goal else {
        unreachable!()
    };
    assert!(height <= -1.0, "{height}");
    assert!(fields(&mut h.world, h.id).move_target.y < 80.0);
}

/// Pinned draw order for one circling tick: the height gate (with its float on a hit), then
/// the radius gate, then the heading gate (with its float on a hit). A seed search drives
/// the real goal and a hand simulation of that order; any reordering changes the fields or
/// the stream position.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the pinned narrowing to single precision"
)]
fn circling_draws_in_height_radius_heading_order() {
    // Seed where the height and heading gates hit and the radius gate misses, so both
    // conditional floats are drawn between the three gate draws.
    let (seed, height_draw, heading_draw) = (0_i64..3_000_000)
        .find_map(|seed| {
            let mut sim = JavaRandom::new(seed);
            let height_hit = sim.next_int(175) == 0;
            let height_draw = if height_hit { sim.next_float() } else { 0.0 };
            let radius_hit = sim.next_int(125) == 0;
            let heading_hit = sim.next_int(225) == 0;
            let heading_draw = if heading_hit { sim.next_float() } else { 0.0 };
            if height_hit && !radius_hit && heading_hit {
                Some((seed, height_draw, heading_draw))
            } else {
                None
            }
        })
        .expect("a seed with the height and heading gates hitting");
    let mut h = harness();
    base(&mut h.world, h.id).pos = Vec3::new(0.5, 100.0, 0.5);
    h.world.context().entities.moved(h.id);
    fields(&mut h.world, h.id).anchor = Some(BlockPos::new(0, 110, 0));
    fields(&mut h.world, h.id).move_target = Vec3::new(20.5, 100.0, 0.5);
    let mut goal = PhantomGoal::CircleAroundAnchor {
        angle: 0.7,
        distance: 5.0,
        height: 0.0,
        clockwise: 1.0,
    };
    h.world.context().entity_random.set_seed(seed);
    h.run(|cx| goal.tick(cx));
    let PhantomGoal::CircleAroundAnchor {
        angle,
        distance,
        height,
        clockwise,
    } = goal
    else {
        unreachable!()
    };
    let expected_angle = heading_draw * 2.0 * std::f32::consts::PI
        + 1.0_f32 * 15.0 * (std::f64::consts::PI / 180.0) as f32;
    assert_eq!(height, -4.0 + height_draw * 9.0);
    assert_eq!(distance, 5.0);
    assert_eq!(clockwise, 1.0);
    assert_eq!(angle, expected_angle);
    // The stream sits exactly after the three gates and the two conditional floats:
    // no reselection path above drew anything.
    let mut sim = JavaRandom::new(seed);
    let _ = sim.next_int(175);
    let _ = sim.next_float();
    let _ = sim.next_int(125);
    let _ = sim.next_int(225);
    let _ = sim.next_float();
    assert_eq!(h.world.context().entity_random.state(), sim.state());
}

// =============================================================================================
// Attacking
// =============================================================================================

#[test]
fn the_scan_picks_the_highest_player_after_its_delay() {
    let mut h = harness();
    add_player(&mut h.world, 1, Vec3::new(0.5, 64.0, 0.5));
    add_player(&mut h.world, 2, Vec3::new(3.5, 80.0, 0.5));
    add_player(&mut h.world, 3, Vec3::new(0.5, 20.0, 0.5));
    let mut goal = PhantomGoal::AttackPlayerTarget {
        next_scan_tick: crate::entity::ai::goal::reduced_tick_delay(20),
    };
    // Ten idle calls, then a scan.
    for _ in 0..10 {
        assert!(!h.run(|cx| goal.can_use(cx)));
    }
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(
        mob(&mut h.world, h.id).mob.target,
        Some(EntityRef::Player(2))
    );
    // The next scan is 30 calls away.
    let PhantomGoal::AttackPlayerTarget { next_scan_tick } = goal else {
        unreachable!()
    };
    assert_eq!(next_scan_tick, 30);
}

#[test]
fn the_scan_skips_players_that_are_not_insomniacs() {
    let mut h = harness();
    // Paper's `phantoms-only-attack-insomniacs`: 71 999 ticks since rest is not enough.
    let mut rested = PlayerFacts::standing(1, Vec3::new(0.5, 64.0, 0.5));
    rested.time_since_rest = 71_999;
    h.world.add_player(rested);
    let mut goal = PhantomGoal::AttackPlayerTarget { next_scan_tick: 0 };
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(mob(&mut h.world, h.id).mob.target, None);
    // The highest player is rested, the lower one an insomniac: the lower one is picked.
    let mut high = PlayerFacts::standing(2, Vec3::new(2.5, 80.0, 0.5));
    high.time_since_rest = 0;
    h.world.add_player(high);
    add_player(&mut h.world, 3, Vec3::new(0.5, 70.0, 0.5));
    let mut goal = PhantomGoal::AttackPlayerTarget { next_scan_tick: 0 };
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(
        mob(&mut h.world, h.id).mob.target,
        Some(EntityRef::Player(3))
    );
}

#[test]
fn the_scan_ignores_players_out_of_range_creative_and_spectators() {
    let mut h = harness();
    add_player(&mut h.world, 1, Vec3::new(0.5, 20.0, 0.5));
    let mut creative = PlayerFacts::standing(2, Vec3::new(2.5, 90.0, 0.5));
    creative.game_mode = GameMode::Creative;
    h.world.add_player(creative);
    let mut spectator = PlayerFacts::standing(3, Vec3::new(4.5, 90.0, 0.5));
    spectator.spectator = true;
    spectator.game_mode = GameMode::Spectator;
    h.world.add_player(spectator);
    let mut goal = PhantomGoal::AttackPlayerTarget { next_scan_tick: 0 };
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(mob(&mut h.world, h.id).mob.target, None);
}

#[test]
fn the_strategy_anchors_above_the_target_then_swoops_after_five_ticks() {
    let mut h = harness();
    add_player(&mut h.world, 1, Vec3::new(0.5, 64.0, 0.5));
    mob(&mut h.world, h.id).mob.target = Some(EntityRef::Player(1));
    fields(&mut h.world, h.id).anchor = Some(BlockPos::new(0, 105, 0));
    h.world.context().entity_random.set_seed(11);
    let mut goal = PhantomGoal::AttackStrategy { next_sweep_tick: 0 };
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    let mut e = JavaRandom::new(11);
    let above = 20 + e.next_int(20);
    assert_eq!(
        fields(&mut h.world, h.id).anchor,
        Some(BlockPos::new(0, 64 + above, 0))
    );
    assert_eq!(fields(&mut h.world, h.id).phase, AttackPhase::Circle);
    // Four ticks count down; the fifth swoops: a new anchor, `(8 + nextInt(4)) × 20` halved
    // ticks and the swoop sound's pitch draw.
    for _ in 0..4 {
        h.run(|cx| goal.tick(cx));
    }
    assert_eq!(fields(&mut h.world, h.id).phase, AttackPhase::Circle);
    h.run(|cx| goal.tick(cx));
    assert_eq!(fields(&mut h.world, h.id).phase, AttackPhase::Swoop);
    let above = 20 + e.next_int(20);
    let wait = ((8 + e.next_int(4)) * 20 + 1) / 2;
    let _ = e.next_float();
    assert_eq!(
        fields(&mut h.world, h.id).anchor,
        Some(BlockPos::new(0, 64 + above, 0))
    );
    let PhantomGoal::AttackStrategy { next_sweep_tick } = goal else {
        unreachable!()
    };
    assert_eq!(next_sweep_tick, wait);
    assert_eq!(h.world.context().entity_random.next_long(), e.next_long());
}

#[test]
fn the_anchor_is_never_below_the_sea_level() {
    let mut h = harness();
    h.world.context().environment.sea_level = 200;
    add_player(&mut h.world, 1, Vec3::new(0.5, 64.0, 0.5));
    mob(&mut h.world, h.id).mob.target = Some(EntityRef::Player(1));
    fields(&mut h.world, h.id).anchor = Some(BlockPos::new(0, 105, 0));
    let mut goal = PhantomGoal::AttackStrategy { next_sweep_tick: 0 };
    h.run(|cx| goal.start(cx));
    assert_eq!(
        fields(&mut h.world, h.id).anchor,
        Some(BlockPos::new(0, 201, 0))
    );
}

#[test]
fn stopping_the_strategy_lifts_the_anchor_over_the_ground() {
    let mut h = harness();
    fields(&mut h.world, h.id).anchor = Some(BlockPos::new(0, 150, 0));
    h.world.context().entity_random.set_seed(3);
    let mut goal = PhantomGoal::AttackStrategy { next_sweep_tick: 0 };
    h.run(|cx| goal.stop(cx));
    let mut e = JavaRandom::new(3);
    let above = 10 + e.next_int(20);
    // The memory world has no height map past its created chunk: the block over the stone
    // floor (the column's first free y, 64) plus the draw.
    let anchor = fields(&mut h.world, h.id).anchor.unwrap();
    assert_eq!(anchor.y, 64 + above);
    // With no anchor nothing is drawn.
    let mut other = harness();
    other.world.context().entity_random.set_seed(3);
    other.run(|cx| goal.stop(cx));
    assert_eq!(
        other.world.context().entity_random.next_long(),
        JavaRandom::new(3).next_long()
    );
}

#[test]
fn the_sweep_hits_on_contact_and_circles_again() {
    let mut h = harness();
    add_player(&mut h.world, 1, Vec3::new(0.5, 100.0, 0.5));
    mob(&mut h.world, h.id).mob.target = Some(EntityRef::Player(1));
    fields(&mut h.world, h.id).phase = AttackPhase::Swoop;
    let mut goal = PhantomGoal::SweepAttack {
        is_scared_of_cat: false,
        cat_search_tick: 0,
    };
    assert!(h.run(|cx| goal.can_use(cx)));
    assert!(h.run(|cx| goal.can_continue(cx)));
    h.run(|cx| goal.tick(cx));
    assert_eq!(fields(&mut h.world, h.id).phase, AttackPhase::Circle);
    let events = h.world.context().events.take_level_events_from(0);
    assert!(
        events
            .iter()
            .any(|(event, _, _)| *event == phantom::SWOOP_HIT_LEVEL_EVENT),
        "{events:?}"
    );
    // Not swooping any more: the goal ends.
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert!(!h.run(|cx| goal.can_continue(cx)));
    h.run(|cx| goal.stop(cx));
    assert_eq!(mob(&mut h.world, h.id).mob.target, None);
}

#[test]
fn the_sweep_flies_at_the_targets_middle_and_gives_up_when_hurt_or_blocked() {
    let mut h = harness();
    add_player(&mut h.world, 1, Vec3::new(20.5, 64.0, 0.5));
    mob(&mut h.world, h.id).mob.target = Some(EntityRef::Player(1));
    fields(&mut h.world, h.id).phase = AttackPhase::Swoop;
    let mut goal = PhantomGoal::SweepAttack {
        is_scared_of_cat: false,
        cat_search_tick: 0,
    };
    h.run(|cx| goal.tick(cx));
    let aim = fields(&mut h.world, h.id).move_target;
    assert_eq!((aim.x, aim.z), (20.5, 0.5));
    assert!((aim.y - 64.9).abs() < 1e-6, "{}", aim.y);
    assert_eq!(fields(&mut h.world, h.id).phase, AttackPhase::Swoop);
    base(&mut h.world, h.id).horizontal_collision = true;
    h.run(|cx| goal.tick(cx));
    assert_eq!(fields(&mut h.world, h.id).phase, AttackPhase::Circle);
    fields(&mut h.world, h.id).phase = AttackPhase::Swoop;
    base(&mut h.world, h.id).horizontal_collision = false;
    mob(&mut h.world, h.id).living.hurt_time = 5;
    h.run(|cx| goal.tick(cx));
    assert_eq!(fields(&mut h.world, h.id).phase, AttackPhase::Circle);
}

#[test]
fn the_sweep_ends_for_a_creative_or_missing_target() {
    let mut h = harness();
    let mut creative = PlayerFacts::standing(1, Vec3::new(0.5, 64.0, 0.5));
    creative.game_mode = GameMode::Creative;
    h.world.add_player(creative);
    fields(&mut h.world, h.id).phase = AttackPhase::Swoop;
    mob(&mut h.world, h.id).mob.target = Some(EntityRef::Player(1));
    let mut goal = PhantomGoal::SweepAttack {
        is_scared_of_cat: false,
        cat_search_tick: 0,
    };
    assert!(!h.run(|cx| goal.can_continue(cx)));
    mob(&mut h.world, h.id).mob.target = None;
    assert!(!h.run(|cx| goal.can_continue(cx)));
}

// =============================================================================================
// Controls and travel
// =============================================================================================

fn control(h: &mut Harness) {
    h.run(|cx| {
        let mut moves = MoveControl::default();
        let mut jump = JumpControl::default();
        assert!(phantom::move_control_tick(
            cx.mob, &mut moves, &mut jump, true
        ));
    });
}

#[test]
fn the_move_control_turns_four_degrees_and_eases_its_speed() {
    let mut h = harness();
    base(&mut h.world, h.id).pos = Vec3::new(0.5, 64.0, 0.5);
    base(&mut h.world, h.id).yaw = 0.0;
    fields(&mut h.world, h.id).move_target = Vec3::new(10.5, 64.0, 0.5);
    control(&mut h);
    assert_eq!(base(&mut h.world, h.id).yaw, -4.0);
    assert_eq!(mob(&mut h.world, h.id).mob.body.body_yaw, -4.0);
    assert_eq!(fields(&mut h.world, h.id).move_speed, 0.125);
    let motion = base(&mut h.world, h.id).motion;
    assert!(motion.x > 0.0 && motion.x < 0.01, "{motion:?}");
    assert_eq!(motion.z, 0.0);
    // Facing the target (yaw −90 is +x) it speeds up towards 1.8.
    for _ in 0..80 {
        control(&mut h);
    }
    assert!((base(&mut h.world, h.id).yaw + 90.0).abs() < 1e-3);
    assert!(fields(&mut h.world, h.id).move_speed > 0.5);
    assert!(base(&mut h.world, h.id).motion.x > 0.1);
}

#[test]
fn the_move_control_turns_around_after_a_collision_and_idles_on_its_target() {
    let mut h = harness();
    base(&mut h.world, h.id).pos = Vec3::new(0.5, 64.0, 0.5);
    fields(&mut h.world, h.id).move_target = Vec3::new(0.5, 70.0, 0.5);
    fields(&mut h.world, h.id).move_speed = 1.0;
    base(&mut h.world, h.id).horizontal_collision = true;
    base(&mut h.world, h.id).yaw = 10.0;
    control(&mut h);
    // Straight up: no horizontal distance, so the control only turned and reset the speed.
    assert_eq!(base(&mut h.world, h.id).yaw, 190.0);
    assert_eq!(fields(&mut h.world, h.id).move_speed, 0.1);
    assert_eq!(base(&mut h.world, h.id).motion, Vec3::ZERO);
}

/// With a diagonal, climbing marker the turn, pace, pitch and blended motion are pinned
/// bit for bit: each arithmetic grouping and the float narrowing points matter.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the pinned narrowing to single precision"
)]
fn the_move_control_pins_its_float_grouping_on_a_climb() {
    let mut h = harness();
    base(&mut h.world, h.id).pos = Vec3::new(0.5, 64.0, 0.5);
    base(&mut h.world, h.id).yaw = 0.0;
    fields(&mut h.world, h.id).move_target = Vec3::new(10.5, 68.0, 8.5);
    fields(&mut h.world, h.id).move_speed = 0.7;
    // Pinned groupings, step by step.
    let (ox, oy, oz) = (10.0_f64, 4.0_f64, 8.0_f64);
    let flat0 = (ox * ox + oz * oz).sqrt();
    let taper = 1.0 - (oy * f64::from(0.7_f32)).abs() / flat0;
    let (sx, sz) = (ox * taper, oz * taper);
    let flat = (sx * sx + sz * sz).sqrt();
    let full = (sx * sx + sz * sz + oy * oy).sqrt();
    let stem = crate::util::mth::atan2(sz, sx) as f32;
    let deg = 180.0_f32 / std::f32::consts::PI;
    let from_side = crate::entity::ai::control::wrap_degrees(90.0_f32);
    let to_side = crate::entity::ai::control::wrap_degrees(stem * deg);
    let heading = super::approach_degrees(from_side, to_side, 4.0) - 90.0;
    let pace = if crate::entity::ai::control::degrees_difference(0.0, heading).abs() < 3.0 {
        super::approach(0.7, 1.8, 0.005 * (1.8 / 0.7))
    } else {
        super::approach(0.7, 0.2, 0.025)
    };
    let nose = (-(crate::util::mth::atan2(-oy, flat) * f64::from(deg))) as f32;
    let to_rad = (std::f64::consts::PI / 180.0) as f32;
    let along = heading + 90.0;
    let tx = f64::from(pace * crate::util::mth::cos(along * to_rad)) * (sx / full).abs();
    let tz = f64::from(pace * crate::util::mth::sin(along * to_rad)) * (sz / full).abs();
    let ty = f64::from(pace * crate::util::mth::sin(nose * to_rad)) * (oy / full).abs();
    control(&mut h);
    assert_eq!(base(&mut h.world, h.id).yaw, heading);
    assert_eq!(mob(&mut h.world, h.id).mob.body.body_yaw, heading);
    assert_eq!(base(&mut h.world, h.id).pitch, nose);
    assert_eq!(fields(&mut h.world, h.id).move_speed, pace);
    assert_eq!(
        base(&mut h.world, h.id).motion,
        Vec3::new(
            0.0 + (tx - 0.0) * 0.2,
            0.0 + (ty - 0.0) * 0.2,
            0.0 + (tz - 0.0) * 0.2
        )
    );
}

#[test]
fn travel_moves_by_the_motion_and_drags_it() {
    let mut h = harness();
    base(&mut h.world, h.id).pos = Vec3::new(0.5, 80.0, 0.5);
    base(&mut h.world, h.id).motion = Vec3::new(0.1, 0.05, -0.2);
    let mob_ref = mob(&mut h.world, h.id);
    assert!(phantom::overrides_travel(mob_ref));
    assert!(phantom::travel(&mut h.world, h.id).is_none());
    let b = base(&mut h.world, h.id);
    assert_eq!(b.pos, Vec3::new(0.6, 80.05, 0.3));
    let drag = f64::from(0.91_f32);
    assert_eq!(b.motion, Vec3::new(0.1 * drag, 0.05 * drag, -0.2 * drag));
}

#[test]
fn a_whole_tick_flies_without_gravity_and_keeps_the_yaw_on_the_body() {
    let mut h = harness();
    fields(&mut h.world, h.id).anchor = Some(BlockPos::new(0, 100, 0));
    base(&mut h.world, h.id).motion = Vec3::new(0.0, 0.0, 0.0);
    let mut players = NoPlayers;
    for _ in 0..40 {
        crate::entity::mob::tick::tick(&mut h.world, &mut players, h.id);
    }
    let b = base(&mut h.world, h.id);
    // Nothing pulls it down: it circles near its altitude.
    assert!(b.pos.y > 90.0, "{:?}", b.pos);
    let body = mob(&mut h.world, h.id).mob.body;
    let yaw = base(&mut h.world, h.id).yaw;
    assert_eq!(body.body_yaw, yaw);
    // The look control does nothing, so the pitch is the move control's alone.
    assert!(base(&mut h.world, h.id).pitch.abs() <= 90.0);
}

// =============================================================================================
// Burning
// =============================================================================================

fn sunburn(h: &mut Harness, calls: usize) {
    for _ in 0..calls {
        h.mob(crate::entity::mob::tick::sunburn);
    }
}

#[test]
fn a_phantom_burns_by_day_unless_paper_says_not() {
    let mut h = harness();
    h.world.context().environment.monsters_burn = true;
    h.world.context().entity_random.set_seed(3);
    sunburn(&mut h, 400);
    assert_eq!(base(&mut h.world, h.id).remaining_fire_ticks, 160);

    let mut h = harness();
    h.world.context().environment.monsters_burn = true;
    fields(&mut h.world, h.id).should_burn_in_day = false;
    h.world.context().entity_random.set_seed(3);
    sunburn(&mut h, 400);
    assert!(base(&mut h.world, h.id).remaining_fire_ticks <= 0);
    assert_eq!(
        h.world.context().entity_random.next_long(),
        JavaRandom::new(3).next_long()
    );
}

// =============================================================================================
// The oracle
// =============================================================================================

fn sha16(line: &str) -> String {
    Sha256::digest(line.as_bytes())[..8]
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// The phantom's `A`, `S` and `P` lines hash to `mobdata_c1.digest`.
#[test]
fn m11c1_ph_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    let expected = oracle_c1::entries(oracle_c1::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, hash) in &expected {
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"phantom") {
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
        if &digest(&line) != hash {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 37, "A, 18 S and 18 P lines");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn placement_name(placement: Placement) -> &'static str {
    match placement {
        Placement::NoRestrictions => "no_restrictions",
        Placement::InWater => "in_water",
        Placement::InLava => "in_lava",
        Placement::OnGround => "on_ground",
    }
}

fn heightmap_name(kind: plank_world::HeightmapKind) -> &'static str {
    match kind {
        plank_world::HeightmapKind::OceanFloor => "OCEAN_FLOOR",
        _ => "MOTION_BLOCKING_NO_LEAVES",
    }
}

fn spawn_world(f: &fixture::Fixture) -> MemoryWorld {
    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    for x in (0..=192).step_by(16) {
        for z in (0..=160).step_by(16) {
            let pos = BlockPos::new(x, 0, z);
            if world.state(pos) == 0 {
                world.put(pos, 0);
            }
        }
    }
    world.fill_biome(id);
    world.set_sea_level(-63);
    world.light_all();
    let context = world.context();
    context.environment.difficulty = 2;
    context.environment.day_time = 18_000;
    context.environment.sky_darken = 11;
    world
}

/// The phantom's `R` lines in every `c1s_` fixture hash to `spawn_c1.digest`: no placement
/// restriction, `Mob.checkMobSpawnRules`, the obstruction, and the draws.
#[test]
fn m11c1_ph_spawn_lines_match_the_oracle() {
    let digest = oracle_c1::entries(oracle_c1::SPAWN);
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(oracle_c1::SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("c1s_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            for seed in [0_i64, 1] {
                let key = format!("R {} {idx} phantom {seed}", f.name);
                let Some(hash) = digest.get(&key) else {
                    continue;
                };
                let pos = BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
                let type_id = ty("phantom");
                let entity = spawn::create(
                    &mut world,
                    type_id,
                    Vec3::new(
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y),
                        f64::from(pos.z) + 0.5,
                    ),
                );
                world.context().random = LegacyRandom::new(seed);
                world.context().entity_random = JavaRandom::new(seed + 1000);
                let placement = placement_for(type_id);
                let position = check_position(&world, type_id, placement, pos);
                let mut l = std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
                let type_rule = check_type_rule(&world, type_id, SpawnReason::Natural, pos, &mut l);
                let mob_rule = check_mob_rule(&world, &entity, SpawnReason::Natural, &mut l);
                world.context().random = l;
                let obstruction = check_obstruction(&world, &entity);
                let line = format!(
                    "R {} {idx} phantom {seed} pos={},{},{} place={} height={} ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
                    f.name,
                    cell.0,
                    cell.1,
                    cell.2,
                    placement_name(placement),
                    heightmap_name(heightmap_for(type_id, placement)),
                    world.context().random.next_long(),
                    world.context().entity_random.next_long()
                );
                checked += 1;
                if &sha16(&line) != hash {
                    failures.push(line);
                }
            }
        }
    }
    assert!(checked >= 20, "{checked} lines checked");
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The phantom's trace (`c1t_flat` case 5) against the oracle. The oracle's blaze and ghast
/// cases before it threw fireballs that took entity ids Plank does not create yet, so the mob
/// has the other id parity: it is run with one extra id, which sets the alternate goal ticks
/// (`tickCount + id` odd) where the oracle's are.
#[test]
fn m11c1_ph_trace_matches_the_oracle() {
    let script = oracle_c1::script_of("c1t_");
    let expected = oracle_c1::entries(oracle_c1::TRACE);
    let lines = crate::entity::mob::trace::run_case_with_ids(&[script.as_str()], "c1t_flat", 5, 1);
    assert_eq!(lines.len(), 81);
    let first = lines
        .iter()
        .enumerate()
        .find(|(tick, line)| fixture::sha16(line) != expected[&format!("c1t_flat:5:{tick}")]);
    assert_eq!(first, None, "the first tick that differs");
}

/// 26.4 `PhantomSweepAttackGoal.tick`: the phase turns to circling first, then the hit and
/// the 1039 level event need line of sight to the target; 26.3 hits without it.
#[test]
fn the_sweep_needs_line_of_sight_in_26_4() {
    use plank_data::{GameVersion, game_data};

    for (version, hits) in [(GameVersion::V26_3, true), (GameVersion::V26_4, false)] {
        game_data::with_version(version, || {
            let mut h = harness();
            add_player(&mut h.world, 1, AT);
            // A stone block between the phantom's eye and the player's eye.
            h.world.put(
                BlockPos::new(0, 101, 0),
                plank_data::blocks::default_state("minecraft:stone").unwrap(),
            );
            mob(&mut h.world, h.id).mob.target = Some(EntityRef::Player(1));
            fields(&mut h.world, h.id).phase = AttackPhase::Swoop;
            let mut goal = PhantomGoal::SweepAttack {
                is_scared_of_cat: false,
                cat_search_tick: 0,
            };
            h.run(|cx| goal.tick(cx));
            assert_eq!(
                fields(&mut h.world, h.id).phase,
                AttackPhase::Circle,
                "{version:?}: the phase turns either way"
            );
            let events = h.world.context().events.take_level_events_from(0);
            let played = events
                .iter()
                .any(|(event, _, _)| *event == phantom::SWOOP_HIT_LEVEL_EVENT);
            assert_eq!(played, hits, "{version:?} {events:?}");
        });
    }
}
