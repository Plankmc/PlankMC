//! Leaving the end through its exit portal towards a respawn position whose chunks are not
//! loaded: the player waits outside the end until they are, then arrives where the official
//! server puts it.

use plank_game::blocks::families::state::with;
use plank_game::living::respawn::RespawnConfig;
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_ports::LevelId;
use plank_protocol::packets::play::{
    AcceptTeleportation, ClientCommand, ClientCommandAction, GameEvent, MovePlayerPos,
    PlayerPosition, Respawn, Serverbound,
};
use plank_types::{BlockPos, Vec3};

use super::levels::{run, saved_in, state_with_levels, three_levels};
use super::*;
use crate::game::player::LevelTransition;

/// Where the far respawn points are, well outside what the spawn or the end platform load.
const FAR: i32 = 4000;

type Game = (
    ServerState,
    Arc<plank_ports::testing::MemoryStorage>,
    Channel,
    Recorder,
);

fn block(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

fn put(state: &mut ServerState, level: LevelId, pos: BlockPos, block: u16) {
    state.in_level(level, false, |state| {
        state
            .level_blocks()
            .set_block_default(pos, block, UpdateFlags(18));
    });
}

fn state_at(state: &mut ServerState, level: LevelId, pos: BlockPos) -> u16 {
    state
        .in_level(level, false, |state| state.level_blocks().state(pos))
        .unwrap()
}

fn ready(state: &mut ServerState, level: LevelId, pos: BlockPos) -> bool {
    state
        .in_level(level, false, |state| {
            state.world.chunks.is_ready(pos.chunk())
        })
        .unwrap()
}

/// A stone floor of `radius` around `centre`, at its height.
fn floor(state: &mut ServerState, level: LevelId, centre: BlockPos, radius: i32) {
    for x in -radius..=radius {
        for z in -radius..=radius {
            let pos = BlockPos::new(centre.x + x, centre.y, centre.z + z);
            put(state, level, pos, block("minecraft:stone"));
        }
    }
}

/// Alex in the overworld, over a floor around the world spawn.
fn game() -> Game {
    let (mut state, storage, rx) =
        state_with_levels(three_levels(), &[LevelId::NETHER, LevelId::END]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 8);
    floor(&mut state, LevelId::OVERWORLD, BlockPos::new(0, -61, 0), 12);
    (state, storage, rx, alex)
}

/// Moves `connection` to `pos` of `level`, confirms the teleport and ticks until the chunks
/// are there.
fn visit(game: &mut Game, connection: ConnectionId, client: &Recorder, level: LevelId, pos: Vec3) {
    let (state, storage, rx, _) = game;
    state.change_level(connection, LevelTransition::new(level, pos, 0.0, 0.0));
    confirm(state, connection, client);
    run(state, storage, rx, 12);
}

fn confirm(state: &mut ServerState, connection: ConnectionId, client: &Recorder) {
    let teleport = super::dimension::all::<PlayerPosition>(client)
        .pop()
        .unwrap();
    state.handle(
        Inbound::Packet {
            connection,
            packet: Serverbound::AcceptTeleportation(AcceptTeleportation {
                teleport_id: teleport.teleport_id,
                x: teleport.x,
                y: teleport.y,
                z: teleport.z,
                yaw: teleport.yaw,
                pitch: teleport.pitch,
            }),
        },
        Instant::now(),
    );
}

/// Puts a bed (its head at `head`) on a floor in the overworld, visiting it with Alex.
fn far_bed(game: &mut Game, head: BlockPos) {
    let alex = game.3.clone();
    visit(
        game,
        1,
        &alex,
        LevelId::OVERWORLD,
        Vec3::new(f64::from(head.x) + 3.5, -60.0, f64::from(head.z) + 0.5),
    );
    let state = &mut game.0;
    floor(
        state,
        LevelId::OVERWORLD,
        BlockPos::new(head.x, -61, head.z),
        4,
    );
    let bed = block("minecraft:red_bed");
    put(state, LevelId::OVERWORLD, head, with(bed, "part", "head"));
    put(
        state,
        LevelId::OVERWORLD,
        BlockPos::new(head.x, head.y, head.z + 1),
        with(bed, "part", "foot"),
    );
}

fn set_respawn(
    state: &mut ServerState,
    connection: ConnectionId,
    level: &str,
    pos: BlockPos,
    forced: bool,
) {
    let player = state.players.get_mut(&connection).unwrap();
    player.living_mut().respawn.set_config_in(
        level,
        Some(RespawnConfig {
            pos,
            yaw: 0.0,
            pitch: 0.0,
            forced,
        }),
    );
}

/// `connection` stands on the end's platform, having seen the credits, long enough for
/// every other chunk to unload.
fn wait_in_the_end(game: &mut Game, players: &[(ConnectionId, &Recorder)]) {
    for &(connection, client) in players {
        visit(
            game,
            connection,
            client,
            LevelId::END,
            Vec3::new(100.5, 49.0, 0.5),
        );
    }
    let (state, storage, rx, alex) = game;
    for &(connection, _) in players {
        let player = state.players.get_mut(&connection).unwrap();
        player.mark_credits_seen();
    }
    run(state, storage, rx, 400);
    for &(connection, _) in players {
        *state.players.get_mut(&connection).unwrap().portal_state().0 = 0;
    }
    super::dimension::clear(alex);
}

fn open_exit(state: &mut ServerState) {
    put(
        state,
        LevelId::END,
        BlockPos::new(100, 49, 0),
        block("minecraft:end_portal"),
    );
}

/// Ticks until Alex left the end.
fn travel(game: &mut Game) {
    let (state, storage, rx, _) = game;
    for _ in 0..200 {
        run(state, storage, rx, 1);
        if state.player_level(1) != Some(LevelId::END) {
            break;
        }
    }
    assert_ne!(
        state.player_level(1),
        Some(LevelId::END),
        "Alex left the end"
    );
}

fn missing_block_messages(alex: &Recorder) -> usize {
    super::dimension::all::<GameEvent>(alex)
        .iter()
        .filter(|event| event.event == 0)
        .count()
}

fn near(pos: Vec3, block: BlockPos) {
    let dx = pos.x - (f64::from(block.x) + 0.5);
    let dz = pos.z - (f64::from(block.z) + 0.5);
    assert!(
        dx.abs() <= 2.5 && dz.abs() <= 2.5 && (pos.y - f64::from(block.y)).abs() <= 1.0,
        "{pos:?} is not beside {block:?}"
    );
}

fn at_the_spawn(pos: Vec3) {
    assert!(
        pos.x.abs() <= 11.0 && pos.z.abs() <= 11.0 && (pos.y - -60.0).abs() < 1e-6,
        "on the floor at the world spawn: {pos:?}"
    );
}

/// The exit waits for a far bed's chunks and arrives beside it, with no message.
#[test]
fn the_exit_reaches_a_far_bed() {
    let mut game = game();
    let bed = BlockPos::new(FAR, -60, FAR);
    far_bed(&mut game, bed);
    set_respawn(&mut game.0, 1, "minecraft:overworld", bed, false);
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    assert!(!ready(&mut game.0, LevelId::OVERWORLD, bed));
    open_exit(&mut game.0);
    travel(&mut game);
    let (state, _, _, alex) = &mut game;
    assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD));
    near(state.players[&1].pos(), bed);
    assert_eq!(missing_block_messages(alex), 0);
    assert_eq!(super::dimension::all::<Respawn>(alex).len(), 1);
    assert!(state.players[&1].living().respawn.config.is_some());
}

