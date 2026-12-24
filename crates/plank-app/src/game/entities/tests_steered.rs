//! A mob a player steers is simulated by that player's client, in a running game and a
//! frozen one alike: the server runs no AI for it, does not travel it and holds no motion
//! (`LivingEntity.travelRidden`, `canSimulateMovement`, `isEffectiveAi`); the client's
//! vehicle moves place it. A mob whose rider does not steer it keeps its AI and travel.

use std::sync::Arc;
use std::time::Instant;

use plank_game::entity::mob::steer::boost_state;
use plank_game::entity::{EntityKind, mount};
use plank_nbt::Compound;
use plank_ports::testing::MemoryStorage;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{self, SoundEventRef, input_flags, player_command_action};
use plank_protocol::types::VarInt;
use plank_types::Vec3;

use super::super::ServerState;
use super::super::tests::Recorder;
use super::tests::{decode, packets, ready};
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

fn packet(state: &mut ServerState, packet: play::Serverbound) {
    state.handle_packet(1, packet);
}

/// A stone floor under the mob `id` and the blocks it is moved over.
fn floor(state: &mut ServerState, id: i32) {
    let at = base(state, id).pos;
    let (x, y, z) = (at.x.floor(), at.y.floor() - 1.0, at.z.floor());
    console(
        state,
        &format!(
            "fill {} {y} {} {} {y} {} minecraft:stone",
            x - 2.0,
            z - 2.0,
            x + 22.0,
            z + 2.0
        ),
    );
}

/// How often the sound `name` was sent to the player.
fn heard(recorder: &Recorder, name: &str) -> usize {
    let id = plank_game::entity::mob::sounds::sound_id(name).unwrap();
    let wanted = SoundEventRef::Registry(i32::try_from(id).unwrap());
    packets(recorder)
        .iter()
        .filter(|(kind, body)| *kind == cb::SOUND && decode::<play::Sound>(body).sound == wanted)
        .count()
}

/// A saddled, not silent horse on a floor, moved 36 flat steps by its rider, who holds
/// `keys`: how often its step, wooden step and gallop sounds were sent.
fn ridden_horse_sounds(keys: u8) -> [usize; 3] {
    let (mut scene, id) = scene("minecraft:horse", &saddled(), None, 0.0, false);
    floor(&mut scene.state, id);
    run(&mut scene.state, 2);
    confirm_teleports(&mut scene.state, &scene.recorder);
    packet(
        &mut scene.state,
        play::Serverbound::PlayerInput(play::PlayerInput { flags: keys }),
    );
    let from = base(&scene.state, id).pos;
    vehicle_move(&mut scene.state, from, true);
    scene.recorder.0.lock().unwrap().clear();
    for i in 1..=36 {
        let to = Vec3::new(from.x + 0.5 * f64::from(i), from.y, from.z);
        vehicle_move(&mut scene.state, to, true);
        assert!(base(&scene.state, id).on_ground, "move {i}");
        run(&mut scene.state, 1);
    }
    [
        "minecraft:entity.horse.step",
        "minecraft:entity.horse.step_wood",
        "minecraft:entity.horse.gallop",
    ]
    .map(|name| heard(&scene.recorder, name))
}

#[test]
fn a_ridden_horse_is_heard_stepping_and_galloping_over_flat_ground() {
    let [_, wood, gallop] = ridden_horse_sounds(input_flags::FORWARD);
    assert!(wood > 0 && gallop > 0, "wood {wood} gallop {gallop}");
    // 26.3 keeps the gallop counter on the server whatever the keys are.
    let [_, wood, gallop] = ridden_horse_sounds(0);
    assert!(wood > 0 && gallop > 0, "wood {wood} gallop {gallop}");
}

#[test]
fn a_ridden_horse_without_forward_key_does_not_gallop_in_26_4() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let [_, wood, gallop] = ridden_horse_sounds(input_flags::FORWARD);
        assert!(wood > 0 && gallop > 0, "wood {wood} gallop {gallop}");
        let [_, wood, gallop] = ridden_horse_sounds(0);
        assert!(wood > 0 && gallop == 0, "wood {wood} gallop {gallop}");
    });
}

