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

/// Alex's pearl in `level`, floating at `pos`; its id.
fn floating_pearl(state: &mut ServerState, level: LevelId, pos: Vec3) -> i32 {
    use plank_game::entity::projectile::Projectile;
    use plank_game::entity::{Entity, EntityBase, EntityKind, types};

    let type_id = types::type_id("minecraft:ender_pearl").unwrap();
    let info = types::info(type_id).unwrap();
    let mut projectile = Projectile::for_type("minecraft:ender_pearl").unwrap();
    projectile.common.owner = Some(uuid_of("Alex").as_u128());
    let mut base = EntityBase::new(0, 0, type_id, pos, info.width, info.height);
    base.old_pos = pos;
    base.no_gravity = true;
    state
        .in_level(level, false, |state| {
            state.add_store_entity(Entity {
                base,
                kind: EntityKind::Projectile(Box::new(projectile)),
            })
        })
        .unwrap()
}

fn has_entity(state: &mut ServerState, level: LevelId, id: i32) -> bool {
    state
        .in_level(level, false, |state| {
            state.block_changes.context.entities.get(id).is_some()
        })
        .unwrap()
}

/// A pearl held far from everything by its own ticket outlives its owner's wait.
#[test]
fn a_pearl_in_the_overworld_outlives_the_wait() {
    let mut game = game();
    let alex = game.3.clone();
    let at = Vec3::new(-3999.5, -50.0, -3999.5);
    visit(&mut game, 1, &alex, LevelId::OVERWORLD, at);
    let pearl = floating_pearl(&mut game.0, LevelId::OVERWORLD, at);
    wait_in_the_end(&mut game, &[(1, &alex)]);
    assert!(has_entity(&mut game.0, LevelId::OVERWORLD, pearl));
    open_exit(&mut game.0);
    travel(&mut game);
    run(&mut game.0, &game.1, &game.2, 5);
    assert!(has_entity(&mut game.0, LevelId::OVERWORLD, pearl));
}

/// A pearl in the end is neither lost nor moved while its owner waits.
#[test]
fn a_pearl_in_the_end_waits_with_its_owner() {
    let mut game = game();
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    let at = Vec3::new(100.5, 60.0, 0.5);
    let pearl = floating_pearl(&mut game.0, LevelId::END, at);
    open_exit(&mut game.0);
    // Without the storage answering, the chunks stay away.
    for _ in 0..10 {
        game.0.tick(Instant::now());
    }
    assert!(game.0.players[&1].body_removed());
    assert!(has_entity(&mut game.0, LevelId::END, pearl));
    travel(&mut game);
    assert!(has_entity(&mut game.0, LevelId::END, pearl));
}

fn start_waiting(game: &mut Game) {
    open_exit(&mut game.0);
    for _ in 0..5 {
        game.0.tick(Instant::now());
    }
    assert!(game.0.players[&1].body_removed());
}

/// `/tp` of a waiting player to another level moves it there, and the exit is forgotten.
#[test]
fn a_tp_of_a_waiting_player_to_another_level_wins() {
    let mut game = game();
    let bed = BlockPos::new(FAR, -60, FAR);
    far_bed(&mut game, bed);
    set_respawn(&mut game.0, 1, "minecraft:overworld", bed, false);
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    start_waiting(&mut game);
    super::dimension::clear(&alex);
    game.0.console_command("tp Alex 10.5 -60 10.5");
    assert_eq!(game.0.player_level(1), Some(LevelId::OVERWORLD));
    assert!(!game.0.players[&1].body_removed());
    run(&mut game.0, &game.1, &game.2, 60);
    assert_eq!(game.0.players[&1].pos(), Vec3::new(10.5, -60.0, 10.5));
    assert_eq!(super::dimension::all::<Respawn>(&alex).len(), 1);
}

/// `/tp` of a waiting player inside the end keeps it there.
#[test]
fn a_tp_of_a_waiting_player_inside_the_end_wins() {
    let mut game = game();
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    start_waiting(&mut game);
    game.0
        .console_command("execute in minecraft:the_end run tp Alex 110.5 70 10.5");
    assert!(!game.0.players[&1].body_removed());
    run(&mut game.0, &game.1, &game.2, 60);
    assert_eq!(game.0.player_level(1), Some(LevelId::END));
    assert_eq!(game.0.players[&1].pos(), Vec3::new(110.5, 70.0, 10.5));
}

/// A diamond stack on the cursor and a stone stack in the 2x2 grid.
fn hold_stacks(state: &mut ServerState) {
    let player = state.players.get_mut(&1).unwrap();
    let menu = &mut player.inventory_mut().menus.inventory;
    menu.local[0] = plank_items::ItemSlot::from_stack(stack("minecraft:stone", 3));
    menu.core.carried = stack("minecraft:diamond", 7);
}

