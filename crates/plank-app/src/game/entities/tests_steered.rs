//! A mob a player steers is simulated by that player's client, in a running game and a
//! frozen one alike: the server runs no AI for it, does not travel it and holds no motion
//! (`LivingEntity.travelRidden`, `canSimulateMovement`, `isEffectiveAi`); the client's
//! vehicle moves place it. A mob whose rider does not steer it keeps its AI and travel.

use std::sync::Arc;
use std::time::Instant;

use plank_game::entity::{EntityKind, mount};
use plank_nbt::Compound;
use plank_ports::testing::MemoryStorage;
use plank_protocol::packets::play;
use plank_types::Vec3;

use super::super::ServerState;
use super::super::tests::Recorder;
use super::tests::ready;
use super::tests_mount::confirm_teleports;

/// The steerable mobs with what their rider holds to steer them.
const STEERED: [(&str, Option<&str>); 3] = [
    ("minecraft:horse", None),
    ("minecraft:pig", Some("minecraft:carrot_on_a_stick")),
    (
        "minecraft:strider",
        Some("minecraft:warped_fungus_on_a_stick"),
    ),
];

fn saddled() -> Compound {
    let saddle = Compound::new()
        .with("id", "minecraft:saddle")
        .with("count", 1);
    Compound::new().with("equipment", Compound::new().with("saddle", saddle))
}

struct Scene {
    state: ServerState,
    recorder: Recorder,
    _storage: Arc<MemoryStorage>,
}

fn run(state: &mut ServerState, n: i32) {
    for _ in 0..n {
        state.tick(Instant::now());
    }
}

fn console(state: &mut ServerState, command: &str) {
    let (reply, _answer) = flume::bounded(1);
    state.handle(
        crate::game::Inbound::Rcon {
            id: 1,
            command: command.to_owned(),
            reply,
        },
        Instant::now(),
    );
}

/// The player, holding `item`, on a new `kind` summoned `height` blocks up.
fn scene(
    kind: &str,
    nbt: &Compound,
    item: Option<&str>,
    height: f64,
    frozen: bool,
) -> (Scene, i32) {
    let (mut state, storage, _channel, recorder) = ready(|_| {});
    if let Some(item) = item {
        console(&mut state, &format!("give @a {item}"));
    }
    if frozen {
        state.tick_rate.freeze_command(true);
    }
    run(&mut state, 1);
    let at = state.players[&1].pos();
    let mob = state
        .summon_entity(kind, Vec3::new(at.x, at.y + height, at.z), Some(nbt))
        .unwrap();
    let player = state.players[&1].entity_id();
    let (mut world, mut players) = state.entity_phase_parts();
    assert!(mount::mount_player(&mut world, &mut players, player, mob));
    let scene = Scene {
        state,
        recorder,
        _storage: storage,
    };
    (scene, mob)
}

fn base(state: &ServerState, id: i32) -> &plank_game::entity::EntityBase {
    &state.block_changes.context.entities.get(id).unwrap().base
}

fn mob(state: &ServerState, id: i32) -> &plank_game::entity::mob::Mob {
    match &state.block_changes.context.entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        other => panic!("not a mob: {other:?}"),
    }
}

/// `serverAiStep` counts `noActionTime` up; a watching player resets it every tick.
fn idle_ticks(state: &ServerState, id: i32) -> i32 {
    mob(state, id).mob.body.no_action_time
}

fn health(state: &ServerState, id: i32) -> f32 {
    mob(state, id).living.health
}

fn vehicle_move(state: &mut ServerState, to: Vec3, on_ground: bool) {
    state.handle_packet(
        1,
        play::Serverbound::MoveVehicle(play::MoveVehicle {
            x: to.x,
            y: to.y,
            z: to.z,
            yaw: 0.0,
            pitch: 0.0,
            on_ground,
        }),
    );
}

#[test]
fn a_steered_mob_without_vehicle_moves_neither_moves_nor_thinks() {
    for frozen in [false, true] {
        for (kind, item) in STEERED {
            let (mut scene, id) = scene(kind, &saddled(), item, 4.0, frozen);
            let before = base(&scene.state, id).pos;
            run(&mut scene.state, 20);
            let after = base(&scene.state, id);
            assert_eq!(after.pos, before, "{kind} frozen {frozen}");
            assert_eq!(after.motion, Vec3::ZERO, "{kind} frozen {frozen}");
            assert_eq!(idle_ticks(&scene.state, id), 0, "{kind} frozen {frozen}");
        }
    }
}