/// Without a respawn point the exit waits for the world spawn's chunks and stands on the
/// surface there.
#[test]
fn the_exit_reaches_an_unloaded_world_spawn() {
    let mut game = game();
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    assert!(!ready(
        &mut game.0,
        LevelId::OVERWORLD,
        BlockPos::new(0, -60, 0)
    ));
    open_exit(&mut game.0);
    travel(&mut game);
    at_the_spawn(game.0.players[&1].pos());
    assert_eq!(missing_block_messages(&game.3), 0);
}

/// A bed destroyed while its chunks were away: the message, then the world spawn.
#[test]
fn the_exit_reports_a_destroyed_bed() {
    let mut game = game();
    let bed = BlockPos::new(FAR, -60, FAR);
    far_bed(&mut game, bed);
    put(&mut game.0, LevelId::OVERWORLD, bed, 0);
    put(
        &mut game.0,
        LevelId::OVERWORLD,
        BlockPos::new(FAR, -60, FAR + 1),
        0,
    );
    set_respawn(&mut game.0, 1, "minecraft:overworld", bed, false);
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    open_exit(&mut game.0);
    travel(&mut game);
    at_the_spawn(game.0.players[&1].pos());
    assert_eq!(missing_block_messages(&game.3), 1);
}

/// A charged anchor in the nether is reached and keeps its charge.
#[test]
fn the_exit_reaches_an_anchor_without_using_its_charge() {
    let mut game = game();
    let anchor = BlockPos::new(FAR / 8, 64, FAR / 8);
    let alex = game.3.clone();
    visit(
        &mut game,
        1,
        &alex,
        LevelId::NETHER,
        Vec3::new(f64::from(anchor.x) + 3.5, 64.0, f64::from(anchor.z) + 0.5),
    );
    floor(
        &mut game.0,
        LevelId::NETHER,
        BlockPos::new(anchor.x, 63, anchor.z),
        4,
    );
    let charged = with(block("minecraft:respawn_anchor"), "charges", "1");
    put(&mut game.0, LevelId::NETHER, anchor, charged);
    set_respawn(&mut game.0, 1, "minecraft:the_nether", anchor, false);
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    assert!(!ready(&mut game.0, LevelId::NETHER, anchor));
    open_exit(&mut game.0);
    travel(&mut game);
    assert_eq!(game.0.player_level(1), Some(LevelId::NETHER));
    near(game.0.players[&1].pos(), anchor);
    assert_eq!(missing_block_messages(&game.3), 0);
    assert_eq!(state_at(&mut game.0, LevelId::NETHER, anchor), charged);
}