/// `Entity.move`: a client-moved vehicle with no vertical movement keeps its vertical
/// collision and ground flags.
#[test]
fn a_flat_vehicle_move_keeps_the_vertical_flags() {
    for (kind, item) in [("minecraft:horse", None), ("minecraft:oak_boat", None)] {
        let nbt = if kind == "minecraft:horse" {
            saddled()
        } else {
            Compound::new()
        };
        let (mut scene, id) = scene(kind, &nbt, item, 0.0, false);
        floor(&mut scene.state, id);
        run(&mut scene.state, 2);
        confirm_teleports(&mut scene.state, &scene.recorder);
        let from = base(&scene.state, id).pos;
        // One move down against the floor sets all three flags.
        vehicle_move(
            &mut scene.state,
            Vec3::new(from.x, from.y - 0.5, from.z),
            true,
        );
        assert!(base(&scene.state, id).vertical_collision_below, "{kind}");
        let landed = base(&scene.state, id).pos;
        vehicle_move(
            &mut scene.state,
            Vec3::new(landed.x + 0.25, landed.y, landed.z),
            true,
        );
        let after = base(&scene.state, id);
        assert!(after.vertical_collision, "{kind}");
        assert!(after.vertical_collision_below, "{kind}");
        assert!(after.on_ground, "{kind}");
    }
}

/// `handleMoveVehicle` resets a living vehicle's fall distance on a climbable block
/// before it moves; a horse never counts as climbing.
#[test]
fn a_vehicle_move_off_a_climbable_block_starts_the_fall_again() {
    for (kind, item, climbs) in [
        ("minecraft:pig", Some("minecraft:carrot_on_a_stick"), true),
        (
            "minecraft:strider",
            Some("minecraft:warped_fungus_on_a_stick"),
            true,
        ),
        ("minecraft:horse", None, false),
    ] {
        let (mut scene, id) = scene(kind, &saddled(), item, 12.0, false);
        run(&mut scene.state, 2);
        confirm_teleports(&mut scene.state, &scene.recorder);
        let top = base(&scene.state, id).pos;
        vehicle_move(
            &mut scene.state,
            Vec3::new(top.x, top.y - 4.0, top.z),
            false,
        );
        assert!(base(&scene.state, id).fall_distance > 3.9, "{kind}");
        let block = base(&scene.state, id).block_pos();
        console(
            &mut scene.state,
            &format!(
                "setblock {} {} {} minecraft:cave_vines",
                block.x, block.y, block.z
            ),
        );
        vehicle_move(
            &mut scene.state,
            Vec3::new(top.x, top.y - 4.25, top.z),
            false,
        );
        let fallen = base(&scene.state, id).fall_distance;
        if climbs {
            assert!(fallen < 0.5, "{kind} {fallen}");
        } else {
            assert!(fallen > 4.0, "{kind} {fallen}");
        }
    }
}

/// `handlePlayerKnownMovement` of a vehicle move, and `getKnownMovement` of the vehicle a
/// player steers.
#[test]
fn a_vehicle_move_is_the_known_movement_of_rider_and_vehicle() {
    let (mut scene, id) = scene("minecraft:horse", &saddled(), None, 0.0, false);
    run(&mut scene.state, 2);
    confirm_teleports(&mut scene.state, &scene.recorder);
    packet(
        &mut scene.state,
        play::Serverbound::ClientTickEnd(play::ClientTickEnd),
    );
    scene
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .set_last_action_ms(0);
    let from = base(&scene.state, id).pos;
    vehicle_move(
        &mut scene.state,
        Vec3::new(from.x + 0.25, from.y, from.z + 0.125),
        true,
    );
    let moved = Vec3::new(0.25, 0.0, 0.125);
    assert_eq!(scene.state.players[&1].vitals().known_movement, moved);
    assert!(scene.state.players[&1].last_action_ms() > 0);
    let facts = scene.state.player_facts();
    let world = scene.state.level_blocks().with_players(facts);
    let seen = plank_game::enchant::location::facts_from_world(
        &world,
        plank_game::entity::EntityRef::Stored(id),
    )
    .unwrap();
    assert_eq!(seen.known_movement, moved);
    drop(world);
    // A client tick without a move leaves none.
    packet(
        &mut scene.state,
        play::Serverbound::ClientTickEnd(play::ClientTickEnd),
    );
    packet(
        &mut scene.state,
        play::Serverbound::ClientTickEnd(play::ClientTickEnd),
    );
    assert_eq!(scene.state.players[&1].vitals().known_movement, Vec3::ZERO);
}

