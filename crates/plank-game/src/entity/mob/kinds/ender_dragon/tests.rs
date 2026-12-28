//! DE tests: the dragon's oracle trace (the holding pattern and the landing approach of the
//! first 400 ticks), its parts, NBT and phase machine.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::large_types_passed_by_value,
    reason = "test data"
)]

use super::*;
use crate::entity::EntityRef;
use crate::entity::ai::oracle_c2;
use crate::entity::ai::path::fixture::{self, Bench};
use crate::util::java_random::JavaRandom;
use plank_types::{BlockPos, Vec3};

/// The trace's case index of the ender dragon in `c2t_flat`.
const DRAGON_CASE: usize = 3;
/// The game time the dragon case starts at: the oracle's warm-up (11) plus the 480 ticks of
/// the breeze, warden and wither cases before it.
const DRAGON_START_TIME: i64 = 11 + 120 + 120 + 240;
/// The entities created before the dragon in the fixture (the breeze, the warden and its
/// dummy, the wither), which take ids in the oracle.
const ENTITIES_BEFORE: u32 = 4;

/// The world of the `c2t_flat` fixture with the oracle's flat ground under the exit portal:
/// the trace world has the fixture only, so a block at the podium's column reproduces the
/// heightmap (−60) the oracle's superflat level has there.
fn dragon_world() -> (fixture::Fixture, crate::world::memory::MemoryWorld) {
    let script = oracle_c2::script_of("c2t_");
    let fixture = fixture::parse(&script)
        .into_iter()
        .find(|f| f.name == "c2t_flat")
        .expect("the c2t_flat fixture");
    let mut bench = Bench::new();
    bench.build(&fixture);
    let mut world = bench.world;
    world.set_game_time(DRAGON_START_TIME);
    for _ in 0..ENTITIES_BEFORE {
        world.context_ref().entity_ids.next();
    }
    world.put(BlockPos::new(0, -61, 0), fixture::state("stone"));
    (fixture, world)
}

/// The dragon's trace against the c2 oracle: every one of the 400 lines.
#[test]
fn m11c2_de_dragon_trace_matches_the_oracle() {
    let (fixture, world) = dragon_world();
    let lines = crate::entity::mob::trace::run_in(world, &fixture, DRAGON_CASE);
    assert_eq!(lines.len(), 401, "the trace prints tick 0 and 400 steps");
    let expected = oracle_c2::entries(oracle_c2::TRACE);
    let diverged: Vec<(usize, String)> = lines
        .into_iter()
        .enumerate()
        .filter(|(tick, line)| {
            expected.get(&format!("c2t_flat:{DRAGON_CASE}:{tick}")) != Some(&fixture::sha16(line))
        })
        .collect();
    assert!(
        diverged.is_empty(),
        "first divergence at tick {}:\n{}",
        diverged.first().map_or(0, |(tick, _)| *tick),
        diverged
            .first()
            .map_or_else(String::new, |(_, line)| line.clone())
    );
}

/// The parts are created on the first tick, eight dense ids after the dragon's.
#[test]
fn m11c2_de_parts_are_dense_after_the_parent() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let parent = world.add_mob("minecraft:ender_dragon", Vec3::new(0.5, 64.0, 0.5));
    assert!(parts::ensure(&mut world, parent));
    // The level reserved the eight ids after the parent's.
    let ids: Vec<i32> = {
        let entity = world.context_ref().entities.get(parent).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
            panic!("not a mob")
        };
        mob.mob.parts.as_ref().unwrap().ids().collect()
    };
    assert_eq!(ids, (parent + 1..=parent + 8).collect::<Vec<_>>());
}

/// The NBT round trip: the phase, the death timer and the sitting damage.
#[test]
fn m11c2_de_nbt_round_trip() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let mut data = EnderDragonData::default();
    assert_eq!(data.phase(), phases::DragonPhase::Hovering);
    data.phases
        .set_phase(&mut world, phases::DragonPhase::Landing);
    data.death_time = 42;
    data.sitting_damage_received = 12.5;
    let mut out = plank_nbt::Compound::new();
    data.save(&mut out);
    let mut loaded = EnderDragonData::default();
    loaded.load(&out);
    assert_eq!(loaded.phase(), phases::DragonPhase::Landing);
    assert_eq!(loaded.death_time, 42);
    assert_eq!(loaded.sitting_damage_received, 12.5);
    assert_eq!(
        KEYS,
        &["DragonPhase", "DragonDeathTime", "sitting_damage_received"]
    );
}

/// The phase names round trip through the trace option's spelling.
#[test]
fn m11c2_de_phase_ids_and_names() {
    for id in 0..phases::PHASE_COUNT {
        let id = i32::try_from(id).unwrap();
        let phase = phases::DragonPhase::from_id(id);
        assert_eq!(phase.id(), id);
        assert_eq!(phases::DragonPhase::by_name(phase.name()), Some(phase));
    }
    assert_eq!(
        phases::DragonPhase::from_id(99),
        phases::DragonPhase::HoldingPattern
    );
}

/// The boss bar: pink, progress, music and fog, no darken.
#[test]
fn m11c2_de_boss_bar_is_pink_with_music_and_fog() {
    let event = boss::boss_bar(7);
    assert_eq!(event.color(), crate::entity::boss_bar::BossBarColor::Pink);
    assert_eq!(
        event.overlay(),
        crate::entity::boss_bar::BossBarOverlay::Progress
    );
    assert!(event.play_boss_music());
    assert!(event.create_world_fog());
    assert!(!event.darken_screen());
    assert_eq!(boss::progress(100.0, 200.0), 0.5);
    assert_eq!(boss::progress(100.0, 0.0), 0.0);
}

/// The flight graph builds the three rings at Y 73 in a flat world and finds the closest node
/// from index 12.
#[test]
fn m11c2_de_flight_graph_and_closest_node() {
    let mut world = crate::world::memory::MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), fixture::state("stone"));
    let mut nodes = flight::DragonNodes::default();
    nodes.build(&world);
    assert!(nodes.nodes.iter().all(|node| node.y == 73));
    assert_eq!(nodes.find_closest(76.5, 70.0, 76.5, 12), 13);
    // The same point from the whole graph: the outer ring is farther than ring 2 or 3.
    assert!((12..24).contains(&nodes.find_closest(76.5, 70.0, 76.5, 12)));
    let path = nodes
        .find_path(13, 12, None, 12)
        .expect("a path between ring 2 nodes");
    assert!(!path.nodes.is_empty());
}

/// On the unbuilt line graph (node `i` at `(i, 73, 0)`), slot 0 is outside the scan
/// range from 12, so the search falls back to the closest reached slot (12): the path
/// ends there, or at the extra final node when one was asked for.
#[test]
fn m11c2_de_route_falls_back_to_the_closest_reached_slot() {
    let coords = |path: &flight::DragonPath| {
        path.nodes
            .iter()
            .map(|node| (node.x, node.y, node.z))
            .collect::<Vec<_>>()
    };
    let mut nodes = flight::DragonNodes::default();
    let path = nodes
        .find_path(13, 0, None, 12)
        .expect("the closest reached slot still gives a path");
    assert_eq!(coords(&path), [(13, 73, 0), (12, 73, 0)]);
    assert_eq!(path.target, (12, 73, 0));
    let extra = flight::DragonNode::new(99, 80, 99);
    let path = nodes
        .find_path(13, 0, Some(extra.clone()), 12)
        .expect("the fallback carries the final node");
    assert_eq!(coords(&path), [(13, 73, 0), (12, 73, 0), (99, 80, 99)]);
    assert_eq!(path.target, (99, 80, 99));
    // On success the final node also hangs after the reached slot.
    let path = nodes
        .find_path(13, 12, Some(extra), 12)
        .expect("a direct neighbour is reached at once");
    assert_eq!(coords(&path), [(13, 73, 0), (12, 73, 0), (99, 80, 99)]);
    assert_eq!(path.target, (99, 80, 99));
    // With the scan range empty nothing is reached past the start.
    assert!(nodes.find_path(13, 12, None, 24).is_none());
}

/// The history ring: the first record fills every sample, then it rotates.
#[test]
fn m11c2_de_flight_history_ring() {
    let mut history = flight::DragonFlightHistory::default();
    assert_eq!(history.get(0), flight::HistorySample::default());
    history.record(70.0, 10.0);
    assert_eq!(history.get(0), flight::HistorySample { y: 70.0, yaw: 10.0 });
    assert_eq!(
        history.get(63),
        flight::HistorySample { y: 70.0, yaw: 10.0 }
    );
    history.record(71.0, 20.0);
    assert_eq!(history.get(0).y, 71.0);
    assert_eq!(history.get(1).y, 70.0);
}

/// The phase turn speed: the default slows with the horizontal speed; the landing phase does
/// not have the 0.7 factor.
#[test]
fn m11c2_de_turn_speeds() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let mut states = phases::PhaseStates::default();
    let still = Vec3::ZERO;
    assert_eq!(states.turn_speed(still), 0.7);
    states.set_phase(&mut world, phases::DragonPhase::Landing);
    assert_eq!(states.turn_speed(still), 1.0);
}

/// The holding phase flies a path and sets a target above a node.
#[test]
fn m11c2_de_holding_sets_a_target() {
    let mut world = crate::world::memory::MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), fixture::state("stone"));
    world.context().entity_random.set_seed(204);
    let mut nodes = flight::DragonNodes::default();
    nodes.build(&world);
    let history = flight::DragonFlightHistory::default();
    let mut body = body_at(Vec3::new(76.5, 70.0, 76.5));
    let mut holding = phases::holding::HoldingPhase::default();
    let mut cx = phases::PhaseCx {
        world: &mut world,
        id: 0,
        body: &mut body,
        history: &history,
        nodes: &mut nodes,
        fight: None,
        fight_origin: (0, 0, 0),
    };
    let outcome = holding.tick(&mut cx);
    assert_eq!(outcome, phases::PhaseOutcome::NONE);
    let target = holding.target.expect("a target");
    assert!(target.y >= 73.0 && target.y < 93.0);
    let path = holding.path.as_ref().expect("a path");
    assert!(!path.nodes.is_empty());
}

/// One holding-pattern gate run on a finished path, with two live crystals and a player
/// standing on the podium column (the scaled gap to that player floors to a bound of 2).
/// Returns the outcome, the direction after, the path target and length counter, the
/// steering target, the second path node, the node coordinates, the closest slot and the
/// stream state.
#[allow(clippy::type_complexity)]
fn holding_gate_run(
    seed: i64,
    clockwise_in: bool,
) -> (
    phases::PhaseOutcome,
    bool,
    Option<(i32, i32, i32)>,
    Option<usize>,
    Option<Vec3>,
    Option<(i32, i32, i32)>,
    Vec<(i32, i32, i32)>,
    usize,
    i64,
) {
    let mut world = crate::world::memory::MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), fixture::state("stone"));
    world.add_player(crate::world::PlayerFacts::standing(
        7,
        Vec3::new(0.5, 1.5, 0.5),
    ));
    world.context().entity_random.set_seed(seed);
    let mut nodes = flight::DragonNodes::default();
    nodes.build(&world);
    let coords = nodes
        .nodes
        .iter()
        .map(|node| (node.x, node.y, node.z))
        .collect::<Vec<_>>();
    let mut body = body_at(Vec3::new(76.5, 70.0, 76.5));
    let closest = nodes.find_closest(76.5, 70.0, 76.5, 0);
    let history = flight::DragonFlightHistory::default();
    let mut holding = phases::holding::HoldingPhase {
        path: Some(flight::DragonPath {
            nodes: vec![flight::DragonNode::new(0, 73, 0)],
            next: 1,
            target: (0, 73, 0),
        }),
        target: None,
        clockwise: clockwise_in,
    };
    let outcome = {
        let mut cx = phases::PhaseCx {
            world: &mut world,
            id: 0,
            body: &mut body,
            history: &history,
            nodes: &mut nodes,
            fight: Some(phases::DragonFightLink {
                alive_crystals: 2,
                previously_killed: false,
            }),
            fight_origin: (0, 0, 0),
        };
        holding.tick(&mut cx)
    };
    let second = holding
        .path
        .as_ref()
        .and_then(|path| path.nodes.get(1))
        .map(|node| (node.x, node.y, node.z));
    (
        outcome,
        holding.clockwise,
        holding.path.as_ref().map(|path| path.target),
        holding.path.as_ref().map(|path| path.next),
        holding.target,
        second,
        coords,
        closest,
        world.context().entity_random.state(),
    )
}