/// A forced point in the end itself, in unloaded chunks: the player moves there within the
/// end and keeps being part of it.
#[test]
fn the_exit_reaches_a_forced_point_in_the_end() {
    let mut game = game();
    let point = BlockPos::new(FAR, 70, FAR);
    set_respawn(&mut game.0, 1, "minecraft:the_end", point, true);
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    open_exit(&mut game.0);
    let (state, storage, rx, _) = &mut game;
    let wanted = Vec3::new(f64::from(FAR) + 0.5, 70.1, f64::from(FAR) + 0.5);
    for _ in 0..200 {
        run(state, storage, rx, 1);
        if state.players[&1].pos() == wanted {
            break;
        }
    }
    assert_eq!(state.players[&1].pos(), wanted);
    run(state, storage, rx, 12);
    assert!(!state.players[&1].body_removed());
    assert!(
        ready(state, LevelId::END, point),
        "the player holds its chunk"
    );
}

/// A chunk storage cannot read is made anew: the exit still ends.
#[test]
fn the_exit_does_not_wait_for_an_unreadable_chunk() {
    let mut game = game();
    let bed = BlockPos::new(FAR, -60, FAR);
    set_respawn(&mut game.0, 1, "minecraft:overworld", bed, false);
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    game.1.script_chunk(
        plank_ports::ChunkKey::new(LevelId::OVERWORLD, bed.chunk()),
        plank_ports::ChunkLoadResult::Corrupt {
            reason: "scripted".to_owned(),
        },
    );
    open_exit(&mut game.0);
    travel(&mut game);
    at_the_spawn(game.0.players[&1].pos());
}

/// While the chunks load the player is out of the end: it cannot move, and neither a move
/// nor the portal under it changes anything.
#[test]
fn a_waiting_player_neither_moves_nor_leaves_twice() {
    let mut game = game();
    let bed = BlockPos::new(FAR, -60, FAR);
    far_bed(&mut game, bed);
    set_respawn(&mut game.0, 1, "minecraft:overworld", bed, false);
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    open_exit(&mut game.0);
    let (state, storage, rx, alex) = &mut game;
    // Without the storage answering, the chunks stay away.
    for _ in 0..30 {
        state.tick(Instant::now());
    }
    assert_eq!(state.player_level(1), Some(LevelId::END));
    assert!(state.players[&1].body_removed());
    state.console_command("kill Alex");
    state.tick(Instant::now());
    assert!(!state.players[&1].is_dead());
    let before = state.players[&1].pos();
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: Serverbound::MovePlayerPos(MovePlayerPos {
                x: before.x + 1.0,
                y: before.y,
                z: before.z,
                flags: 0,
            }),
        },
        Instant::now(),
    );
    state.tick(Instant::now());
    assert_eq!(state.players[&1].pos(), before);
    run(state, storage, rx, 40);
    assert_eq!(state.player_level(1), Some(LevelId::OVERWORLD));
    assert!(!state.players[&1].body_removed());
    assert_eq!(super::dimension::all::<Respawn>(alex).len(), 1);
}

/// Alex leaves the server, then joins again from what was saved.
fn rejoin(game: &mut Game) -> Recorder {
    let (state, storage, rx, _) = game;
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    run(state, storage, rx, 400);
    join(state, storage, rx, 1, "Alex")
}