/// `vehicle.getControllingPassenger() == this.player`: a rider that does not steer moves
/// nothing, and hears of the real position once it claims to be a block away.
#[test]
fn a_vehicle_move_of_a_rider_that_does_not_steer_is_refused() {
    for (kind, nbt) in [
        ("minecraft:horse", Compound::new().with("NoAI", true)),
        ("minecraft:pig", saddled().with("NoAI", true)),
    ] {
        let (mut scene, id) = scene(kind, &nbt, None, 0.0, false);
        run(&mut scene.state, 2);
        confirm_teleports(&mut scene.state, &scene.recorder);
        let from = base(&scene.state, id).pos;
        scene.recorder.0.lock().unwrap().clear();
        vehicle_move(
            &mut scene.state,
            Vec3::new(from.x + 3.0, from.y, from.z),
            true,
        );
        assert_eq!(base(&scene.state, id).pos, from, "{kind}");
        let corrections = packets(&scene.recorder)
            .iter()
            .filter(|(sent, _)| *sent == cb::MOVE_VEHICLE)
            .count();
        assert_eq!(corrections, 1, "{kind}");
    }
}

/// `tickRidden` on the server: the boost counts and the mob turns with its rider.
#[test]
fn a_ridden_pig_and_strider_count_their_boost_and_turn_with_the_rider() {
    for (kind, item) in [STEERED[1], STEERED[2]] {
        let (mut scene, id) = scene(kind, &saddled(), item, 0.0, false);
        run(&mut scene.state, 2);
        confirm_teleports(&mut scene.state, &scene.recorder);
        packet(
            &mut scene.state,
            play::Serverbound::UseItem(play::UseItem {
                hand: plank_protocol::packets::play::InteractionHand::MainHand,
                sequence: VarInt(1),
                yaw: 70.0,
                pitch: 20.0,
            }),
        );
        let total = boost_state(mob(&scene.state, id)).unwrap().boost_time_total;
        assert!(total > 100, "{kind}: no boost");
        run(&mut scene.state, 60);
        let boost = boost_state(mob(&scene.state, id)).unwrap();
        assert_eq!(boost.boost_time, 60, "{kind}");
        assert_eq!(base(&scene.state, id).yaw, 70.0, "{kind}");
        assert_eq!(base(&scene.state, id).pitch, 10.0, "{kind}");
    }
}

/// `Camel.tick` of a ridden camel: the dash flag goes off on the ground and the cooldown
/// counts down.
#[test]
fn a_ridden_camel_ends_its_dash_and_counts_the_cooldown_down() {
    let (mut scene, id) = scene("minecraft:camel", &saddled(), None, 0.0, false);
    floor(&mut scene.state, id);
    // A new camel first finishes its standing pose change, during which it cannot jump.
    run(&mut scene.state, 100);
    confirm_teleports(&mut scene.state, &scene.recorder);
    let at = base(&scene.state, id).pos;
    vehicle_move(&mut scene.state, at, true);
    let rider = scene.state.players[&1].entity_id();
    packet(
        &mut scene.state,
        play::Serverbound::PlayerCommand(play::PlayerCommand {
            entity_id: VarInt(rider),
            action: VarInt(player_command_action::START_RIDING_JUMP),
            data: VarInt(100),
        }),
    );
    let dash = |state: &ServerState| {
        let camel = plank_game::entity::mob::kinds::camel::state(mob(state, id)).unwrap();
        (camel.dashing, camel.dash_cooldown)
    };
    assert_eq!(dash(&scene.state), (true, 55));
    run(&mut scene.state, 5);
    assert_eq!(dash(&scene.state), (true, 50));
    run(&mut scene.state, 5);
    assert_eq!(dash(&scene.state), (false, 45));
    run(&mut scene.state, 45);
    assert_eq!(dash(&scene.state), (false, 0));
}