/// The holding gates draw in a fixed order with short circuit: the landing gate over the
/// crystal count, then (only with a player near the podium) the gap gate and the crystal
/// gate. The direction draw flips before the step, and the path advances before steering.
#[test]
fn m11c2_de_holding_gates_draw_in_order_and_flip_first() {
    let seed_landing = (0_i64..100_000)
        .find(|seed| JavaRandom::new(*seed).next_int(5) == 0)
        .expect("a landing seed");
    let (outcome, _, _, _, _, _, _, _, state) = holding_gate_run(seed_landing, false);
    assert_eq!(
        outcome,
        phases::PhaseOutcome::to(phases::DragonPhase::LandingApproach)
    );
    let mut sim = JavaRandom::new(seed_landing);
    assert_eq!(sim.next_int(5), 0);
    assert_eq!(state, sim.state());

    let seed_strafe_first = (0_i64..100_000)
        .find(|seed| {
            let mut sim = JavaRandom::new(*seed);
            sim.next_int(5) != 0 && sim.next_int(2) == 0
        })
        .expect("a first-gate strafe seed");
    let (outcome, _, _, _, _, _, _, _, state) = holding_gate_run(seed_strafe_first, false);
    assert_eq!(outcome.set, Some(phases::DragonPhase::StrafePlayer));
    assert_eq!(outcome.strafe_target, Some(EntityRef::Player(7)));
    let mut sim = JavaRandom::new(seed_strafe_first);
    let _ = sim.next_int(5);
    let _ = sim.next_int(2);
    assert_eq!(state, sim.state());

    let seed_strafe_second = (0_i64..100_000)
        .find(|seed| {
            let mut sim = JavaRandom::new(*seed);
            sim.next_int(5) != 0 && sim.next_int(2) != 0 && sim.next_int(4) == 0
        })
        .expect("a second-gate strafe seed");
    let (outcome, _, _, _, _, _, _, _, state) = holding_gate_run(seed_strafe_second, false);
    assert_eq!(outcome.set, Some(phases::DragonPhase::StrafePlayer));
    assert_eq!(outcome.strafe_target, Some(EntityRef::Player(7)));
    let mut sim = JavaRandom::new(seed_strafe_second);
    let _ = sim.next_int(5);
    let _ = sim.next_int(2);
    let _ = sim.next_int(4);
    assert_eq!(state, sim.state());

    let seed_flip = (0_i64..100_000)
        .find(|seed| {
            let mut sim = JavaRandom::new(*seed);
            sim.next_int(5) != 0
                && sim.next_int(2) != 0
                && sim.next_int(4) != 0
                && sim.next_int(8) == 0
        })
        .expect("a direction-flip seed");
    let (_outcome, clockwise, path_target, path_next, steer_target, second, coords, closest, _) =
        holding_gate_run(seed_flip, false);
    assert!(clockwise, "the direction draw flips before the step");
    let mut berth = i32::try_from(closest).unwrap();
    berth = berth.wrapping_add(6).wrapping_add(1);
    berth %= 12;
    if berth < 0 {
        berth += 12;
    }
    assert_eq!(path_target, Some(coords[usize::try_from(berth).unwrap()]));
    // Advanced once after the path was built and again when steering took its node.
    assert_eq!(path_next, Some(2));
    let second = second.expect("the steered node");
    let steer_target = steer_target.expect("a steering target");
    assert_eq!(steer_target.x, f64::from(second.0));
    assert_eq!(steer_target.z, f64::from(second.2));
    assert!(steer_target.y >= f64::from(second.1) && steer_target.y < f64::from(second.1) + 20.0);
}

/// The constructor draws nothing from `E` (the parts take entity ids, not randoms).
#[test]
fn m11c2_de_constructor_draws_nothing() {
    let mut ai = crate::entity::ai::MobAi::default();
    let mut random = JavaRandom::new(1);
    constructor_draws(&mut ai, &mut random);
    assert_eq!(
        random.next_int_unbounded(),
        JavaRandom::new(1).next_int_unbounded()
    );
}

// =============================================================================================
// Helpers
// =============================================================================================

/// A dragon body at `pos`, everything else neutral.
fn body_at(pos: Vec3) -> phases::DragonBody {
    phases::DragonBody {
        pos,
        motion: Vec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
        health: 200.0,
        max_health: 200.0,
        tick_count: 0,
        hurt_time: 0,
        y_rot_a: 0.0,
        head_pos: pos,
    }
}

/// The stored mob `id`, mutably.
fn mob_mut(world: &mut crate::world::memory::MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

/// The stored mob `id`.
fn mob(world: &crate::world::memory::MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

/// A stored end crystal at `pos`.
fn static_crystal(world: &mut crate::world::memory::MemoryWorld, pos: Vec3) -> i32 {
    let type_id = crate::entity::types::type_id("minecraft:end_crystal").unwrap();
    let info = crate::entity::types::info(type_id).unwrap();
    let id = world.context().entity_ids.next();
    let base = crate::entity::EntityBase::new(
        id,
        0x8000 + u128::from(id.unsigned_abs()),
        type_id,
        pos,
        info.width,
        info.height,
    );
    let entity = crate::entity::Entity {
        base,
        kind: crate::entity::EntityKind::Static(crate::entity::static_entity::StaticEntity {
            raw: plank_nbt::Compound::new(),
        }),
    };
    crate::entity::add_fresh_entity(world, entity)
}

/// A stored projectile of `name` at `pos`.
fn stored_projectile(world: &mut crate::world::memory::MemoryWorld, name: &str, pos: Vec3) -> i32 {
    let type_id = crate::entity::types::type_id(name).unwrap();
    let info = crate::entity::types::info(type_id).unwrap();
    let id = world.context().entity_ids.next();
    let mut base = crate::entity::EntityBase::new(
        id,
        0x7000 + u128::from(id.unsigned_abs()),
        type_id,
        pos,
        info.width,
        info.height,
    );
    base.motion = Vec3::new(0.0, 0.0, 1.0);
    let entity = crate::entity::Entity {
        base,
        kind: crate::entity::EntityKind::Projectile(Box::new(
            crate::entity::projectile::Projectile::for_type(name).unwrap(),
        )),
    };
    crate::entity::add_fresh_entity(world, entity)
}

/// A stored arrow at `pos`.
fn arrow(world: &mut crate::world::memory::MemoryWorld, pos: Vec3) -> i32 {
    stored_projectile(world, "minecraft:arrow", pos)
}

/// The dragon's phase states with a context over a fresh world.
struct PhaseHarness {
    world: crate::world::memory::MemoryWorld,
    nodes: flight::DragonNodes,
    history: flight::DragonFlightHistory,
    body: phases::DragonBody,
    states: phases::PhaseStates,
}

impl PhaseHarness {
    fn new(pos: Vec3) -> Self {
        let mut nodes = flight::DragonNodes::default();
        let world = crate::world::memory::MemoryWorld::new();
        nodes.build(&world);
        Self {
            world,
            nodes,
            history: flight::DragonFlightHistory::default(),
            body: body_at(pos),
            states: phases::PhaseStates::default(),
        }
    }

    fn tick(&mut self) {
        let mut cx = phases::PhaseCx {
            world: &mut self.world,
            id: 0,
            body: &mut self.body,
            history: &self.history,
            nodes: &mut self.nodes,
            fight: None,
            fight_origin: (0, 0, 0),
        };
        self.states.tick(&mut cx);
    }

    fn set_phase(&mut self, phase: phases::DragonPhase) {
        self.states.set_phase(&mut self.world, phase);
    }
}

// =============================================================================================
// The record, attributes and codec
// =============================================================================================

/// The generated data gives the dragon its vanilla attributes: 200 health and camera
/// distance 16 (the only two `createAttributes` adds).
#[test]
fn m11c2_de_attributes_are_vanilla() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    let living = &mob(&world, id).living;
    assert_eq!(living.attributes.value("minecraft:max_health"), 200.0);
    assert_eq!(living.attributes.value("minecraft:camera_distance"), 16.0);
}

/// The mob codec writes the three dragon keys and reads them back.
#[test]
fn m11c2_de_mob_codec_round_trip() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    record::set_phase(&mut world, id, phases::DragonPhase::Landing);
    {
        let dragon = mob_mut(&mut world, id);
        let crate::entity::mob::species::Species::EnderDragon(data) = &mut dragon.species else {
            panic!("not a dragon")
        };
        data.death_time = 7;
        data.sitting_damage_received = 3.5;
    }
    let entity = world.context_ref().entities.get(id).unwrap().clone();
    let out = crate::entity::nbt::encode(&entity).unwrap();
    let mut e = JavaRandom::new(1);
    let decoded = crate::entity::nbt::decode_with(&out, &mut e);
    let crate::entity::nbt::Decoded::Record(decoded) = decoded else {
        panic!("the dragon stayed opaque")
    };
    let crate::entity::EntityKind::Mob(loaded) = &decoded.kind else {
        panic!("not a mob")
    };
    let crate::entity::mob::species::Species::EnderDragon(data) = &loaded.species else {
        panic!("not a dragon")
    };
    assert_eq!(data.phase(), phases::DragonPhase::Landing);
    assert_eq!(data.death_time, 7);
    assert_eq!(data.sitting_damage_received, 3.5);
}

// =============================================================================================
// Damage
// =============================================================================================

/// A dragon with its parts filed at the origin.
fn world_with_dragon_parts() -> (crate::world::memory::MemoryWorld, i32, Vec<i32>) {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    assert!(parts::ensure(&mut world, id));
    let list = {
        let dragon = mob(&world, id);
        dragon.mob.parts.clone().unwrap()
    };
    let ids: Vec<i32> = list.ids().collect();
    world.context().entities.sync_parts(id, &list);
    (world, id, ids)
}

/// A hit on the head is full, on a wing a quarter plus one, in the flying phases.
#[test]
fn m11c2_de_part_damage_routing() {
    let (mut world, id, ids) = world_with_dragon_parts();
    let before = mob(&world, id).living.health;
    let mut source = crate::living::damage::DamageSource::of("minecraft:magic");
    source.causing = Some(EntityRef::Player(0));
    let outcome = crate::entity::mob::living::hurt_stored(&mut world, ids[0], &source, 8.0);
    assert!(outcome.hurt);
    assert_eq!(mob(&world, id).living.health, before - 8.0);
    // The wing (index 6): 8 / 4 + min(8, 1) = 3.
    let before = mob(&world, id).living.health;
    {
        let dragon = mob_mut(&mut world, id);
        dragon.living.damage_cooldown = 0;
        dragon.living.invulnerable_time = 0;
    }
    let outcome = crate::entity::mob::living::hurt_stored(&mut world, ids[6], &source, 8.0);
    assert!(outcome.hurt, "{outcome:?}");
    assert_eq!(mob(&world, id).living.health, before - 3.0);
}