fn stack(name: &str, count: i32) -> plank_items::ItemStack {
    plank_items::ItemStack::of(plank_items::ItemId::from_name(name).unwrap(), count)
}

/// The held stacks are in the saved inventory, whole, and nothing lies in the end.
fn assert_saved_with_the_stacks(game: &mut Game) {
    let save = game.1.player(uuid_of("Alex")).unwrap();
    let inventory = save.fields.items.unwrap().inventory;
    let count = |name: &str| -> i32 {
        inventory
            .iter()
            .filter(|entry| entry.string("id") == Some(name))
            .map(|entry| entry.int("count").unwrap_or(1))
            .sum()
    };
    assert_eq!(count("minecraft:diamond"), 7, "{inventory:?}");
    assert_eq!(count("minecraft:stone"), 3, "{inventory:?}");
    let lying = game
        .0
        .in_level(LevelId::END, false, |state| state.item_count())
        .unwrap();
    assert_eq!(lying, 0);
}

#[test]
fn a_quit_while_waiting_keeps_the_held_stacks() {
    let mut game = game();
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    start_waiting(&mut game);
    hold_stacks(&mut game.0);
    game.0
        .handle(Inbound::Leave { connection: 1 }, Instant::now());
    game.1.complete_all();
    assert_saved_with_the_stacks(&mut game);
}

#[test]
fn a_stop_while_waiting_keeps_the_held_stacks() {
    let mut game = game();
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    start_waiting(&mut game);
    hold_stacks(&mut game.0);
    game.0.shutdown();
    assert_saved_with_the_stacks(&mut game);
}

/// With `disable-end-credits` the first exit waits for a far bed like a later one.
#[test]
fn an_exit_without_credits_reaches_a_far_bed() {
    let mut game = game();
    Arc::make_mut(&mut game.0.settings).disable_end_credits = true;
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
    super::dimension::clear(&alex);
    open_exit(&mut game.0);
    travel(&mut game);
    near(game.0.players[&1].pos(), bed);
    assert!(
        super::dimension::all::<GameEvent>(&alex)
            .iter()
            .all(|event| event.event != 4)
    );
}

/// An adventure default game mode takes the spawn column's height fix-up, once its chunk is
/// there.
#[test]
fn the_exit_in_adventure_mode_takes_the_spawn_column() {
    let mut game = game();
    Arc::make_mut(&mut game.0.settings).game_mode = plank_types::GameMode::Adventure;
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    open_exit(&mut game.0);
    travel(&mut game);
    assert_eq!(game.0.players[&1].pos(), Vec3::new(0.5, -60.0, 0.5));
}

/// A block action predicted by a waiting client is acknowledged, so it takes it back.
#[test]
fn a_waiting_client_s_block_action_is_acknowledged() {
    use plank_protocol::packets::play::{BlockChangedAck, PlayerAction, PlayerActionKind};

    let mut game = game();
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    start_waiting(&mut game);
    super::dimension::clear(&alex);
    game.0.handle(
        Inbound::Packet {
            connection: 1,
            packet: Serverbound::PlayerAction(PlayerAction {
                action: PlayerActionKind::StartDestroyBlock,
                pos: BlockPos::new(100, 48, 0),
                face: plank_protocol::types::direction::UP,
                sequence: plank_protocol::types::VarInt(9),
            }),
        },
        Instant::now(),
    );
    game.0.tick(Instant::now());
    let acks = super::dimension::all::<BlockChangedAck>(&alex);
    assert!(acks.iter().any(|ack| ack.sequence.0 == 9));
}

/// A connection that can close under the server.
struct Closing {
    client: Recorder,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

impl ClientSink for Closing {
    fn send(&self, message: Outbound) -> Result<(), SinkClosed> {
        if self.closed.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(SinkClosed);
        }
        self.client.send(message)
    }
}

/// A kick (a command, a time out, an idle or duplicate login kick all end like it) marks the
/// player disconnected before it is removed.
#[test]
fn a_kick_while_waiting_keeps_the_held_stacks() {
    let mut game = game();
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    start_waiting(&mut game);
    hold_stacks(&mut game.0);
    game.0
        .players
        .get_mut(&1)
        .unwrap()
        .kick(plank_types::TextComponent::text("bye"));
    game.0.tick(Instant::now());
    assert!(game.0.players.is_empty());
    game.1.complete_all();
    assert_saved_with_the_stacks(&mut game);
}