/// The other steerable mobs, through the real entity tick.
#[test]
fn a_steered_camel_ghast_and_nautilus_neither_move_nor_think() {
    let harness = Compound::new()
        .with("id", "minecraft:white_harness")
        .with("count", 1);
    let harnessed = Compound::new().with("equipment", Compound::new().with("body", harness));
    for (kind, equipped) in [
        ("minecraft:camel", saddled()),
        ("minecraft:happy_ghast", harnessed),
        ("minecraft:nautilus", saddled()),
    ] {
        let (mut ridden, id) = scene(kind, &equipped, None, 4.0, false);
        let before = base(&ridden.state, id).pos;
        run(&mut ridden.state, 20);
        let after = base(&ridden.state, id);
        assert_eq!(after.pos, before, "{kind}");
        assert_eq!(after.motion, Vec3::ZERO, "{kind}");
        assert_eq!(idle_ticks(&ridden.state, id), 0, "{kind}");
        // Without the equipment the rider only sits on it.
        let (mut sat_on, id) = scene(kind, &Compound::new(), None, 4.0, false);
        run(&mut sat_on.state, 20);
        assert!(idle_ticks(&sat_on.state, id) > 0, "{kind}");
    }
}

/// `ServerPlayer.getKnownMovement` and `OldMinecartBehavior.getKnownMovement`: a passenger
/// that does not steer moves as its vehicle does, a minecart at most 0.4 a horizontal axis.
#[test]
fn a_passenger_that_does_not_steer_has_the_vehicles_known_movement() {
    for (kind, nbt, motion, known) in [
        (
            "minecraft:horse",
            Compound::new().with("NoAI", true),
            Vec3::new(0.75, 0.0, -0.5),
            Vec3::new(0.75, 0.0, -0.5),
        ),
        (
            "minecraft:minecart",
            Compound::new(),
            Vec3::new(0.75, 0.0, -0.5),
            Vec3::new(0.4, 0.0, -0.4),
        ),
    ] {
        let (mut scene, id) = scene(kind, &nbt, None, 0.0, false);
        scene
            .state
            .block_changes
            .context
            .entities
            .get_mut(id)
            .unwrap()
            .base
            .motion = motion;
        let player = scene.state.players[&1].entity_id();
        let facts = scene.state.player_facts();
        let world = scene.state.level_blocks().with_players(facts);
        let seen = plank_game::enchant::location::facts_from_world(
            &world,
            plank_game::entity::EntityRef::Player(player),
        )
        .unwrap();
        assert_eq!(seen.known_movement, known, "{kind}");
    }
}

/// `Camel.tickRidden` stands a sitting camel up on the controller's `zza`, which only the
/// rider's client sets: the server leaves it sitting under a held forward key.
#[test]
fn a_sitting_camel_stays_down_under_a_held_forward_key() {
    let nbt = saddled().with("LastPoseTick", -1_i64);
    let (mut scene, id) = scene("minecraft:camel", &nbt, None, 0.0, false);
    packet(
        &mut scene.state,
        play::Serverbound::PlayerInput(play::PlayerInput {
            flags: input_flags::FORWARD,
        }),
    );
    run(&mut scene.state, 80);
    let camel = plank_game::entity::mob::kinds::camel::state(mob(&scene.state, id)).unwrap();
    assert!(camel.sitting(), "{camel:?}");
}

/// Sends a vehicle move by `delta` from where the vehicle `id` stands, as a client's first
/// move of a tick.
fn drive(ridden: &mut Scene, id: i32, delta: Vec3) {
    run(&mut ridden.state, 2);
    confirm_teleports(&mut ridden.state, &ridden.recorder);
    packet(
        &mut ridden.state,
        play::Serverbound::ClientTickEnd(play::ClientTickEnd),
    );
    let from = base(&ridden.state, id).pos;
    vehicle_move(
        &mut ridden.state,
        Vec3::new(from.x + delta.x, from.y + delta.y, from.z + delta.z),
        true,
    );
}

/// A cow without AI at `offset` from the player.
fn cow_beside(state: &mut ServerState, offset: Vec3) -> i32 {
    let at = state.players[&1].pos();
    let at = Vec3::new(at.x + offset.x, at.y + offset.y, at.z + offset.z);
    let nbt = Compound::new().with("NoAI", true);
    state
        .summon_entity("minecraft:cow", at, Some(&nbt))
        .unwrap()
}