/// `EnderDragon.knockback` does nothing while the dragon sits: the hurt lands but the motion
/// stays; a flying dragon is pushed away from the source.
#[test]
fn m11c2_de_sitting_dragon_refuses_knockback() {
    let (mut world, id, _ids) = world_with_dragon_parts();
    let mut source = crate::living::damage::DamageSource::of("minecraft:player_attack");
    source.causing = Some(EntityRef::Player(0));
    source.position = Some(Vec3::new(20.5, 64.0, 0.5));
    let motion = |world: &crate::world::memory::MemoryWorld| {
        world.context_ref().entities.get(id).unwrap().base.motion
    };
    record::set_phase(&mut world, id, phases::DragonPhase::SittingFlaming);
    let before = motion(&world);
    let health = mob(&world, id).living.health;
    crate::entity::mob::living::hurt_stored(&mut world, id, &source, 1.0);
    assert_eq!(motion(&world), before, "a sitting dragon is not pushed");
    // A direct hit takes the body rule: 1 / 4 + min(1, 1) = 1.25.
    assert_eq!(
        mob(&world, id).living.health,
        health - 1.25,
        "the hurt itself lands"
    );
    // Not sitting (the hover phase counts as sitting, the holding pattern does not): the same
    // hit changes the horizontal motion.
    record::set_phase(&mut world, id, phases::DragonPhase::HoldingPattern);
    {
        let dragon = mob_mut(&mut world, id);
        dragon.living.damage_cooldown = 0;
        dragon.living.invulnerable_time = 0;
    }
    crate::entity::mob::living::hurt_stored(&mut world, id, &source, 1.0);
    assert_ne!(motion(&world), before, "a flying dragon is pushed");
}

/// The contact world's dragon at the origin hovering (yaw 0, so the head hangs at -Z and the
/// wings spread on X), game time 100 on normal difficulty, and one player at `feet`.
fn contact_world(feet: Vec3) -> (crate::world::memory::MemoryWorld, i32, i32) {
    let mut world = crate::world::memory::MemoryWorld::new();
    world.context().environment.difficulty = 2;
    world.set_game_time(100);
    let dragon = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    let player = 7;
    world.add_player(crate::world::PlayerFacts::standing(player, feet));
    (world, dragon, player)
}

/// The health and motion of the memory player `id`.
fn contact_player(world: &crate::world::memory::MemoryWorld, id: i32) -> (f32, Vec3) {
    let player = world.memory_players().get(id).expect("the player");
    (player.state.health, player.motion)
}

/// `EnderDragon.knockBack`'s push of a player under wing1: the offset from the body box centre
/// at 4/max(d², 0.1) and 0.2 up. The hovering dragon sits, so the push lands without the 5
/// damage that only a non-sitting dragon deals.
#[test]
fn m11c2_de_wing_pushes_a_player_under_it() {
    let feet = Vec3::new(5.5, 64.0, 0.5);
    let (mut world, dragon, player) = contact_world(feet);
    world.step(1);
    let (health, motion) = contact_player(&world, player);
    assert_eq!(health, 20.0, "a sitting dragon's wing only pushes");
    // The expected push from the placed body box centre (the dragon did not move).
    let body = mob(&world, dragon)
        .mob
        .parts
        .as_ref()
        .unwrap()
        .by_name("body")
        .unwrap()
        .bounds;
    let (xm, zm) = (
        f64::midpoint(body[0], body[3]),
        f64::midpoint(body[2], body[5]),
    );
    let (xd, zd) = (feet.x - xm, feet.z - zm);
    let dd = (xd * xd + zd * zd).max(0.1);
    let expected = Vec3::new(xd / dd * 4.0, f64::from(0.2_f32), zd / dd * 4.0);
    assert_eq!(motion, expected, "the wing push, exactly");
}

/// A flying dragon's wing also hurts: 5 `mob_attack` damage, on top of the same push.
#[test]
fn m11c2_de_wing_hurts_a_player_when_not_sitting() {
    let (mut world, dragon, player) = contact_world(Vec3::new(5.5, 64.0, 0.5));
    record::set_phase(&mut world, dragon, phases::DragonPhase::HoldingPattern);
    world.step(1);
    let (health, motion) = contact_player(&world, player);
    assert_eq!(health, 15.0, "20 minus the wing's 5 damage");
    assert!(
        motion.x > 0.0,
        "pushed away from the body centre: {motion:?}"
    );
}

/// The wing's damage waits until the victim was not hurt by a mob recently
/// (`lastHurtByMobTimestamp < tickCount - 2`): the push still lands.
#[test]
fn m11c2_de_wing_damage_waits_for_the_last_hurt_gate() {
    let (mut world, dragon, player) = contact_world(Vec3::new(5.5, 64.0, 0.5));
    record::set_phase(&mut world, dragon, phases::DragonPhase::HoldingPattern);
    // Hurt by a mob at the current game time: the gate is closed this tick.
    world
        .memory_players_mut()
        .get_mut(player)
        .unwrap()
        .last_hurt_by = Some((EntityRef::Stored(999), 100));
    world.step(1);
    let (health, motion) = contact_player(&world, player);
    assert_eq!(
        health, 20.0,
        "the recent mob hurt suppresses the wing damage"
    );
    assert!(motion.x > 0.0, "the push itself is not gated: {motion:?}");
}

/// `EnderDragon.hurt` on the head and neck boxes: a player at the head takes the dragon's
/// 10 `mob_attack` damage. The head box used is the one placed by the previous tick (the
/// contact runs before this tick's head placement), so the hurt lands on the second tick.
#[test]
fn m11c2_de_head_hurts_a_player_at_the_head() {
    // The hovering head hangs at the dragon's (0.5, 63, -6.0); stand the player there.
    let (mut world, dragon, player) = contact_world(Vec3::new(0.5, 63.0, -6.0));
    world.step(1);
    let (health, _) = contact_player(&world, player);
    assert_eq!(
        health, 20.0,
        "the first tick still sees the parts at their spawn"
    );
    world.step(1);
    let (health, _) = contact_player(&world, player);
    assert_eq!(health, 10.0, "20 minus the head's (or neck's) 10 damage");
    let last = world.memory_players().get(player).unwrap().last_hurt_by;
    assert_eq!(last.map(|(by, _)| by), Some(EntityRef::Stored(dragon)));
}

/// While the dragon's own `hurtTime` runs (`wasHurtRecently`), no wing push and no head or
/// neck hurt happens at all; the contact resumes the tick it runs out.
#[test]
fn m11c2_de_contact_skipped_while_the_dragon_was_hurt_recently() {
    let feet = Vec3::new(5.5, 64.0, 0.5);
    let (mut world, dragon, player) = contact_world(feet);
    mob_mut(&mut world, dragon).living.hurt_time = 5;
    world.step(1);
    let (health, motion) = contact_player(&world, player);
    assert_eq!(
        (health, motion),
        (20.0, Vec3::ZERO),
        "no contact while hurtTime runs"
    );
    // The living tick counts hurtTime down before the dragon's step: after four more ticks
    // it reaches zero and the same standing player is pushed.
    world.step(4);
    let (_, motion) = contact_player(&world, player);
    assert!(motion.x > 0.0, "the contact resumes: {motion:?}");
}

/// `EntitySelector.NO_CREATIVE_OR_SPECTATOR`: a creative player under a wing is not pushed
/// and a spectator at the head is not hurt.
#[test]
fn m11c2_de_contact_skips_creative_and_spectator_players() {
    let mut creative = crate::world::PlayerFacts::standing(7, Vec3::new(5.5, 64.0, 0.5));
    creative.game_mode = plank_types::GameMode::Creative;
    let mut world = crate::world::memory::MemoryWorld::new();
    world.context().environment.difficulty = 2;
    world.set_game_time(100);
    let _dragon = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    world.add_player(creative);
    world.step(1);
    assert_eq!(
        contact_player(&world, 7),
        (20.0, Vec3::ZERO),
        "a creative player is out of the wing's reach"
    );

    let mut spectator = crate::world::PlayerFacts::standing(7, Vec3::new(0.5, 63.0, -6.0));
    spectator.spectator = true;
    let mut world = crate::world::memory::MemoryWorld::new();
    world.context().environment.difficulty = 2;
    world.set_game_time(100);
    let _dragon = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    world.add_player(spectator);
    world.step(2);
    assert_eq!(
        contact_player(&world, 7),
        (20.0, Vec3::ZERO),
        "a spectator at the head takes nothing"
    );
}

/// `EnderDragon.hurtServer` always hurts `this.body`: a direct hit on the dragon takes the
/// body part's rule (a quarter plus at most one), not the full amount.
#[test]
fn m11c2_de_direct_hit_takes_the_body_rule() {
    let (mut world, id, _ids) = world_with_dragon_parts();
    let mut source = crate::living::damage::DamageSource::of("minecraft:player_attack");
    source.causing = Some(EntityRef::Player(0));
    let before = mob(&world, id).living.health;
    let outcome = crate::entity::mob::living::hurt_stored(&mut world, id, &source, 60.0);
    assert!(outcome.hurt, "{outcome:?}");
    // 60 / 4 + min(60, 1) = 16.
    assert_eq!(mob(&world, id).living.health, before - 16.0);
}

/// The damage source of the last `DamageEvent` of the mob `id`.
fn last_damage_source(
    world: &crate::world::memory::MemoryWorld,
    id: i32,
) -> Option<crate::living::damage::DamageSource> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .rev()
        .find_map(|event| match event {
            crate::entity::events::EntityEvent::DamageEvent { id: hurt, source } if *hurt == id => {
                Some(source.clone())
            }
            _ => None,
        })
}

/// `EnderDragon.onCrystalDestroyed`: destroying the crystal the dragon heals from hurts its
/// head with 10 explosion damage (the head's full rule, not the body's quarter plus one); the
/// crystal is the direct entity and the player the cause.
#[test]
fn m11c2_de_destroyed_crystal_hurts_the_head() {
    let (mut world, id, _ids) = world_with_dragon_parts();
    let crystal = static_crystal(&mut world, Vec3::new(5.5, 64.0, 0.5));
    record::of_mut(&mut world, id).unwrap().nearest_crystal = Some(crystal);
    let before = mob(&world, id).living.health;
    on_crystal_destroyed(&mut world, id, crystal, Vec3::new(5.5, 64.0, 0.5), Some(7));
    assert_eq!(mob(&world, id).living.health, before - 10.0);
    let source = last_damage_source(&world, id).expect("a damage event");
    // `damageSources().explosion(crystal, player)`: with a player credited the type is
    // `player_explosion`, not plain `explosion`.
    assert_eq!(source.kind, "minecraft:player_explosion");
    assert_eq!(source.direct, Some(EntityRef::Stored(crystal)));
    assert_eq!(source.causing, Some(EntityRef::Player(7)));
    assert_eq!(source.position, Some(Vec3::new(5.5, 64.0, 0.5)));
}

/// Without any player credited (none broke the crystal, none near it) the head hit keeps
/// the plain `explosion` type.
#[test]
fn m11c2_de_crystal_hurt_without_a_player_is_a_plain_explosion() {
    let (mut world, id, _ids) = world_with_dragon_parts();
    let crystal = static_crystal(&mut world, Vec3::new(5.5, 64.0, 0.5));
    record::of_mut(&mut world, id).unwrap().nearest_crystal = Some(crystal);
    on_crystal_destroyed(&mut world, id, crystal, Vec3::new(5.5, 64.0, 0.5), None);
    let source = last_damage_source(&world, id).expect("a damage event");
    assert_eq!(source.kind, "minecraft:explosion");
    assert_eq!(source.causing, None);
}

/// A destroyed crystal that is not the one the dragon heals from does not hurt it.
#[test]
fn m11c2_de_other_crystal_does_not_hurt() {
    let (mut world, id, _ids) = world_with_dragon_parts();
    let nearest = static_crystal(&mut world, Vec3::new(5.5, 64.0, 0.5));
    let other = static_crystal(&mut world, Vec3::new(-5.5, 64.0, 0.5));
    record::of_mut(&mut world, id).unwrap().nearest_crystal = Some(nearest);
    let before = mob(&world, id).living.health;
    on_crystal_destroyed(&mut world, id, other, Vec3::new(-5.5, 64.0, 0.5), Some(7));
    assert_eq!(mob(&world, id).living.health, before);
    assert_eq!(last_damage_source(&world, id), None);
}