/// A plain leave whose connection is already closed.
#[test]
fn a_leave_on_a_closed_connection_keeps_the_held_stacks() {
    let mut game = game();
    game.1.script_player(uuid_of("Bea"), saved_in(1));
    let alex = game.3.clone();
    game.0
        .handle(Inbound::Leave { connection: 1 }, Instant::now());
    game.1.complete_all();
    let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    game.0.handle(
        Inbound::Join(JoinRequest {
            connection: 1,
            profile: GameProfile::offline("Alex"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(Closing {
                client: alex.clone(),
                closed: Arc::clone(&closed),
            }),
        }),
        Instant::now(),
    );
    run(&mut game.0, &game.1, &game.2, 8);
    wait_in_the_end(&mut game, &[(1, &alex)]);
    start_waiting(&mut game);
    hold_stacks(&mut game.0);
    closed.store(true, std::sync::atomic::Ordering::Relaxed);
    game.0
        .handle(Inbound::Leave { connection: 1 }, Instant::now());
    game.1.complete_all();
    assert_saved_with_the_stacks(&mut game);
}

fn pearls(state: &mut ServerState, level: LevelId) -> usize {
    use plank_game::entity::EntityKind;
    use plank_game::entity::projectile::ProjectileKind;

    state
        .in_level(level, false, |state| {
            state
                .block_changes
                .context
                .entities
                .iter()
                .filter(|entity| {
                    matches!(&entity.kind, EntityKind::Projectile(p)
                        if matches!(p.kind, ProjectileKind::EnderPearl(_)))
                })
                .count()
        })
        .unwrap()
}

fn pearl_pos(state: &mut ServerState, level: LevelId, id: i32) -> Vec3 {
    state
        .in_level(level, false, |state| {
            state
                .block_changes
                .context
                .entities
                .get(id)
                .unwrap()
                .base
                .pos
        })
        .unwrap()
}

/// A rising pearl of Alex's in the end, which stands still while Alex waits and rises again
/// once `leave` ended the wait.
fn the_pearl_ticks_again(leave: impl FnOnce(&mut Game)) {
    let mut game = game();
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex)]);
    let pearl = floating_pearl(&mut game.0, LevelId::END, Vec3::new(100.5, 60.0, 0.5));
    start_waiting(&mut game);
    game.0.in_level(LevelId::END, false, |state| {
        let entity = state.block_changes.context.entities.get_mut(pearl).unwrap();
        entity.base.motion = Vec3::new(0.0, 0.05, 0.0);
    });
    let held = pearl_pos(&mut game.0, LevelId::END, pearl);
    for _ in 0..5 {
        game.0.tick(Instant::now());
    }
    assert_eq!(pearl_pos(&mut game.0, LevelId::END, pearl), held);
    leave(&mut game);
    assert!(!game.0.players[&1].body_removed());
    let before = pearl_pos(&mut game.0, LevelId::END, pearl);
    run(&mut game.0, &game.1, &game.2, 5);
    assert!(pearl_pos(&mut game.0, LevelId::END, pearl).y > before.y);
}

#[test]
fn the_pearl_ticks_again_after_the_arrival() {
    the_pearl_ticks_again(travel);
}

#[test]
fn the_pearl_ticks_again_after_a_tp() {
    the_pearl_ticks_again(|game| game.0.console_command("tp Alex 10.5 -60 10.5"));
}

#[test]
fn the_pearl_ticks_again_after_a_return_to_the_level() {
    the_pearl_ticks_again(|game| {
        game.0
            .console_command("execute in minecraft:the_end run tp Alex 110.5 70 10.5");
    });
}

/// A wait far longer than a pearl ticket (40 ticks) and the unload delay: the pearl far from
/// everything is still there, once.
#[test]
fn a_long_wait_keeps_the_pearl() {
    let mut game = game();
    let alex = game.3.clone();
    let at = Vec3::new(-3999.5, -50.0, -3999.5);
    visit(&mut game, 1, &alex, LevelId::OVERWORLD, at);
    let pearl = floating_pearl(&mut game.0, LevelId::OVERWORLD, at);
    wait_in_the_end(&mut game, &[(1, &alex)]);
    open_exit(&mut game.0);
    // The spawn's chunks are slow: nothing answers for 600 ticks.
    for _ in 0..600 {
        game.0.tick(Instant::now());
    }
    assert!(game.0.players[&1].body_removed());
    assert!(has_entity(&mut game.0, LevelId::OVERWORLD, pearl));
    travel(&mut game);
    run(&mut game.0, &game.1, &game.2, 50);
    assert!(has_entity(&mut game.0, LevelId::OVERWORLD, pearl));
    assert_eq!(pearls(&mut game.0, LevelId::OVERWORLD), 1);
}