/// `Player.canCriticalAttack` refuses a passenger.
#[test]
fn a_rider_lands_no_critical_hit() {
    let (mut ridden, id) = scene("minecraft:horse", &saddled(), None, 0.0, false);
    floor(&mut ridden.state, id);
    run(&mut ridden.state, 70);
    confirm_teleports(&mut ridden.state, &ridden.recorder);
    let cow = cow_beside(&mut ridden.state, Vec3::new(0.0, -1.0, 1.5));
    let before = health(&ridden.state, cow);
    ridden
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .living_mut()
        .fall_distance = 5.0;
    packet(
        &mut ridden.state,
        play::Serverbound::Attack(play::Attack {
            entity_id: VarInt(cow),
        }),
    );
    assert_eq!(before - health(&ridden.state, cow), 1.0);
}

/// `LivingEntity.rideTick` resets the fall distance and `Player.tick` takes a passenger off
/// the ground.
#[test]
fn a_ride_tick_resets_the_fall_and_leaves_the_ground() {
    let (mut ridden, id) = scene("minecraft:horse", &saddled(), None, 0.0, false);
    floor(&mut ridden.state, id);
    run(&mut ridden.state, 2);
    confirm_teleports(&mut ridden.state, &ridden.recorder);
    ridden
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .living_mut()
        .fall_distance = 5.0;
    run(&mut ridden.state, 1);
    let player = &ridden.state.players[&1];
    assert_eq!(player.living().fall_distance, 0.0);
    assert!(!player.on_ground());
}

#[test]
fn a_rider_pushes_nothing_of_its_own_vehicle() {
    let nbt = Compound::new().with("NoAI", true);
    let (mut ridden, id) = scene("minecraft:horse", &nbt, None, 0.0, false);
    run(&mut ridden.state, 2);
    // Beside the player, not exactly under it: a push needs some distance.
    let context = &mut ridden.state.block_changes.context;
    context.entities.get_mut(id).unwrap().base.pos.x += 0.3;
    context.entities.moved(id);
    let before = base(&ridden.state, id).motion;
    ridden.state.players_server_travel();
    assert_eq!(base(&ridden.state, id).motion, before);
}

#[test]
fn a_throw_from_a_mount_carries_the_mounts_movement() {
    let item = Some("minecraft:snowball");
    let (mut ridden, id) = scene("minecraft:horse", &saddled(), item, 0.0, false);
    drive(&mut ridden, id, Vec3::new(0.25, 0.0, 0.0));
    packet(
        &mut ridden.state,
        play::Serverbound::UseItem(play::UseItem {
            hand: plank_protocol::packets::play::InteractionHand::MainHand,
            sequence: VarInt(1),
            yaw: 0.0,
            pitch: 0.0,
        }),
    );
    let thrown = ridden
        .state
        .block_changes
        .context
        .entities
        .iter()
        .find(|e| matches!(e.kind, EntityKind::Projectile(_)))
        .unwrap();
    assert!(thrown.base.motion.x > 0.2, "{:?}", thrown.base.motion);
}

#[test]
fn a_spear_charge_from_a_mount_has_the_mounts_speed() {
    let item = Some("minecraft:iron_spear");
    let tame = Compound::new().with("Tame", 1i8).with("NoAI", 1i8);
    let (mut ridden, id) = scene("minecraft:horse", &tame, item, 0.0, false);
    run(&mut ridden.state, 70);
    let cow = cow_beside(&mut ridden.state, Vec3::new(0.0, 0.9, 3.0));
    // The rider does not steer: its own movement is none, the speed is the horse's.
    let horse = ridden
        .state
        .block_changes
        .context
        .entities
        .get_mut(id)
        .unwrap();
    horse.base.compute_speed();
    horse.base.pos.z += 0.5;
    horse.base.compute_speed();
    horse.base.pos.z -= 0.5;
    let player = ridden.state.players.get_mut(&1).unwrap();
    let spear = player.main_hand_stack();
    let living = player.living_mut();
    living.use_state.start(
        plank_game::interaction::place_context::Hand::Main,
        spear,
        72_000,
    );
    living.weapons.kinetic_due = Some(20);
    let before = health(&ridden.state, cow);
    ridden.state.kinetic_charge(1);
    assert!(health(&ridden.state, cow) < before);
}