/// Without a player destroyer, the nearest player to the crystal is the cause; the phase
/// reaction strafes at that player.
#[test]
fn m11c2_de_crystal_hurt_uses_the_nearest_player() {
    let (mut world, id, _ids) = world_with_dragon_parts();
    let crystal = static_crystal(&mut world, Vec3::new(5.5, 64.0, 0.5));
    world.add_player(crate::world::PlayerFacts::standing(
        8,
        Vec3::new(100.5, 64.0, 0.5),
    ));
    world.add_player(crate::world::PlayerFacts::standing(
        7,
        Vec3::new(10.5, 64.0, 0.5),
    ));
    {
        let data = record::of_mut(&mut world, id).unwrap();
        data.nearest_crystal = Some(crystal);
    }
    record::set_phase(&mut world, id, phases::DragonPhase::HoldingPattern);
    on_crystal_destroyed(&mut world, id, crystal, Vec3::new(5.5, 64.0, 0.5), None);
    let source = last_damage_source(&world, id).expect("a damage event");
    assert_eq!(source.causing, Some(EntityRef::Player(7)));
    let data = record::of(&world, id).unwrap();
    assert_eq!(data.phases.current, phases::DragonPhase::StrafePlayer);
    assert_eq!(data.phases.strafe_target, Some(EntityRef::Player(7)));
}

/// The nearest player is searched from the corner of the crystal's block
/// (`crystal.blockPosition()`), not from its exact position: the two choices of player
/// differ here, and both the hurt's cause and the holding pattern's reaction take the
/// block's player.
#[test]
fn m11c2_de_crystal_nearest_player_uses_the_block_corner() {
    let (mut world, id, _ids) = world_with_dragon_parts();
    let crystal = static_crystal(&mut world, Vec3::new(5.5, 64.0, 0.5));
    // Exact position: 5.7 is 0.2 away in x, 5.2 is 0.3. Block corner (5, 64, 0): 5.2 is 0.2
    // away, 5.7 is 0.7.
    world.add_player(crate::world::PlayerFacts::standing(
        8,
        Vec3::new(5.7, 64.0, 0.5),
    ));
    world.add_player(crate::world::PlayerFacts::standing(
        7,
        Vec3::new(5.2, 64.0, 0.5),
    ));
    record::of_mut(&mut world, id).unwrap().nearest_crystal = Some(crystal);
    record::set_phase(&mut world, id, phases::DragonPhase::HoldingPattern);
    on_crystal_destroyed(&mut world, id, crystal, Vec3::new(5.5, 64.0, 0.5), None);
    let source = last_damage_source(&world, id).expect("a damage event");
    assert_eq!(source.causing, Some(EntityRef::Player(7)));
    let data = record::of(&world, id).unwrap();
    assert_eq!(data.phases.current, phases::DragonPhase::StrafePlayer);
    assert_eq!(data.phases.strafe_target, Some(EntityRef::Player(7)));
}

/// A hit that is neither from a player nor of a type in `#always_hurts_ender_dragons` is
/// dropped: the health stays, whether the hit names a part or the dragon itself.
#[test]
fn m11c2_de_non_player_damage_is_dropped() {
    let (mut world, id, ids) = world_with_dragon_parts();
    let source = crate::living::damage::DamageSource::of("minecraft:magic");
    let before = mob(&world, id).living.health;
    let head = crate::entity::mob::living::hurt_stored(&mut world, ids[0], &source, 60.0);
    let body = crate::entity::mob::living::hurt_stored(&mut world, id, &source, 60.0);
    assert!(!head.hurt && !body.hurt);
    assert_eq!(mob(&world, id).living.health, before);
}

/// The sitting damage that forces a takeoff counts the body-ruled damage: four 60 hits (16
/// each) pass a quarter of 200 at the fourth, not at the first.
#[test]
fn m11c2_de_sitting_takeoff_counts_the_body_rule() {
    let (mut world, id, _ids) = world_with_dragon_parts();
    let mut source = crate::living::damage::DamageSource::of("minecraft:player_attack");
    source.causing = Some(EntityRef::Player(0));
    let phase = |world: &crate::world::memory::MemoryWorld| {
        let crate::entity::mob::species::Species::EnderDragon(data) = &mob(world, id).species
        else {
            panic!("not a dragon")
        };
        data.phase()
    };
    for hit in 1..=3 {
        let dragon = mob_mut(&mut world, id);
        dragon.living.damage_cooldown = 0;
        dragon.living.invulnerable_time = 0;
        crate::entity::mob::living::hurt_stored(&mut world, id, &source, 60.0);
        assert_eq!(phase(&world), phases::DragonPhase::Hovering, "hit {hit}");
    }
    let dragon = mob_mut(&mut world, id);
    dragon.living.damage_cooldown = 0;
    dragon.living.invulnerable_time = 0;
    crate::entity::mob::living::hurt_stored(&mut world, id, &source, 60.0);
    assert_eq!(phase(&world), phases::DragonPhase::Takeoff);
}

/// Outside the end there is no fight manager: the dragon still takes off from the hover and
/// flies the holding pattern around its fight origin (0, 0).
#[test]
fn m11c2_de_no_fight_still_flies() {
    let (mut world, id, _ids) = world_with_dragon_parts();
    let mut source = crate::living::damage::DamageSource::of("minecraft:player_attack");
    source.causing = Some(EntityRef::Player(0));
    for _ in 0..4 {
        let dragon = mob_mut(&mut world, id);
        dragon.living.damage_cooldown = 0;
        dragon.living.invulnerable_time = 0;
        crate::entity::mob::living::hurt_stored(&mut world, id, &source, 60.0);
    }
    let pos = |world: &crate::world::memory::MemoryWorld| {
        world.context_ref().entities.get(id).unwrap().base.pos
    };
    let mut last = pos(&world);
    let mut travelled = 0.0;
    let mut holding = false;
    for _ in 0..200 {
        world.step(1);
        let now = pos(&world);
        travelled += (now.x - last.x).hypot(now.z - last.z);
        last = now;
        let crate::entity::mob::species::Species::EnderDragon(data) = &mob(&world, id).species
        else {
            panic!("not a dragon")
        };
        holding |= data.phase() == phases::DragonPhase::HoldingPattern;
    }
    assert!(holding, "the dragon never reached the holding pattern");
    assert!(travelled > 20.0, "the dragon travelled {travelled} blocks");
}

/// A sitting dragon refuses arrows and wind charges, igniting them for a second.
#[test]
fn m11c2_de_sitting_refuses_arrows() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    record::set_phase(&mut world, id, phases::DragonPhase::SittingScanning);
    let arrow_id = arrow(&mut world, Vec3::new(2.0, 64.0, 0.5));
    let mut source = crate::living::damage::DamageSource::of("minecraft:arrow");
    source.direct = Some(EntityRef::Stored(arrow_id));
    let before = mob(&world, id).living.health;
    let outcome = crate::entity::mob::living::hurt_stored(&mut world, id, &source, 10.0);
    assert!(!outcome.hurt);
    assert_eq!(mob(&world, id).living.health, before);
    let arrow_fire = world
        .context_ref()
        .entities
        .get(arrow_id)
        .unwrap()
        .base
        .remaining_fire_ticks;
    assert_eq!(arrow_fire, 20);
}

/// MV-C: 26.4 refuses every `#cannot_hurt_perching_ender_dragon` hit on a sitting dragon
/// (and ignites its direct entity); 26.3 only refuses arrows and wind charges, so a thrown
/// snowball from a player still hurts a perched dragon there.
#[test]
fn mv_c_sitting_refuses_tagged_hits_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let run = || {
        let mut world = crate::world::memory::MemoryWorld::new();
        let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
        record::set_phase(&mut world, id, phases::DragonPhase::SittingScanning);
        let ball = stored_projectile(&mut world, "minecraft:snowball", Vec3::new(2.0, 64.0, 0.5));
        let mut source = crate::living::damage::DamageSource::of("minecraft:thrown");
        source.direct = Some(EntityRef::Stored(ball));
        source.causing = Some(EntityRef::Player(0));
        let before = mob(&world, id).living.health;
        // A hit on the dragon itself is one on its body: a quarter of it and one.
        let outcome = crate::entity::mob::living::hurt_stored(&mut world, id, &source, 16.0);
        let after = mob(&world, id).living.health;
        let fire = world
            .context_ref()
            .entities
            .get(ball)
            .unwrap()
            .base
            .remaining_fire_ticks;
        (outcome.hurt, before - after, fire)
    };
    // 26.3: not an arrow or a wind charge, so the player cause hurts it.
    assert_eq!(run(), (true, 5.0, 0));
    game_data::with_version(GameVersion::V26_4, || {
        // 26.4: `minecraft:thrown` is in the tag: no hurt, the snowball burns.
        assert_eq!(run(), (false, 0.0, 20));
    });
}

/// MV-C: 26.3's sitting rule checks `AbstractArrow`, and a thrown trident is one (it extends
/// `AbstractArrow`); the trident hit is refused and burns.
#[test]
fn mv_c_sitting_refuses_a_trident_in_26_3() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    record::set_phase(&mut world, id, phases::DragonPhase::SittingScanning);
    let spear = stored_projectile(&mut world, "minecraft:trident", Vec3::new(2.0, 64.0, 0.5));
    let mut source = crate::living::damage::DamageSource::of("minecraft:trident");
    source.direct = Some(EntityRef::Stored(spear));
    source.causing = Some(EntityRef::Player(0));
    let before = mob(&world, id).living.health;
    let outcome = crate::entity::mob::living::hurt_stored(&mut world, id, &source, 5.0);
    assert!(!outcome.hurt);
    assert_eq!(mob(&world, id).living.health, before);
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(spear)
            .unwrap()
            .base
            .remaining_fire_ticks,
        20
    );
}

/// MV-C: 26.3's sitting rule checks `instanceof WindCharge`, the player's charge; the breeze's
/// is a sibling class (`BreezeWindCharge extends AbstractWindCharge`), so it neither burns nor
/// refuses. 26.4 refuses by damage type, and both charges deal `minecraft:wind_charge`, so
/// there both burn.
#[test]
fn mv_c_sitting_breeze_charge_only_burns_in_26_4() {
    use plank_data::{GameVersion, game_data};

    let run = |type_name: &str| {
        let mut world = crate::world::memory::MemoryWorld::new();
        let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
        record::set_phase(&mut world, id, phases::DragonPhase::SittingScanning);
        let charge = stored_projectile(&mut world, type_name, Vec3::new(2.0, 64.0, 0.5));
        let mut source = crate::living::damage::DamageSource::of("minecraft:wind_charge");
        source.direct = Some(EntityRef::Stored(charge));
        let before = mob(&world, id).living.health;
        let outcome = crate::entity::mob::living::hurt_stored(&mut world, id, &source, 5.0);
        let after = mob(&world, id).living.health;
        let fire = world
            .context_ref()
            .entities
            .get(charge)
            .unwrap()
            .base
            .remaining_fire_ticks;
        (outcome.hurt, before - after, fire)
    };
    // 26.3: the player's charge burns and is refused; the breeze's is neither.
    assert_eq!(run("minecraft:wind_charge"), (false, 0.0, 20));
    assert_eq!(run("minecraft:breeze_wind_charge"), (false, 0.0, 0));
    game_data::with_version(GameVersion::V26_4, || {
        // 26.4: `minecraft:wind_charge` is in `#cannot_hurt_perching_ender_dragon`.
        assert_eq!(run("minecraft:wind_charge"), (false, 0.0, 20));
        assert_eq!(run("minecraft:breeze_wind_charge"), (false, 0.0, 20));
    });
}