/// Quitting while the chunks load saves the player in the end's portal; the rejoin leaves
/// the end again.
#[test]
fn a_quit_while_waiting_is_taken_up_by_the_rejoin() {
    let mut game = game();
    let bed = BlockPos::new(FAR, -60, FAR);
    far_bed(&mut game, bed);
    set_respawn(&mut game.0, 1, "minecraft:overworld", bed, false);
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    open_exit(&mut game.0);
    for _ in 0..5 {
        game.0.tick(Instant::now());
    }
    assert_eq!(game.0.player_level(1), Some(LevelId::END));
    assert!(game.0.players[&1].body_removed());
    let alex = rejoin(&mut game);
    assert_eq!(game.0.player_level(1), Some(LevelId::END));
    game.3 = alex;
    travel(&mut game);
    near(game.0.players[&1].pos(), bed);
    assert_eq!(missing_block_messages(&game.3), 0);
}

/// Quitting during the credits: the rejoin leaves the end through the portal, waiting for
/// the bed's chunks.
#[test]
fn a_quit_in_the_credits_is_followed_by_an_exit_to_the_bed() {
    let mut game = game();
    let bed = BlockPos::new(FAR, -60, FAR);
    far_bed(&mut game, bed);
    set_respawn(&mut game.0, 1, "minecraft:overworld", bed, false);
    let alex = game.3.clone();
    visit(
        &mut game,
        1,
        &alex,
        LevelId::END,
        Vec3::new(100.5, 49.0, 0.5),
    );
    run(&mut game.0, &game.1, &game.2, 400);
    *game.0.players.get_mut(&1).unwrap().portal_state().0 = 0;
    open_exit(&mut game.0);
    run(&mut game.0, &game.1, &game.2, 3);
    assert!(game.0.players[&1].won_game());
    let alex = rejoin(&mut game);
    game.3 = alex;
    travel(&mut game);
    near(game.0.players[&1].pos(), bed);
    assert_eq!(missing_block_messages(&game.3), 0);
}

/// The respawn after the credits waits for a far bed too.
#[test]
fn the_respawn_after_the_credits_reaches_a_far_bed() {
    let mut game = game();
    let bed = BlockPos::new(FAR, -60, FAR);
    far_bed(&mut game, bed);
    set_respawn(&mut game.0, 1, "minecraft:overworld", bed, false);
    let alex = game.3.clone();
    visit(
        &mut game,
        1,
        &alex,
        LevelId::END,
        Vec3::new(100.5, 49.0, 0.5),
    );
    run(&mut game.0, &game.1, &game.2, 400);
    *game.0.players.get_mut(&1).unwrap().portal_state().0 = 0;
    open_exit(&mut game.0);
    run(&mut game.0, &game.1, &game.2, 3);
    assert!(game.0.players[&1].won_game());
    game.0.handle(
        Inbound::Packet {
            connection: 1,
            packet: Serverbound::ClientCommand(ClientCommand {
                action: ClientCommandAction::PerformRespawn,
            }),
        },
        Instant::now(),
    );
    travel(&mut game);
    near(game.0.players[&1].pos(), bed);
}

/// A server stop while a player waits saves it in the end, where it stood.
#[test]
fn a_stop_while_waiting_saves_the_player_in_the_end() {
    let mut game = game();
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    open_exit(&mut game.0);
    for _ in 0..5 {
        game.0.tick(Instant::now());
    }
    assert_eq!(game.0.player_level(1), Some(LevelId::END));
    assert!(game.0.players[&1].body_removed());
    game.0.shutdown();
    let save = game.1.player(uuid_of("Alex")).unwrap();
    assert_eq!(save.fields.dimension, LevelId::END);
    assert_eq!(save.fields.pos, [100.5, 49.0, 0.5]);
    let raw = save.raw.unwrap();
    assert_eq!(raw.int("PortalCooldown"), Some(0));
}

/// Two players leaving together each arrive at their own point.
#[test]
fn two_players_leave_the_end_at_once() {
    let mut game = game();
    let bed = BlockPos::new(FAR, -60, FAR);
    far_bed(&mut game, bed);
    game.1.script_player(uuid_of("Bea"), saved_in(1));
    let bea = join(&mut game.0, &game.1, &game.2, 2, "Bea");
    run(&mut game.0, &game.1, &game.2, 8);
    set_respawn(&mut game.0, 1, "minecraft:overworld", bed, false);
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex), (2, &bea)]);
    super::dimension::clear(&bea);
    open_exit(&mut game.0);
    let (state, storage, rx, alex) = &mut game;
    for _ in 0..200 {
        run(state, storage, rx, 1);
        if [1, 2]
            .iter()
            .all(|&c| state.player_level(c) == Some(LevelId::OVERWORLD))
        {
            break;
        }
    }
    near(state.players[&1].pos(), bed);
    at_the_spawn(state.players[&2].pos());
    assert_eq!(missing_block_messages(alex), 0);
    assert_eq!(missing_block_messages(&bea), 0);
}