#[test]
fn a_rider_in_a_berry_bush_is_hurt_while_its_mount_moves() {
    let (mut ridden, id) = scene("minecraft:horse", &saddled(), None, 0.0, false);
    floor(&mut ridden.state, id);
    run(&mut ridden.state, 70);
    console(&mut ridden.state, "gamemode survival @a");
    let feet = ridden.state.players[&1].pos();
    let (x, y, z) = (feet.x.floor(), feet.y.floor(), feet.z.floor());
    console(
        &mut ridden.state,
        &format!("setblock {x} {} {z} minecraft:dirt", y - 1.0),
    );
    console(
        &mut ridden.state,
        &format!("setblock {x} {y} {z} minecraft:sweet_berry_bush[age=3]"),
    );
    drive(&mut ridden, id, Vec3::new(0.02, 0.0, 0.0));
    let before = ridden.state.players[&1].living().health;
    run(&mut ridden.state, 1);
    assert!(ridden.state.players[&1].living().health < before);
}

/// A saddled horse 0.3 above a slime floor, moved by its client onto it while it holds the
/// downward motion `falling`.
fn landed_on_slime(falling: f64) -> (Scene, i32) {
    let (mut ridden, id) = scene("minecraft:horse", &saddled(), None, 0.0, false);
    floor(&mut ridden.state, id);
    let ground = base(&ridden.state, id).pos.y;
    drive(&mut ridden, id, Vec3::new(0.0, 0.3, 0.0));
    let at = base(&ridden.state, id).pos;
    assert!(at.y > ground + 0.25, "the horse was not lifted: {at:?}");
    console(
        &mut ridden.state,
        &format!(
            "fill {} {y} {} {} {y} {} minecraft:slime_block",
            at.x.floor() - 2.0,
            at.z.floor() - 2.0,
            at.x.floor() + 3.0,
            at.z.floor() + 3.0,
            y = ground.floor() - 1.0,
        ),
    );
    ridden
        .state
        .block_changes
        .context
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .motion
        .y = falling;
    // Just past the floor: the move collides, and the client's position is kept.
    vehicle_move(
        &mut ridden.state,
        Vec3::new(at.x, ground - 0.001, at.z),
        true,
    );
    let landed = base(&ridden.state, id);
    assert!(landed.vertical_collision_below);
    assert!(
        (landed.pos.y - ground).abs() < 0.01,
        "not landed: {:?}",
        landed.pos
    );
    (ridden, id)
}

/// `Entity.move`: the bounce of a client-moved entity is its client's (`canSimulateMovement`).
#[test]
fn a_vehicle_move_onto_slime_does_not_bounce() {
    let (ridden, id) = landed_on_slime(-0.5);
    assert_eq!(base(&ridden.state, id).motion, Vec3::new(0.0, -0.5, 0.0));
}

/// `execute if predicate` reads the command source's player: here the forward key of its
/// last input packet.
#[test]
fn a_command_predicate_reads_the_players_input() {
    let (mut ridden, _) = scene("minecraft:camel", &saddled(), None, 0.0, false);
    let asked = |state: &mut ServerState| {
        let (reply, answer) = flume::bounded(1);
        state.handle(
            crate::game::Inbound::Rcon {
                id: 1,
                command: "execute as @a if predicate {type:\"minecraft:entity_properties\",entity:\"this\",predicate:{\"minecraft:type_specific/player\":{input:{forward:true}}}}"
                    .to_owned(),
                reply,
            },
            Instant::now(),
        );
        run(state, 1);
        format!("{:?}", answer.try_recv())
    };
    let before = asked(&mut ridden.state);
    assert!(!before.contains("passed"), "{before}");
    packet(
        &mut ridden.state,
        play::Serverbound::PlayerInput(play::PlayerInput {
            flags: input_flags::FORWARD,
        }),
    );
    let after = asked(&mut ridden.state);
    assert!(after.contains("passed"), "{before} then {after}");
}

/// The source player's vehicle is read live.
#[test]
fn a_command_predicate_reads_the_players_vehicle() {
    let (mut ridden, _) = scene("minecraft:camel", &saddled(), None, 0.0, false);
    let (reply, answer) = flume::bounded(1);
    ridden.state.handle(
        crate::game::Inbound::Rcon {
            id: 1,
            command: "execute as @a if predicate {type:\"minecraft:entity_properties\",entity:\"this\",predicate:{vehicle:{}}}"
                .to_owned(),
            reply,
        },
        Instant::now(),
    );
    run(&mut ridden.state, 1);
    let answer = format!("{:?}", answer.try_recv());
    assert!(answer.contains("passed"), "{answer}");
}