#[test]
fn a_steered_mob_stands_where_its_client_put_it() {
    for frozen in [false, true] {
        for (kind, item) in STEERED {
            let (mut scene, id) = scene(kind, &saddled(), item, 0.0, frozen);
            run(&mut scene.state, 2);
            confirm_teleports(&mut scene.state, &scene.recorder);
            let from = base(&scene.state, id).pos;
            let to = Vec3::new(from.x + 0.25, from.y, from.z + 0.125);
            vehicle_move(&mut scene.state, to, true);
            run(&mut scene.state, 10);
            let after = base(&scene.state, id);
            assert_eq!(after.pos, to, "{kind} frozen {frozen}");
            assert_eq!(after.motion, Vec3::ZERO, "{kind} frozen {frozen}");
        }
    }
}

/// The fall of a client-moved mob is judged from its vehicle moves alone.
#[test]
fn a_steered_horse_falls_once() {
    let (mut scene, id) = scene("minecraft:horse", &saddled(), None, 9.0, false);
    run(&mut scene.state, 2);
    confirm_teleports(&mut scene.state, &scene.recorder);
    let top = base(&scene.state, id).pos;
    let full = health(&scene.state, id);
    vehicle_move(
        &mut scene.state,
        Vec3::new(top.x, top.y - 4.0, top.z),
        false,
    );
    run(&mut scene.state, 1);
    assert_eq!(health(&scene.state, id), full, "still in the air");
    vehicle_move(&mut scene.state, Vec3::new(top.x, top.y - 9.0, top.z), true);
    run(&mut scene.state, 1);
    let hurt = health(&scene.state, id);
    assert!(hurt < full, "{full} -> {hurt}");
    run(&mut scene.state, 30);
    assert!(health(&scene.state, id) >= hurt, "no second fall");
}

#[test]
fn a_mob_left_by_its_rider_takes_up_travel_and_ai_again() {
    let (mut scene, id) = scene("minecraft:horse", &saddled(), None, 4.0, false);
    run(&mut scene.state, 5);
    let before = base(&scene.state, id).pos;
    let player = scene.state.players[&1].entity_id();
    let (mut world, mut players) = scene.state.entity_phase_parts();
    mount::dismount_player(&mut world, &mut players, player);
    run(&mut scene.state, 5);
    assert!(base(&scene.state, id).pos.y < before.y);
    assert!(idle_ticks(&scene.state, id) > 0);
}

/// No saddle, or no steering item in hand: the rider only sits on it.
#[test]
fn a_mob_its_rider_does_not_steer_keeps_travel_and_ai() {
    for (kind, nbt) in [
        ("minecraft:horse", Compound::new()),
        ("minecraft:pig", saddled()),
        ("minecraft:strider", saddled()),
    ] {
        let (mut scene, id) = scene(kind, &nbt, None, 4.0, false);
        let before = base(&scene.state, id).pos;
        run(&mut scene.state, 5);
        assert!(base(&scene.state, id).pos.y < before.y, "{kind}");
        assert!(idle_ticks(&scene.state, id) > 0, "{kind}");
    }
}

/// The second seat of a steered camel: its rider's own AI goes on.
#[test]
fn a_mob_passenger_beside_the_steering_player_is_untouched() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    // The passenger's id comes first, so that the camel ticks it after its despawn check.
    let cow = state.summon_entity("minecraft:cow", at, None).unwrap();
    let camel = state
        .summon_entity("minecraft:camel", at, Some(&saddled()))
        .unwrap();
    let player = state.players[&1].entity_id();
    let (mut world, mut players) = state.entity_phase_parts();
    assert!(mount::mount_player(&mut world, &mut players, player, camel));
    assert!(mount::mount(&mut state.level_blocks(), cow, camel));
    run(&mut state, 5);
    assert_eq!(idle_ticks(&state, camel), 0, "the steered camel");
    assert!(idle_ticks(&state, cow) > 0, "the cow beside the player");
}