/// `igniteForSeconds` only raises the fire timer (and clears freezing): a sitting dragon's
/// refused hit leaves a longer-running projectile burning its full time; Paper's combust
/// event may cancel the ignite or change its duration.
#[test]
fn sitting_ignite_only_raises_the_fire_timer() {
    use std::sync::Arc;

    use crate::hooks::HookId;
    use crate::hooks::recording::{Answer, RecordingHooks};

    let run = |preset_fire: i32, preset_frozen: i32, answer: Option<Answer>| {
        let mut world = crate::world::memory::MemoryWorld::new();
        if let Some(answer) = answer {
            let hooks = Arc::new(RecordingHooks::new());
            world.context().hooks = hooks.clone();
            hooks.answer(HookId::EntityCombust, answer);
        }
        let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
        record::set_phase(&mut world, id, phases::DragonPhase::SittingScanning);
        let arrow = stored_projectile(&mut world, "minecraft:arrow", Vec3::new(2.0, 64.0, 0.5));
        {
            let entity = world.context().entities.get_mut(arrow).unwrap();
            entity.base.remaining_fire_ticks = preset_fire;
            entity.base.ticks_frozen = preset_frozen;
        }
        let mut source = crate::living::damage::DamageSource::of("minecraft:arrow");
        source.direct = Some(EntityRef::Stored(arrow));
        source.causing = Some(EntityRef::Player(0));
        crate::entity::mob::living::hurt_stored(&mut world, id, &source, 5.0);
        let entity = world.context_ref().entities.get(arrow).unwrap();
        (entity.base.remaining_fire_ticks, entity.base.ticks_frozen)
    };
    // Longer fire survives; freezing clears.
    assert_eq!(run(100, 50, None), (100, 0));
    // Shorter fire rises to the second.
    assert_eq!(run(0, 50, None), (20, 0));
    // A cancelled combust changes nothing.
    assert_eq!(run(0, 50, Some(Answer::Cancel)), (0, 50));
    // A modified duration becomes ticks, still only raising.
    assert_eq!(run(100, 0, Some(Answer::Amount(0.25))), (100, 0));
    assert_eq!(run(0, 0, Some(Answer::Amount(0.25))), (5, 0));
}

/// A sitting dragon takes off after more than a quarter of its health from a player.
#[test]
fn m11c2_de_sitting_damage_forces_takeoff() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    record::set_phase(&mut world, id, phases::DragonPhase::SittingScanning);
    let mut source = crate::living::damage::DamageSource::of("minecraft:player_attack");
    source.causing = Some(EntityRef::Player(0));
    for _ in 0..2 {
        let dragon = mob_mut(&mut world, id);
        dragon.living.damage_cooldown = 0;
        dragon.living.invulnerable_time = 0;
        // On the body: a quarter of it and one, 26 each.
        crate::entity::mob::living::hurt_stored(&mut world, id, &source, 100.0);
    }
    let crate::entity::mob::species::Species::EnderDragon(data) = &mob(&world, id).species else {
        panic!("not a dragon")
    };
    assert_eq!(data.phase(), phases::DragonPhase::Takeoff);
    assert_eq!(data.sitting_damage_received, 0.0);
}

// =============================================================================================
// Crystals
// =============================================================================================

/// The linked crystal heals one health every ten ticks while the dragon is under its max.
#[test]
fn m11c2_de_crystal_heals_every_ten_ticks() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    let crystal = static_crystal(&mut world, Vec3::new(5.5, 64.0, 0.5));
    mob_mut(&mut world, id).living.health = 100.0;
    record::of_mut(&mut world, id).unwrap().nearest_crystal = Some(crystal);
    for _ in 0..10 {
        world.step(1);
    }
    assert_eq!(mob(&world, id).living.health, 101.0);
    for _ in 0..10 {
        world.step(1);
    }
    assert_eq!(mob(&world, id).living.health, 102.0);
}

/// The crystal search runs every tenth tick and links the nearest crystal in 32 blocks.
#[test]
fn m11c2_de_crystal_search_links_the_nearest() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    let near = static_crystal(&mut world, Vec3::new(5.5, 64.0, 0.5));
    let _far = static_crystal(&mut world, Vec3::new(20.5, 64.0, 0.5));
    // A seed whose nextInt(10) is 0 after the tick's ambient roll (nextInt(1000)): the search
    // runs on the first tick.
    let seed = (0_i64..100_000)
        .find(|seed| {
            let mut random = JavaRandom::new(*seed);
            random.next_int(1000);
            random.next_int(10) == 0
        })
        .unwrap();
    world.context().entity_random.set_seed(seed);
    world.step(1);
    assert_eq!(record::of(&world, id).unwrap().nearest_crystal, Some(near));
}

/// Two crystals at exactly the same squared distance: the strict comparison keeps the
/// first one the scan meets (the lower id, in query order).
#[test]
fn m11c2_de_crystal_search_keeps_the_first_on_a_tie() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    let first = static_crystal(&mut world, Vec3::new(5.5, 64.0, 0.5));
    let _second = static_crystal(&mut world, Vec3::new(0.5, 64.0, 5.5));
    let seed = (0_i64..100_000)
        .find(|seed| {
            let mut random = JavaRandom::new(*seed);
            random.next_int(1000);
            random.next_int(10) == 0
        })
        .unwrap();
    world.context().entity_random.set_seed(seed);
    world.step(1);
    assert_eq!(record::of(&world, id).unwrap().nearest_crystal, Some(first));
}

/// The death climb: the first tick rings the death sound, the particle window draws
/// exactly three floats a tick, the body climbs, and the last tick removes the dragon
/// after the fight notification.
#[test]
fn m11c2_de_death_climb_sound_draws_and_removal() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    world.listen(BlockPos::new(0, 64, 0), 16);
    let uuid = world.context_ref().entities.get(id).unwrap().base.uuid;
    assert_eq!(tick_death(&mut world, id), Some(false));
    assert_eq!(record::of(&world, id).unwrap().death_time, 1);
    assert!(
        world
            .context_ref()
            .events
            .events()
            .iter()
            .any(|event| matches!(
                event,
                crate::world::events::WorldEvent::LevelEvent {
                    event: 1028,
                    pos,
                    data: 0,
                    global: true,
                    ..
                } if *pos == BlockPos::new(0, 64, 0)
            )),
        "the death sound rings on the first tick"
    );
    let climbed = world.context_ref().entities.get(id).unwrap().base.pos.y;
    assert_eq!(climbed, 64.0 + 0.1);
    // Inside the particle window but off the five-tick award beat: three float draws.
    record::of_mut(&mut world, id).unwrap().death_time = 180;
    world.context().entity_random.set_seed(12345);
    assert_eq!(tick_death(&mut world, id), Some(false));
    assert_eq!(record::of(&world, id).unwrap().death_time, 181);
    let mut sim = JavaRandom::new(12345);
    for _ in 0..3 {
        let _ = sim.next_float();
    }
    assert_eq!(world.context().entity_random.state(), sim.state());
    // The last tick removes the dragon and tells the fight.
    record::of_mut(&mut world, id).unwrap().death_time = 199;
    let before = world.context_ref().entities.get(id).unwrap().base.pos;
    assert_eq!(tick_death(&mut world, id), Some(true));
    assert!(world.context_ref().entities.get(id).is_none());
    // `tickDeath`'s finish posts `entity_die` at the dragon (after its last climb step).
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [crate::world::game_event::GameEvent::ENTITY_DIE]
    );
    assert_eq!(
        posts[0].context.source,
        Some(crate::entity::EntityRef::Stored(id))
    );
    assert!(
        (posts[0].origin.y - (before.y + 0.1)).abs() < 1e-9,
        "{posts:?}"
    );
    assert!(
        world
            .context_ref()
            .end_fight_events
            .contains(&crate::world::EndFightEvent::DragonKilled { id, uuid })
    );
}

// =============================================================================================
// Phases
// =============================================================================================

/// The flaming phase ends after 200 ticks: scanning again until four breaths, then takeoff.
#[test]
fn m11c2_de_flaming_timers() {
    let mut h = PhaseHarness::new(Vec3::ZERO);
    h.set_phase(phases::DragonPhase::SittingFlaming);
    for _ in 0..199 {
        h.tick();
    }
    assert_eq!(h.states.current, phases::DragonPhase::SittingFlaming);
    h.tick();
    assert_eq!(h.states.current, phases::DragonPhase::SittingScanning);
    // Four breaths done: the next 200-tick flame ends in a takeoff.
    h.states.flaming.flame_count = 4;
    h.set_phase(phases::DragonPhase::SittingFlaming);
    for _ in 0..200 {
        h.tick();
    }
    assert_eq!(h.states.current, phases::DragonPhase::Takeoff);
}

/// The flaming phase spawns its breath cloud on the tenth tick (radius 5, 200 ticks, wait 20,
/// no growth, the dragon breath particle, instant damage at the 0.25 duration scale) at the
/// ground below the head, and discards it when the phase ends.
#[test]
fn m11c2_de_flaming_spawns_and_discards_the_breath_cloud() {
    let mut h = PhaseHarness::new(Vec3::new(0.5, 70.0, 0.5));
    h.world
        .put(BlockPos::new(0, 60, 0), fixture::state("stone"));
    let clouds = |h: &PhaseHarness| -> Vec<i32> {
        h.world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| {
                matches!(entity.kind, crate::entity::EntityKind::AreaEffectCloud(_))
                    && entity.base.is_alive()
            })
            .map(|entity| entity.base.id)
            .collect()
    };
    h.set_phase(phases::DragonPhase::SittingFlaming);
    for _ in 0..9 {
        h.tick();
    }
    assert!(clouds(&h).is_empty(), "not before the tenth tick");
    h.tick();
    let spawned = clouds(&h);
    assert_eq!(spawned.len(), 1);
    let cloud = h
        .world
        .context_ref()
        .entities
        .get(spawned[0])
        .unwrap()
        .clone();
    let crate::entity::EntityKind::AreaEffectCloud(cloud) = &cloud.kind else {
        panic!("not a cloud")
    };
    assert_eq!(cloud.radius, 5.0);
    assert_eq!(cloud.duration, 200);
    assert_eq!(cloud.wait_time, 20);
    assert_eq!(cloud.radius_per_tick, 0.0);
    assert_eq!(cloud.potion_duration_scale, 0.25);
    assert_eq!(
        cloud.custom_particle,
        Some(crate::entity::cloud::dragon_breath_particle())
    );
    let effects =
        crate::entity::cloud::scaled_effects(&cloud.contents(), cloud.potion_duration_scale);
    assert_eq!(effects.len(), 1);
    assert!(crate::living::effects::behaviour::is_instantaneous(
        effects[0].effect
    ));
    assert_eq!(effects[0].amplifier, 0);
    assert_eq!(effects[0].duration, 0, "a zero duration stays zero");
    // The block scan put it on the ground (the stone's top at 61), not at the head's height.
    let y = h
        .world
        .context_ref()
        .entities
        .get(spawned[0])
        .map(|entity| entity.base.pos.y);
    assert_eq!(y, Some(61.0));
    // The phase ends after 200 ticks: the cloud goes with it.
    for _ in 0..190 {
        h.tick();
    }
    assert_eq!(h.states.current, phases::DragonPhase::SittingScanning);
    assert!(clouds(&h).is_empty());
}

/// A phase change ends the old phase, whatever sets it: leaving the sitting flaming phase
/// discards its breath cloud.
#[test]
fn m11c2_de_phase_change_discards_the_breath_cloud() {
    let mut h = PhaseHarness::new(Vec3::new(0.5, 70.0, 0.5));
    h.world
        .put(BlockPos::new(0, 60, 0), fixture::state("stone"));
    h.set_phase(phases::DragonPhase::SittingFlaming);
    for _ in 0..10 {
        h.tick();
    }
    let cloud = h.states.flaming.flame.expect("the breath cloud");
    assert!(h.world.context_ref().entities.get(cloud).is_some());
    h.set_phase(phases::DragonPhase::Dying);
    assert_eq!(h.states.flaming.flame, None);
    assert!(
        h.world.context_ref().entities.get(cloud).is_none(),
        "the old phase's breath cloud is discarded"
    );
}