/// The answer of `execute {chain} if predicate {entity_properties this predicate}`.
fn predicate_answer(state: &mut ServerState, chain: &str, predicate: &str) -> String {
    let (reply, answer) = flume::bounded(1);
    state.handle(
        crate::game::Inbound::Rcon {
            id: 1,
            command: format!(
                "execute {chain} if predicate {{type:\"minecraft:entity_properties\",entity:\"this\",predicate:{predicate}}}"
            ),
            reply,
        },
        Instant::now(),
    );
    format!("{:?}", answer.try_recv())
}

/// The source entity's own facts: its position (`positioned` moves the origin only), a
/// player's water, and a stored mob's vehicle and equipment.
#[test]
fn a_command_predicate_reads_the_source_entity_itself() {
    let (mut ridden, _) = scene("minecraft:camel", &saddled(), None, 0.0, false);
    let far = "{location:{position:{x:{min:900}}}}";
    let answer = predicate_answer(&mut ridden.state, "positioned 1000 64 0 as @a", far);
    assert!(!answer.contains("passed"), "{answer}");

    let wet = "{flags:{is_in_water:true}}";
    let answer = predicate_answer(&mut ridden.state, "as @a", wet);
    assert!(!answer.contains("passed"), "{answer}");
    let player = ridden.state.players.get_mut(&1).unwrap();
    player.vitals_mut().body.was_touching_water = true;
    let answer = predicate_answer(&mut ridden.state, "as @a", wet);
    assert!(answer.contains("passed"), "{answer}");

    let at = ridden.state.players[&1].pos();
    let pig = ridden
        .state
        .summon_entity(
            "minecraft:pig",
            at,
            Some(&Compound::new().with("NoAI", true)),
        )
        .unwrap();
    let zombie = ridden
        .state
        .summon_entity(
            "minecraft:zombie",
            at,
            Some(&Compound::new().with("NoAI", true)),
        )
        .unwrap();
    assert!(mount::mount(&mut ridden.state.level_blocks(), zombie, pig));
    let answer = predicate_answer(
        &mut ridden.state,
        "as @e[type=minecraft:zombie]",
        "{vehicle:{}}",
    );
    assert!(answer.contains("passed"), "{answer}");
}

/// `Entity.saveWithoutId`: `data get` gives a passenger its vehicle's x and z.
#[test]
fn a_riders_data_position_is_the_vehicles_x_and_z() {
    let (mut ridden, id) = scene("minecraft:camel", &saddled(), None, 0.0, false);
    run(&mut ridden.state, 2);
    let vehicle = base(&ridden.state, id).pos;
    let own = ridden.state.players[&1].pos();
    assert!((own.z - vehicle.z).abs() > 0.1, "the driver sits forward");
    let data = crate::game::commands::builtin::data::player_data(&mut ridden.state, 1);
    assert_eq!(data.numbers("Pos").unwrap(), [vehicle.x, own.y, vehicle.z]);
}

/// Paper's `handleMoveVehicle` returns for an immobile player.
#[test]
fn a_dead_or_sleeping_rider_does_not_move_its_vehicle() {
    for asleep in [false, true] {
        let (kind, item) = STEERED[0];
        let (mut scene, id) = scene(kind, &saddled(), item, 0.0, false);
        run(&mut scene.state, 2);
        confirm_teleports(&mut scene.state, &scene.recorder);
        let from = base(&scene.state, id).pos;
        let player = scene.state.players.get_mut(&1).unwrap();
        if asleep {
            let pos = plank_types::BlockPos::new(0, -60, 0);
            player.set_sleeping(Some(plank_game::entity::players::SleepInfo {
                pos,
                timer: 0,
            }));
        } else {
            player.living_mut().health = 0.0;
        }
        vehicle_move(
            &mut scene.state,
            Vec3::new(from.x + 0.25, from.y, from.z),
            true,
        );
        assert_eq!(base(&scene.state, id).pos, from, "asleep {asleep}");
    }
}