/// A quit after such a wait leaves one pearl: in its level or in the player's saved data.
#[test]
fn a_quit_after_a_long_wait_keeps_one_pearl() {
    let mut game = game();
    let alex = game.3.clone();
    let at = Vec3::new(-3999.5, -50.0, -3999.5);
    visit(&mut game, 1, &alex, LevelId::OVERWORLD, at);
    floating_pearl(&mut game.0, LevelId::OVERWORLD, at);
    wait_in_the_end(&mut game, &[(1, &alex)]);
    open_exit(&mut game.0);
    for _ in 0..600 {
        game.0.tick(Instant::now());
    }
    game.0
        .handle(Inbound::Leave { connection: 1 }, Instant::now());
    game.1.complete_all();
    let raw = game.1.player(uuid_of("Alex")).unwrap().raw.unwrap();
    let saved = raw.list("ender_pearls").map_or(0, <[_]>::len);
    assert_eq!(pearls(&mut game.0, LevelId::OVERWORLD) + saved, 1);
}

/// The `ender_pearls` of Alex's last save.
fn saved_pearls(game: &Game) -> usize {
    game.1.complete_all();
    let raw = game.1.player(uuid_of("Alex")).unwrap().raw.unwrap();
    assert!(raw.compound("RootVehicle").is_none());
    raw.list("ender_pearls").map_or(0, <[_]>::len)
}

fn live_pearls(state: &mut ServerState) -> [usize; 2] {
    [LevelId::OVERWORLD, LevelId::END].map(|level| pearls(state, level))
}

/// A waiting player with a pearl in two levels: `/save-all` and the rolling save have both
/// in its data and leave them in their levels, a quit or a stop moves them into its data, and
/// the rejoin brings them back.
#[test]
fn the_pearls_of_a_waiting_player_through_every_save() {
    for stop in [false, true] {
        let mut game = game();
        let alex = game.3.clone();
        let at = Vec3::new(-3999.5, -50.0, -3999.5);
        visit(&mut game, 1, &alex, LevelId::OVERWORLD, at);
        floating_pearl(&mut game.0, LevelId::OVERWORLD, at);
        wait_in_the_end(&mut game, &[(1, &alex)]);
        floating_pearl(&mut game.0, LevelId::END, Vec3::new(100.5, 60.0, 0.5));
        start_waiting(&mut game);

        game.0.console_command("save-all");
        assert_eq!(saved_pearls(&game), 2, "/save-all");
        game.0.save_in_place(1);
        assert_eq!(saved_pearls(&game), 2, "rolling save");
        assert_eq!(live_pearls(&mut game.0), [1, 1]);
        assert!(game.0.players[&1].body_removed(), "still waiting");

        if stop {
            game.0.shutdown();
        } else {
            game.0
                .handle(Inbound::Leave { connection: 1 }, Instant::now());
        }
        assert_eq!(saved_pearls(&game), 2, "stop: {stop}");
        assert_eq!(live_pearls(&mut game.0), [0, 0], "stop: {stop}");
        if stop {
            continue;
        }
        let (state, storage, rx, _) = &mut game;
        run(state, storage, rx, 400);
        game.3 = join(state, storage, rx, 1, "Alex");
        travel(&mut game);
        run(&mut game.0, &game.1, &game.2, 20);
        assert_eq!(live_pearls(&mut game.0), [1, 1], "after the rejoin");
        game.0.save_in_place(1);
        assert_eq!(saved_pearls(&game), 2, "after the rejoin");
    }
}

/// A spectator watching a player keeps its camera while that player waits to leave the end,
/// and goes where it arrives.
#[test]
fn a_spectator_follows_a_player_through_the_wait() {
    let mut game = game();
    let bed = BlockPos::new(FAR, -60, FAR);
    far_bed(&mut game, bed);
    game.1.script_player(uuid_of("Bea"), saved_in(1));
    let bea = join(&mut game.0, &game.1, &game.2, 2, "Bea");
    run(&mut game.0, &game.1, &game.2, 8);
    set_respawn(&mut game.0, 1, "minecraft:overworld", bed, false);
    let alex = game.3.clone();
    wait_in_the_end(&mut game, &[(1, &alex), (2, &bea)]);
    game.0.console_command("gamemode spectator Bea");
    let target = game.0.players[&1].entity_id();
    let pos = game.0.players[&1].pos();
    game.0.in_level(LevelId::END, false, |state| {
        state.watch_entity(2, target, pos);
    });
    open_exit(&mut game.0);
    for _ in 0..5 {
        game.0.tick(Instant::now());
    }
    assert!(game.0.players[&1].body_removed(), "still waiting");
    assert_eq!(game.0.players[&2].camera(), Some(target));
    travel(&mut game);
    run(&mut game.0, &game.1, &game.2, 5);
    assert_eq!(game.0.player_level(2), Some(LevelId::OVERWORLD));
}