/// One scanning tick against a player at `feet`, on a body at the origin block facing
/// yaw 0. Returns the outcome, the clock, the yaw and the head-turn velocity after.
fn scanning_run(feet: Vec3) -> (phases::PhaseOutcome, i32, f32, f32) {
    let mut world = crate::world::memory::MemoryWorld::new();
    world.add_player(crate::world::PlayerFacts::standing(3, feet));
    let mut nodes = flight::DragonNodes::default();
    let history = flight::DragonFlightHistory::default();
    let mut body = body_at(Vec3::new(0.5, 64.0, 0.5));
    let mut scanning = phases::sitting::ScanningPhase::default();
    let outcome = {
        let mut cx = phases::PhaseCx {
            world: &mut world,
            id: 0,
            body: &mut body,
            history: &history,
            nodes: &mut nodes,
            fight: None,
            fight_origin: (0, 0, 0),
        };
        scanning.tick(&mut cx)
    };
    (outcome, scanning.scanning_time, body.yaw, body.y_rot_a)
}

/// A player off to the side turns the scanning head by the pinned grouping: the turn
/// velocity decays by 0.8, then gains the clamped bearing error scaled by
/// `0.7 / dist / dist` (each division rounded separately), and the yaw gains it whole.
/// A player straight ahead of the facing counts as seen and nothing moves.
#[test]
fn m11c2_de_scanning_turns_the_head_with_pinned_grouping() {
    let (outcome, clock, yaw, turn) = scanning_run(Vec3::new(10.5, 64.0, 0.5));
    assert_eq!(outcome, phases::PhaseOutcome::NONE);
    assert_eq!(clock, 1);
    let bearing_delta = crate::entity::mob::kinds::ender_dragon::movement::wrap_degrees_f64(
        180.0
            - crate::util::mth::atan2(10.0, 0.0) * 180.0 / f64::from(std::f32::consts::PI)
            - f64::from(0.0_f32),
    )
    .clamp(-100.0, 100.0) as f32;
    let expected_turn = 0.0_f32 * 0.8 + bearing_delta * (0.7 / 11.0 / 11.0);
    assert_eq!(turn, expected_turn);
    assert_eq!(yaw, expected_turn);
    let (outcome, clock, yaw, turn) = scanning_run(Vec3::new(0.5, 64.0, -9.5));
    assert_eq!(outcome, phases::PhaseOutcome::NONE);
    assert_eq!(clock, 1);
    assert_eq!((yaw, turn), (0.0, 0.0));
}

/// The scanning phase leaves for takeoff after 100 ticks with no player.
#[test]
fn m11c2_de_scanning_leaves_after_100_ticks() {
    let mut h = PhaseHarness::new(Vec3::ZERO);
    h.set_phase(phases::DragonPhase::SittingScanning);
    for _ in 0..99 {
        h.tick();
    }
    assert_eq!(h.states.current, phases::DragonPhase::SittingScanning);
    h.tick();
    assert_eq!(h.states.current, phases::DragonPhase::Takeoff);
}

/// The attacking phase roars for 40 ticks then breathes fire.
#[test]
fn m11c2_de_attacking_roars_40_ticks() {
    let mut h = PhaseHarness::new(Vec3::ZERO);
    h.set_phase(phases::DragonPhase::SittingAttacking);
    for _ in 0..40 {
        h.tick();
    }
    assert_eq!(h.states.current, phases::DragonPhase::SittingAttacking);
    h.tick();
    assert_eq!(h.states.current, phases::DragonPhase::SittingFlaming);
}

/// The landing approach ends on the landing phase, and the landing on the scanning one when
/// the dragon is at the podium.
#[test]
fn m11c2_de_approach_landing_scanning() {
    let mut h = PhaseHarness::new(Vec3::new(0.5, -64.0, 0.5));
    h.set_phase(phases::DragonPhase::LandingApproach);
    for _ in 0..20 {
        h.tick();
        if h.states.current == phases::DragonPhase::Landing {
            break;
        }
    }
    assert_eq!(h.states.current, phases::DragonPhase::Landing);
    h.tick();
    assert_eq!(h.states.current, phases::DragonPhase::SittingScanning);
    assert_eq!(h.states.flaming.flame_count, 0, "the landing reset it");
}

/// The takeoff phase checks the podium distance after its first tick.
#[test]
fn m11c2_de_takeoff_returns_to_holding() {
    let mut h = PhaseHarness::new(Vec3::new(0.5, -64.0, 0.5));
    h.set_phase(phases::DragonPhase::Takeoff);
    h.tick();
    assert_eq!(h.states.current, phases::DragonPhase::Takeoff);
    h.tick();
    assert_eq!(h.states.current, phases::DragonPhase::Takeoff);
    // Far from the podium it goes back to the holding pattern.
    h.body.pos = Vec3::new(200.5, -64.0, 0.5);
    h.tick();
    assert_eq!(h.states.current, phases::DragonPhase::HoldingPattern);
}

/// The dying phase sets one health only at middle distances (100 to 22500 squared): at the
/// podium or beyond 150 blocks it drops to zero.
#[test]
fn m11c2_de_dying_sets_health() {
    let mut h = PhaseHarness::new(Vec3::new(0.5, -64.0, 0.5));
    h.set_phase(phases::DragonPhase::Dying);
    h.tick();
    assert_eq!(h.body.health, 0.0);
    h.body.pos = Vec3::new(50.5, -64.0, 0.5);
    h.tick();
    assert_eq!(h.body.health, 1.0);
    h.body.pos = Vec3::new(200.5, -64.0, 0.5);
    h.tick();
    assert_eq!(h.body.health, 0.0);
}

// =============================================================================================
// Death
// =============================================================================================

/// The death animation runs 200 ticks, climbing, then removes the dragon and pays the
/// experience (500 for a dragon without a fight).
#[test]
fn m11c2_de_death_animation_removes_and_pays() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    mob_mut(&mut world, id).living.health = 0.0;
    let start_y = world.context_ref().entities.get(id).unwrap().base.pos.y;
    for _ in 0..199 {
        world.step(1);
    }
    assert!(world.context_ref().entities.get(id).is_some());
    let mid_y = world.context_ref().entities.get(id).unwrap().base.pos.y;
    assert!(mid_y > start_y, "the dragon climbs while dying");
    world.step(1);
    assert!(world.context_ref().entities.get(id).is_none());
    let orbs: i32 = world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            crate::entity::EntityKind::ExperienceOrb(orb) => Some(orb.value * orb.count),
            _ => None,
        })
        .sum();
    assert_eq!(orbs, 500);
}

/// The dragon never despawns.
#[test]
fn m11c2_de_never_despawns() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    let species = &mob(&world, id).species;
    assert_eq!(remove_when_far_away(species, false), Some(false));
    assert_eq!(remove_when_far_away(species, true), Some(false));
}

/// The killing blow keeps the flying dragon at one health in the dying phase; a sitting
/// dragon dies normally.
#[test]
fn m11c2_de_killing_blow_keeps_one_health() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    mob_mut(&mut world, id).living.health = 0.0;
    record::set_phase(&mut world, id, phases::DragonPhase::HoldingPattern);
    {
        let mut players = crate::entity::players::NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(handle_killing_blow(&mut cx));
    }
    assert_eq!(mob(&world, id).living.health, 1.0);
    let crate::entity::mob::species::Species::EnderDragon(data) = &mob(&world, id).species else {
        panic!("not a dragon")
    };
    assert_eq!(data.phase(), phases::DragonPhase::Dying);
    // A sitting dragon dies normally.
    record::set_phase(&mut world, id, phases::DragonPhase::SittingScanning);
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    assert!(!handle_killing_blow(&mut cx));
}

/// The charging phase counts its recovery ticks and returns to the holding pattern.
#[test]
fn m11c2_de_charging_recovers() {
    let mut h = PhaseHarness::new(Vec3::ZERO);
    h.set_phase(phases::DragonPhase::ChargingPlayer);
    h.states.charging.set_target(Vec3::new(100.0, 0.0, 0.0));
    h.body.pos = Vec3::new(100.0, 0.0, 0.0);
    let mut transitioned = None;
    for i in 0..12 {
        h.tick();
        if h.states.current == phases::DragonPhase::HoldingPattern {
            transitioned = Some(i);
            break;
        }
    }
    // The recovery counts one tick per tick, and the out-of-range distance adds another.
    assert_eq!(transitioned, Some(6));
}

/// The hover phase targets its own position.
#[test]
fn m11c2_de_hover_holds_its_position() {
    let mut h = PhaseHarness::new(Vec3::new(3.5, 70.0, 4.5));
    h.set_phase(phases::DragonPhase::Hovering);
    h.tick();
    assert_eq!(h.states.hover.target, Some(Vec3::new(3.5, 70.0, 4.5)));
    assert!(h.states.is_sitting());
}

// =============================================================================================
// The strafe
// =============================================================================================

/// A world with a dragon high above a stand at the podium, in the strafe phase.
fn strafe_world() -> (crate::world::memory::MemoryWorld, i32) {
    let mut world = crate::world::memory::MemoryWorld::new();
    world.put(BlockPos::new(0, -61, 0), fixture::state("stone"));
    let id = world.add_mob(TYPE, Vec3::new(0.5, -48.0, 0.5));
    assert!(parts::ensure(&mut world, id));
    world.add_player(crate::world::PlayerFacts::standing(
        0,
        Vec3::new(0.5, -60.0, 0.5),
    ));
    world.context().entity_random.set_seed(7);
    record::set_phase(&mut world, id, phases::DragonPhase::StrafePlayer);
    record::of_mut(&mut world, id).unwrap().phases.strafe_target = Some(EntityRef::Player(0));
    (world, id)
}

/// `DragonStrafePlayerPhase.setTarget` builds the path to the player: its last node is the
/// player's block, so the dragon dives at the player instead of circling the ring above.
#[test]
fn m11c2_de_strafe_path_ends_at_the_player() {
    let (mut world, id) = strafe_world();
    world.step(1);
    let data = record::of(&world, id).unwrap();
    let path = data.phases.strafe.path.as_ref().expect("a path");
    // x and z of the player's block, Y at floor(-60 + min(0.4 + 0/80 - 1, 10)).
    assert_eq!(path.target, (0, -61, 0));
}

/// The strafe endpoint's height offset grows with the horizontal distance to the
/// player's block: at about eighty blocks the offset is positive, so the endpoint
/// sits on the player's own Y instead of one below it.
#[test]
fn strafe_endpoint_height_offset_grows_with_distance() {
    let mut h = PhaseHarness::new(Vec3::new(0.5, -48.0, 0.5));
    h.world.add_player(crate::world::PlayerFacts::standing(
        0,
        Vec3::new(80.5, -60.0, 0.5),
    ));
    let mut phase = phases::combat::StrafePhase::default();
    {
        let mut cx = phases::PhaseCx {
            world: &mut h.world,
            id: 0,
            body: &mut h.body,
            history: &h.history,
            nodes: &mut h.nodes,
            fight: None,
            fight_origin: (0, 0, 0),
        };
        phase.set_target(&mut cx, EntityRef::Player(0));
    }
    let path = phase.path.as_ref().expect("a path to the player");
    assert_eq!(path.target, (80, -60, 0));
}

/// `DragonStrafePlayerPhase.doServerTick`: the fireball charge rises only while the dragon
/// has line of sight to its target; without sight it falls by one per tick.
#[test]
fn strafe_charge_needs_line_of_sight() {
    let (mut world, id) = strafe_world();
    // A stone block on the dragon-to-player segment (x = z = 0.5, between the eyes).
    world.put(BlockPos::new(0, -50, 0), fixture::state("stone"));
    record::of_mut(&mut world, id)
        .unwrap()
        .phases
        .strafe
        .fireball_charge = 3;
    world.step(1);
    assert_eq!(
        record::of(&world, id)
            .unwrap()
            .phases
            .strafe
            .fireball_charge,
        2,
        "no line of sight: the charge falls"
    );
    world.put(BlockPos::new(0, -50, 0), fixture::state("air"));
    world.step(1);
    assert_eq!(
        record::of(&world, id)
            .unwrap()
            .phases
            .strafe
            .fireball_charge,
        3,
        "with line of sight: the charge rises"
    );
}

/// The strafe ends: the dragon dives at the player, lines up and goes back to the holding
/// pattern (one dragon fireball is spawned by the shot).
#[test]
fn m11c2_de_strafe_returns_to_holding() {
    let (mut world, id) = strafe_world();
    let mut phase = phases::DragonPhase::StrafePlayer;
    for _ in 0..1600 {
        world.step(1);
        let crate::entity::mob::species::Species::EnderDragon(data) = &mob(&world, id).species
        else {
            panic!("not a dragon")
        };
        phase = data.phase();
        if phase != phases::DragonPhase::StrafePlayer {
            break;
        }
    }
    assert_ne!(
        phase,
        phases::DragonPhase::StrafePlayer,
        "the strafe never ended"
    );
    // The shot: one dragon fireball, owned by the dragon, with a finite aim vector.
    let dragon_uuid = world.context_ref().entities.get(id).unwrap().base.uuid;
    let fireballs: Vec<_> = world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            crate::entity::EntityKind::Projectile(projectile) => match &projectile.kind {
                crate::entity::projectile::ProjectileKind::DragonFireball(_) => {
                    Some((projectile.common.owner, entity.base.motion, entity.base.pos))
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(fireballs.len(), 1, "one dragon fireball per shot");
    let (owner, motion, pos) = fireballs[0];
    assert_eq!(owner, Some(dragon_uuid));
    assert!(motion.y.is_finite() && motion.x.is_finite() && motion.z.is_finite());
    // It starts at the head, above the world's floor.
    assert!(pos.y > -60.0);
}

/// Paper: a hovering dragon does not fly at all (`EnderDragon.aiStep` skips the movement
/// block for the hover phase, "Don't move when hovering"), so its position never changes.
/// Vanilla would drift it around its fixed target; the path length adds up even when the net
/// displacement stays small.
#[test]
fn m11c2_de_hover_does_not_move_paper() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let id = world.add_mob(TYPE, Vec3::new(0.5, 64.0, 0.5));
    let pos = |world: &crate::world::memory::MemoryWorld| {
        world.context_ref().entities.get(id).unwrap().base.pos
    };
    let start = pos(&world);
    let mut last = start;
    let mut travel = 0.0;
    // The hover lasts until the fourth 60-damage hit (136 s at 20 ticks).
    for _ in 0..2720 {
        world.step(1);
        let now = pos(&world);
        travel += (now.x - last.x).hypot(now.z - last.z);
        last = now;
    }
    assert_eq!(last, start, "a hovering dragon stays put");
    assert_eq!(travel, 0.0, "a hovering dragon has no path length");
}

/// The strafe aim angle divides by `(float)π` widened to double, as officially; with the
/// double-precision π these dots land one f32 ulp lower.
#[test]
fn strafe_angle_uses_the_float_pi() {
    // The f32 dots nearest cos(0.8°), cos(1.5°) and cos(2.0°).
    for dot in [
        f32::from_bits(0x3f7f_f99d),
        f32::from_bits(0x3f7f_e98b),
        f32::from_bits(0x3f7f_d814),
    ] {
        let expected =
            (f64::from(dot).acos() * 180.0 / f64::from(std::f32::consts::PI)) as f32 + 0.5;
        assert_eq!(
            phases::combat::strafe_angle_degrees(dot),
            expected,
            "dot {dot}"
        );
    }
}

/// MV-B2: 26.4 pushes the dragon vertically ten times harder toward its target; 26.3 keeps
/// the old push.
#[test]
fn mv_b2_dragon_vertical_push_is_ten_times_stronger_in_26_4() {
    use plank_data::{GameVersion, game_data};

    assert!((super::movement::vertical_push(2.0) - 0.02).abs() < 1.0e-12);
    game_data::with_version(GameVersion::V26_4, || {
        assert!((super::movement::vertical_push(2.0) - 0.2).abs() < 1.0e-12);
    });
}

/// Both versions drop a non-finite vertical push: 26.4's `addDeltaMovement` refuses a
/// non-finite momentum, and 26.3's `setDeltaMovement(getDeltaMovement().add(...))` refuses
/// the resulting non-finite vector.
#[test]
fn mv_b2_dragon_vertical_push_drops_non_finite_in_both_versions() {
    use plank_data::{GameVersion, game_data};

    let mut y = 1.0;
    super::movement::apply_vertical_push(&mut y, f64::NAN);
    assert_eq!(y, 1.0, "26.3 drops the NaN push");
    game_data::with_version(GameVersion::V26_4, || {
        let mut y = 1.0;
        super::movement::apply_vertical_push(&mut y, f64::NAN);
        assert_eq!(y, 1.0, "26.4 drops the NaN push");
        let mut y = 1.0;
        super::movement::apply_vertical_push(&mut y, f64::INFINITY);
        assert_eq!(y, 1.0, "26.4 drops the infinite push");
    });
    let mut y = 1.0;
    super::movement::apply_vertical_push(&mut y, f64::INFINITY);
    assert_eq!(y, 1.0, "26.3 drops the infinite push");
}

/// A strafe that has finished its path draws the flip once, steps one node along the
/// ring (six more on a flip) and then draws the flight height; a strafe still flying its
/// path draws the height only. With crystals the ring is the outer twelve nodes, without
/// them the middle eight.
#[test]
fn strafe_next_node_follows_the_flip_draw_and_the_ring() {
    for (crystals, clockwise, flip) in [
        (0, false, false),
        (0, true, true),
        (2, false, true),
        (2, true, false),
    ] {
        let seed = (0_i64..10_000)
            .find(|&seed| (JavaRandom::new(seed).next_int(8) == 0) == flip)
            .expect("a seed for this flip");
        let mut h = PhaseHarness::new(Vec3::new(30.5, 90.0, 0.5));
        h.world.context().entity_random.set_seed(seed);
        let mut phase = phases::combat::StrafePhase {
            target: Some(Vec3::new(1000.0, 90.0, 0.5)),
            clockwise,
            ..Default::default()
        };
        h.world.add_player(crate::world::PlayerFacts::standing(
            0,
            Vec3::new(500.5, 64.0, 0.5),
        ));
        let fight = Some(phases::DragonFightLink {
            alive_crystals: crystals,
            previously_killed: false,
        });
        let mut cx = phases::PhaseCx {
            world: &mut h.world,
            id: 0,
            body: &mut h.body,
            history: &h.history,
            nodes: &mut h.nodes,
            fight,
            fight_origin: (0, 0, 0),
        };
        phase.tick(&mut cx, Some(EntityRef::Player(0)));

        let mut sim = JavaRandom::new(seed);
        let flipped = sim.next_int(8) == 0;
        let turned = clockwise != flipped;
        let start = cx.find_closest_node();
        let mut index = i32::try_from(start).unwrap() + if turned { 1 } else { -1 };
        if flipped {
            index += 6;
        }
        let goal = if crystals > 0 {
            index.rem_euclid(12)
        } else {
            (index - 12).rem_euclid(8) + 12
        };
        let mut expected = cx
            .find_path(start, usize::try_from(goal).unwrap(), None)
            .expect("a ring path");
        expected.advance();
        let node = expected.next_node_pos();
        expected.advance();
        assert_eq!(phase.clockwise, turned);
        assert_eq!(phase.path.as_ref(), Some(&expected));
        sim.next_float();
        let flown_to = phase.target.expect("a flight target");
        assert_eq!(
            (flown_to.x, flown_to.z),
            (f64::from(node.0), f64::from(node.2))
        );
        assert_eq!(cx.random().next_int(1000), sim.next_int(1000));

        // The path is still being flown: no flip draw, only the height of the next node.
        if !expected.is_done() {
            phase.target = Some(Vec3::new(1000.0, 90.0, 0.5));
            phase.tick(&mut cx, Some(EntityRef::Player(0)));
            sim.next_float();
            assert_eq!(phase.clockwise, turned);
            assert_eq!(cx.random().next_int(1000), sim.next_int(1000));
        }
    }
}

// =============================================================================================
// The player searches: `TargetingConditions.forCombat()` as each caller sets it
// =============================================================================================

use crate::world::PlayerFacts;
use plank_types::GameMode;

/// A survival player at `feet`.
fn survivor(feet: Vec3) -> PlayerFacts {
    PlayerFacts::standing(1, feet)
}

/// The players a combat search never takes: creative, spectator, dead and `Invulnerable`.
fn never_targets(feet: Vec3) -> [(&'static str, PlayerFacts); 4] {
    let mut creative = survivor(feet);
    creative.game_mode = GameMode::Creative;
    let mut spectator = survivor(feet);
    spectator.game_mode = GameMode::Spectator;
    spectator.spectator = true;
    let mut dead = survivor(feet);
    dead.alive = false;
    let mut invulnerable = survivor(feet);
    invulnerable.invulnerable = true;
    [
        ("creative", creative),
        ("spectator", spectator),
        ("dead", dead),
        ("invulnerable", invulnerable),
    ]
}

/// `survivor` with the invisibility effect and every armour slot filled or none.
fn unseen(feet: Vec3, armoured: bool) -> PlayerFacts {
    let mut player = survivor(feet);
    player.invisible = true;
    if armoured {
        player.armor =
            [plank_items::ItemId::from_name("minecraft:iron_helmet").expect("helmet"); 4];
    }
    player
}

/// A sneaking survival player.
fn sneaker(feet: Vec3) -> PlayerFacts {
    let mut player = survivor(feet);
    player.sneaking = true;
    player
}

/// The dragon of the search tests: in the sitting scanning phase at `(0.5, 64, 0.5)`, with
/// `player` in the level.
fn perched(player: PlayerFacts, difficulty: i32) -> PhaseHarness {
    let mut h = PhaseHarness::new(Vec3::new(0.5, 64.0, 0.5));
    h.world.context().environment.difficulty = difficulty;
    h.world.add_player(player);
    h.set_phase(phases::DragonPhase::SittingScanning);
    h
}

/// What the perched dragon does about a player: it attacks (tick 26), or leaves at tick 100
/// and charges, or leaves at tick 100.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Verdict {
    Attacks,
    Charges,
    Leaves,
}

/// Runs the scan out and names what came of it.
fn verdict_of(h: &mut PhaseHarness) -> Verdict {
    for _ in 0..25 {
        h.tick();
    }
    assert_eq!(h.states.current, phases::DragonPhase::SittingScanning);
    h.tick();
    if h.states.current == phases::DragonPhase::SittingAttacking {
        return Verdict::Attacks;
    }
    for _ in 26..99 {
        h.tick();
    }
    assert_eq!(h.states.current, phases::DragonPhase::SittingScanning);
    h.tick();
    match h.states.current {
        phases::DragonPhase::ChargingPlayer => Verdict::Charges,
        phases::DragonPhase::Takeoff => Verdict::Leaves,
        other => panic!("after 100 ticks: {other:?}"),
    }
}

fn verdict(player: PlayerFacts) -> Verdict {
    verdict_of(&mut perched(player, 2))
}

/// Ten blocks away (within the scan's 20) and fifty (within the charge's 150 only).
const NEAR: Vec3 = Vec3::new(10.5, 64.0, 0.5);
const FAR: Vec3 = Vec3::new(50.5, 64.0, 0.5);

/// The scan and the charge never take a creative, spectator, dead or invulnerable player.
#[test]
fn dragon_targeting_scan_and_charge_skip_unattackable_players() {
    for feet in [NEAR, FAR] {
        for (name, player) in never_targets(feet) {
            assert_eq!(verdict(player), Verdict::Leaves, "{name} at {feet:?}");
        }
    }
    assert_eq!(verdict(survivor(NEAR)), Verdict::Attacks);
    assert_eq!(verdict(survivor(FAR)), Verdict::Charges);
    // `EnderDragon.canAttack` has no peaceful exception.
    assert_eq!(
        verdict_of(&mut perched(survivor(NEAR), 0)),
        Verdict::Attacks
    );
    assert_eq!(verdict_of(&mut perched(survivor(FAR), 0)), Verdict::Charges);
    // The scan alone looks at most ten blocks up or down; the charge does not.
    let below = Vec3::new(10.5, 53.0, 0.5);
    assert_eq!(verdict(survivor(below)), Verdict::Charges);
}

/// The scan's 20 blocks and the charge's 150 shrink with invisibility and sneaking, never
/// below two.
#[test]
fn dragon_targeting_scan_and_charge_scale_the_range_by_visibility() {
    let at = |x: f64| Vec3::new(0.5 + x, 64.0, 0.5);
    // Invisible without armour: 20 * 0.07 (so 2) and 150 * 0.07 = 10.5.
    assert_eq!(verdict(unseen(at(1.9), false)), Verdict::Attacks);
    assert_eq!(verdict(unseen(at(10.0), false)), Verdict::Charges);
    assert_eq!(verdict(unseen(at(12.0), false)), Verdict::Leaves);
    // Invisible in full armour: 20 * 0.7 = 14 and 150 * 0.7 = 105.
    assert_eq!(verdict(unseen(at(13.0), true)), Verdict::Attacks);
    assert_eq!(verdict(unseen(at(16.0), true)), Verdict::Charges);
    assert_eq!(verdict(unseen(at(110.0), true)), Verdict::Leaves);
    // Sneaking: 16 and 120.
    assert_eq!(verdict(sneaker(at(15.0))), Verdict::Attacks);
    assert_eq!(verdict(sneaker(at(18.0))), Verdict::Charges);
    assert_eq!(verdict(sneaker(at(125.0))), Verdict::Leaves);
}

/// A wall between the dragon's eye and the player's.
fn wall(world: &mut crate::world::memory::MemoryWorld, block: &str) {
    for y in 60..76 {
        for z in -2..3 {
            world.put(BlockPos::new(5, y, z), fixture::state(block));
        }
    }
}

/// The scan and the charge need line of sight, and the dragon's sensing is never cleared
/// (`EnderDragon.aiStep` runs no `serverAiStep`): the first answer about a player stays.
#[test]
fn dragon_targeting_scan_keeps_its_first_line_of_sight() {
    for feet in [NEAR, FAR] {
        let mut h = perched(survivor(feet), 2);
        wall(&mut h.world, "stone");
        assert_eq!(verdict_of(&mut h), Verdict::Leaves, "hidden at {feet:?}");
        wall(&mut h.world, "air");
        h.set_phase(phases::DragonPhase::SittingScanning);
        assert_eq!(verdict_of(&mut h), Verdict::Leaves, "still unseen");
    }
    let mut h = perched(survivor(NEAR), 2);
    assert_eq!(verdict_of(&mut h), Verdict::Attacks);
    wall(&mut h.world, "stone");
    h.set_phase(phases::DragonPhase::SittingScanning);
    assert_eq!(verdict_of(&mut h), Verdict::Attacks, "still seen");
}

/// The phases a perched dragon goes through, with the ticks each lasted, up to the takeoff.
fn perched_cycle(player: PlayerFacts) -> (Vec<(phases::DragonPhase, u32)>, phases::DragonPhase) {
    let mut h = perched(player, 2);
    let mut seen = Vec::new();
    let mut ticks = 0;
    while h.states.is_sitting() && seen.len() < 20 {
        let phase = h.states.current;
        h.tick();
        ticks += 1;
        if h.states.current != phase {
            seen.push((phase, ticks));
            ticks = 0;
        }
    }
    (seen, h.states.current)
}

/// Beside a creative player the perched dragon scans 100 ticks and takes off without a
/// charge; a survival player gets four rounds of scan, roar and flame first.
#[test]
fn dragon_targeting_perched_cycle() {
    use phases::DragonPhase::{SittingAttacking, SittingFlaming, SittingScanning, Takeoff};
    let mut creative = survivor(NEAR);
    creative.game_mode = GameMode::Creative;
    assert_eq!(
        perched_cycle(creative),
        (vec![(SittingScanning, 100)], Takeoff)
    );
    let round = [
        (SittingScanning, 26),
        (SittingAttacking, 41),
        (SittingFlaming, 200),
    ];
    assert_eq!(perched_cycle(survivor(NEAR)), (round.repeat(4), Takeoff));
}

/// The holding pattern's and the landing approach's search from the podium block `(0, 64, 0)`.
fn podium_visitor(players: &[PlayerFacts], difficulty: i32, sealed: bool) -> Option<i32> {
    let mut h = PhaseHarness::new(Vec3::new(0.5, 90.0, 0.5));
    h.world.context().environment.difficulty = difficulty;
    for player in players {
        h.world.add_player(*player);
    }
    if sealed {
        wall(&mut h.world, "stone");
    }
    let cx = phases::PhaseCx {
        world: &mut h.world,
        id: 0,
        body: &mut h.body,
        history: &h.history,
        nodes: &mut h.nodes,
        fight: None,
        fight_origin: (0, 0, 0),
    };
    phases::nearest_player_to(&cx, (0, 64, 0)).map(|(who, _)| who.id())
}

/// The podium search is combat targeting with no range and no line of sight: invisible,
/// sneaking, hidden and faraway players count, peaceful ones too.
#[test]
fn dragon_targeting_podium_search() {
    for (name, player) in never_targets(NEAR) {
        assert_eq!(podium_visitor(&[player], 2, false), None, "{name}");
    }
    let found = [
        ("survival", survivor(NEAR)),
        ("invisible", unseen(NEAR, false)),
        ("armoured", unseen(NEAR, true)),
        ("sneaking", sneaker(NEAR)),
        ("faraway", survivor(Vec3::new(900.5, 64.0, 0.5))),
    ];
    for (name, player) in found {
        assert_eq!(podium_visitor(&[player], 2, false), Some(1), "{name}");
    }
    assert_eq!(podium_visitor(&[survivor(NEAR)], 2, true), Some(1));
    assert_eq!(podium_visitor(&[survivor(NEAR)], 0, false), Some(1));
}

/// The nearest is measured from the podium block's coordinates, not its centre; the first
/// in join order wins a tie.
#[test]
fn dragon_targeting_podium_search_order() {
    let mut first = survivor(Vec3::new(-2.0, 64.0, 0.0));
    first.entity_id = 1;
    let mut second = survivor(Vec3::new(2.4, 64.0, 0.0));
    second.entity_id = 2;
    assert_eq!(podium_visitor(&[first, second], 2, false), Some(1));
    let mut mirrored = survivor(Vec3::new(2.0, 64.0, 0.0));
    mirrored.entity_id = 3;
    assert_eq!(podium_visitor(&[first, mirrored], 2, false), Some(1));
    assert_eq!(podium_visitor(&[mirrored, first], 2, false), Some(3));
}

/// A destroyed crystal beside a holding dragon, broken by `by` (no player: the nearest one
/// counts): who is credited and whether the dragon turns to strafe.
fn crystal_broken(
    player: PlayerFacts,
    difficulty: i32,
    by: Option<i32>,
) -> (Option<EntityRef>, bool) {
    let (mut world, id, _ids) = world_with_dragon_parts();
    world.context().environment.difficulty = difficulty;
    let crystal = static_crystal(&mut world, Vec3::new(5.5, 64.0, 0.5));
    world.add_player(player);
    record::of_mut(&mut world, id).unwrap().nearest_crystal = Some(crystal);
    record::set_phase(&mut world, id, phases::DragonPhase::HoldingPattern);
    on_crystal_destroyed(&mut world, id, crystal, Vec3::new(5.5, 64.0, 0.5), by);
    let source = last_damage_source(&world, id).expect("a damage event");
    let phase = record::of(&world, id).unwrap().phases.current;
    (source.causing, phase == phases::DragonPhase::StrafePlayer)
}

/// The crystal's nearest-player search has no targeter: combat rules of the target and no
/// player on peaceful. The holding pattern's reaction asks `dragon.canAttack(player)`.
#[test]
fn dragon_targeting_destroyed_crystal() {
    for (name, player) in never_targets(NEAR) {
        assert_eq!(crystal_broken(player, 2, None), (None, false), "{name}");
        let (_, strafes) = crystal_broken(player, 2, Some(1));
        assert!(!strafes, "{name} breaks the crystal");
    }
    let one = Some(EntityRef::Player(1));
    assert_eq!(crystal_broken(survivor(NEAR), 2, None), (one, true));
    assert_eq!(crystal_broken(unseen(NEAR, false), 2, None), (one, true));
    assert_eq!(crystal_broken(survivor(NEAR), 0, None), (None, false));
    assert_eq!(crystal_broken(survivor(NEAR), 0, Some(1)), (one, true));
}

/// `EnderDragon.canAttack`: `canBeSeenAsEnemy`, on every difficulty.
#[test]
fn dragon_targeting_can_attack() {
    let (mut world, id, _ids) = world_with_dragon_parts();
    world.context().environment.difficulty = 0;
    let mut players = crate::entity::players::NoPlayers;
    let cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    for (name, player) in never_targets(NEAR) {
        let facts = crate::entity::mob::player_facts(&player);
        assert!(!can_attack(&cx, &facts), "{name}");
    }
    let facts = crate::entity::mob::player_facts(&survivor(NEAR));
    assert!(
        can_attack(&cx, &facts),
        "a survival player, on peaceful too"
    );
}

/// The head and the neck are set back from the body's yaw by `yRotA * 0.01` radians
/// (`EnderDragon.aiStep`), in the flight as on the podium, in both versions.
#[test]
fn dragon_head_and_neck_trail_the_turn() {
    use crate::interaction::place_context::{mth_cos, mth_sin};
    use phases::DragonPhase::{Landing, SittingScanning};
    use plank_data::{GameVersion, game_data};

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        for phase in [SittingScanning, Landing] {
            game_data::with_version(version, || {
                let mut world = crate::world::memory::MemoryWorld::new();
                world.put(BlockPos::new(0, 0, 0), fixture::state("stone"));
                let id = world.add_mob(TYPE, Vec3::new(20.5, 80.0, 20.5));
                record::set_phase(&mut world, id, phase);
                record::of_mut(&mut world, id).unwrap().y_rot_a = 40.0;
                world.step(1);
                let lag = record::of(&world, id).unwrap().y_rot_a;
                assert!(lag.abs() > 1.0, "{version:?} {phase:?}: still turning");
                let base = &world.context_ref().entities.get(id).unwrap().base;
                let angle = base.yaw * (std::f32::consts::PI / 180.0) - lag * 0.01;
                let parts = mob(&world, id).mob.parts.as_ref().unwrap();
                for (name, reach) in [("head", 6.5_f32), ("neck", 5.5)] {
                    let part = parts.by_name(name).unwrap().pos;
                    let x = base.pos.x + f64::from(mth_sin(f64::from(angle)) * reach);
                    let z = base.pos.z + f64::from(-mth_cos(f64::from(angle)) * reach);
                    assert!(
                        (part.x - x).abs() < 1.0e-9 && (part.z - z).abs() < 1.0e-9,
                        "{version:?} {phase:?} {name}: {part:?}, expected x {x} z {z}"
                    );
                }
            });
        }
    }
}
