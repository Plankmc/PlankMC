//! `/execute` and the commands across levels (M12): the tree vanilla sends for the nodes that
//! exist, `in` running a command in another level, `as` and `at` over players of every level,
//! selectors seeing every level, and `/tp` into another level.

#![allow(clippy::unwrap_used, reason = "exact values in tests")]

use std::sync::Arc;
use std::time::Instant;

use plank_game::world::BlockWorld;
use plank_ports::testing::MemoryStorage;
use plank_ports::{
    ChunkGenerator, FlatSettings, JoinRequest, LevelData, LevelId, PlayerLoadResult, SpawnPoint,
    StoredGenerator, StoredPlayer, WorldInfo,
};
use plank_protocol::packets::play::command::{CommandNodeKind, Commands};
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile, Vec3};
use plank_world::Chunk;
use uuid::Uuid;

use crate::game::commands::CommandRegistry;
use crate::game::commands::tree::commands_packet;
use crate::game::tests::{Recorder, test_ports};
use crate::game::{Inbound, ServerSettings, ServerState, SharedState, WorldSetup};
use crate::{GameInbox, StorageTuning};

const NETHER_UUID: u128 = 0x2;
const END_UUID: u128 = 0x3;

/// Empty chunks in every level.
struct EmptyGenerator;

impl ChunkGenerator for EmptyGenerator {
    fn generate(
        &self,
        pos: ChunkPos,
        dimension: &'static plank_data::dimension::DimensionType,
    ) -> Chunk {
        Chunk::empty(pos, dimension, 0)
    }

    fn spawn_height(&self, _dimension: &'static plank_data::dimension::DimensionType) -> i32 {
        -60
    }
}

/// A running server with the three levels, `Alex` (an op, connection 1) in the overworld and
/// `Bravo` (connection 2) in the nether.
struct Levels {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    inbox: flume::Receiver<Inbound>,
    _keep_open: flume::Sender<Inbound>,
}

impl Levels {
    fn pump(&mut self) {
        self.storage.complete_all();
        while let Ok(message) = self.inbox.try_recv() {
            self.state.handle(message, Instant::now());
        }
    }

    fn join(&mut self, connection: u64, name: &str) {
        self.state.handle(
            Inbound::Join(JoinRequest {
                connection,
                profile: GameProfile::offline(name),
                client_info: None,
                address: None,
                sink: Box::new(Recorder::default()),
            }),
            Instant::now(),
        );
        self.pump();
        assert!(self.state.players.contains_key(&connection));
    }

    /// An RCON command's answer.
    fn rcon(&mut self, command: &str) -> String {
        let (reply, answer) = flume::unbounded();
        self.state.rcon_command(1, command, reply);
        answer.try_recv().unwrap_or_default()
    }

    /// The stone blocks of `level` inside the box, as `(x, y, z)`.
    fn stones(
        &mut self,
        level: LevelId,
        x: std::ops::RangeInclusive<i32>,
        y: std::ops::RangeInclusive<i32>,
        z: std::ops::RangeInclusive<i32>,
    ) -> Vec<(i32, i32, i32)> {
        let mut found = Vec::new();
        for x in x {
            for y in y.clone() {
                for z in z.clone() {
                    if self.block_in(level, BlockPos::new(x, y, z)) == stone() {
                        found.push((x, y, z));
                    }
                }
            }
        }
        found
    }

    fn block_in(&mut self, level: LevelId, pos: BlockPos) -> u16 {
        self.state
            .in_level(level, false, |state| state.level_blocks().state(pos))
            .unwrap()
    }
}

fn levels() -> Levels {
    plank_mojang::testing::install_lang().expect("official server jar");
    let mut world = WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        },
        Difficulty::Easy,
        false,
    );
    world.world_uuid = Some(Uuid::from_u128(1));
    for (level, uuid) in [(LevelId::NETHER, NETHER_UUID), (LevelId::END, END_UUID)] {
        world
            .dimensions
            .push((level, StoredGenerator::Flat(FlatSettings::classic())));
        world.levels.push(LevelData {
            portal_tickets: Vec::new(),
            forced_chunks: Vec::new(),
            raids: None,
            level,
            world_uuid: Uuid::from_u128(uuid),
            end_fight: None,
            border: plank_ports::BorderSettings::DEFAULT,
            maps: Vec::new(),
        });
    }
    let inbox = GameInbox::new();
    let storage = Arc::new(MemoryStorage::new(inbox.io_sink()));
    let settings = Arc::new(ServerSettings {
        view_distance: 2,
        storage: StorageTuning {
            max_concurrent_loads_per_player: 10_000,
            max_generations_per_tick: 10_000,
            ..StorageTuning::default()
        },
        white_list: false,
        ..ServerSettings::default()
    });
    let setup = WorldSetup {
        info: world,
        generator: Arc::new(EmptyGenerator),
        other_levels: [LevelId::NETHER, LevelId::END]
            .map(|level| (level, Arc::new(EmptyGenerator) as Arc<dyn ChunkGenerator>))
            .into(),
        storage: storage.clone(),
        features: None,
    };
    let GameInbox { tx, rx } = inbox;
    let state = ServerState::new(
        settings,
        Arc::new(SharedState::default()),
        setup,
        test_ports(),
    );
    let mut levels = Levels {
        state,
        storage,
        inbox: rx,
        _keep_open: tx,
    };
    levels.storage.script_player(
        GameProfile::offline("Bravo").id,
        PlayerLoadResult::Loaded(Box::new(plank_ports::PlayerData {
            stored: StoredPlayer {
                pos: Some([8.5, 64.0, 8.5]),
                rotation: Some([30.0, 10.0]),
                world_uuid: Some(Uuid::from_u128(NETHER_UUID)),
                ..StoredPlayer::default()
            },
            raw: Arc::new(plank_nbt::Compound::new()),
        })),
    );
    levels.join(1, "Alex");
    levels.join(2, "Bravo");
    assert_eq!(levels.state.player_level(2), Some(LevelId::NETHER));
    // The chunks around both players load.
    for _ in 0..3 {
        levels.state.tick(Instant::now());
        levels.pump();
    }
    levels
}

fn stone() -> u16 {
    plank_data::blocks::default_state("minecraft:stone").unwrap()
}

/// The shape of vanilla's `execute` subtree for the nodes Plank has: `as`, `at`, `rotated` and
/// `positioned as` fork back to `execute`, `in` and the values redirect to it, and `run`
/// redirects to the root.
#[test]
fn the_tree_has_vanilla_s_redirects() {
    let registry = CommandRegistry::vanilla();
    let tree: Commands = commands_packet(registry.dispatcher(), 2);
    let name = |index: i32| match &tree.nodes[usize::try_from(index).unwrap()].kind {
        CommandNodeKind::Literal { name } => name.clone(),
        CommandNodeKind::Argument { name, .. } => format!("<{name}>"),
        CommandNodeKind::Root => String::new(),
    };
    let node = |index: i32| &tree.nodes[usize::try_from(index).unwrap()];
    let root = node(tree.root_index.0);
    let execute = *root
        .children
        .iter()
        .find(|&&child| name(child) == "execute")
        .unwrap();
    let children =
        |index: i32| -> Vec<String> { node(index).children.iter().map(|&c| name(c)).collect() };
    assert_eq!(
        children(execute),
        [
            "run",
            "as",
            "at",
            "positioned",
            "rotated",
            "anchored",
            "align",
            "facing",
            "in",
            "if",
            "unless"
        ]
    );
    let child = |parent: i32, wanted: &str| -> i32 {
        *node(parent)
            .children
            .iter()
            .find(|&&c| name(c) == wanted)
            .unwrap()
    };
    assert_eq!(
        node(child(execute, "run")).redirect,
        Some(tree.root_index.0)
    );
    for path in [
        ["as", "<targets>"],
        ["at", "<targets>"],
        ["rotated", "<rot>"],
    ] {
        let leaf = child(child(execute, path[0]), path[1]);
        assert_eq!(node(leaf).redirect, Some(execute), "{path:?}");
        assert!(!node(leaf).executable);
    }
    assert_eq!(children(child(execute, "positioned")), ["<pos>", "as"]);
    assert_eq!(children(child(execute, "rotated")), ["<rot>", "as"]);
    let dimension = child(child(execute, "in"), "<dimension>");
    assert_eq!(node(dimension).redirect, Some(execute));
    // Operators of level 1 and below do not see it.
    let low = commands_packet(registry.dispatcher(), 0);
    assert!(
        !low.nodes[usize::try_from(low.root_index.0).unwrap()]
            .children
            .iter()
            .any(|&c| matches!(&low.nodes[usize::try_from(c).unwrap()].kind,
                CommandNodeKind::Literal { name } if name == "execute"))
    );
}

#[test]
fn in_runs_the_command_in_that_level() {
    let mut levels = levels();
    let at = BlockPos::new(3, 64, 3);
    levels.rcon("execute in minecraft:the_nether run setblock 3 64 3 minecraft:stone");
    assert_eq!(levels.block_in(LevelId::NETHER, at), stone());
    assert_ne!(levels.block_in(LevelId::OVERWORLD, at), stone());
    // The level worked on is back where it was.
    assert_eq!(levels.state.world.level, LevelId::OVERWORLD);
    // Without `in`, the console's level.
    levels.rcon("setblock 4 64 4 minecraft:stone");
    let other = BlockPos::new(4, 64, 4);
    assert_eq!(levels.block_in(LevelId::OVERWORLD, other), stone());
    assert_ne!(levels.block_in(LevelId::NETHER, other), stone());
    // Back to the overworld from a chain.
    levels.rcon("execute in minecraft:the_nether in minecraft:overworld run setblock 5 64 5 minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(5, 64, 5)),
        stone()
    );
}

#[test]
fn a_level_nobody_is_in_has_no_loaded_position() {
    let mut levels = levels();
    // Nobody is in the end: vanilla's `getLoadedBlockPos` refuses before placing anything.
    let answer = levels.rcon("execute in minecraft:the_end run setblock 3 64 3 minecraft:stone");
    assert!(answer.contains("That position is not loaded"), "{answer}");
    // Bravo holds the nether's chunks.
    let answer = levels.rcon("execute in minecraft:the_nether run setblock 9 64 9 minecraft:stone");
    assert!(answer.contains("Changed the block"), "{answer}");
}

#[test]
fn an_unloaded_dimension_fails_without_running() {
    let mut levels = levels();
    let answer = levels.rcon("execute in minecraft:nowhere run setblock 3 64 3 minecraft:stone");
    assert!(
        answer.contains("Unknown dimension 'minecraft:nowhere'"),
        "{answer}"
    );
    assert_ne!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(3, 64, 3)),
        stone()
    );
}

#[test]
fn at_takes_the_level_and_position_of_a_player_in_another_level() {
    let mut levels = levels();
    // Bravo stands at 8.5, 64, 8.5 in the nether; Alex and the console are in the overworld.
    levels.rcon("execute at Bravo run setblock ~ ~ ~ minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::NETHER, BlockPos::new(8, 64, 8)),
        stone()
    );
    assert_ne!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(8, 64, 8)),
        stone()
    );
    // `positioned` and `as` keep the level.
    levels.rcon(
        "execute in minecraft:the_nether positioned 1 70 1 run setblock ~ ~ ~ minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::NETHER, BlockPos::new(1, 70, 1)),
        stone()
    );
    levels.rcon("execute as Bravo positioned as Bravo run setblock ~1 ~ ~ minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(9, 64, 8)),
        stone()
    );
}

#[test]
fn selectors_see_every_level_unless_limited() {
    let mut levels = levels();
    let bravo = levels.state.players[&2].pos();
    // Limited to the source's level (the overworld): only Alex moves.
    levels.rcon("tp @a[distance=..1000] 0 70 0");
    assert_eq!(levels.state.players[&1].pos(), Vec3::new(0.5, 70.0, 0.5));
    assert_eq!(levels.state.players[&2].pos(), bravo);
    // Not limited: Bravo in the nether matches too and moves to the overworld (M12 T2).
    let answer = levels.rcon("tp @a 0 71 0");
    assert!(answer.contains("Teleported 2 entities"), "{answer}");
    assert_eq!(levels.state.player_level(2), Some(LevelId::OVERWORLD));
    // A name finds Bravo whatever the source's level; `in` the nether takes him back.
    let answer = levels.rcon("execute in minecraft:the_nether run tp @a[name=Bravo] 5 70 5");
    assert!(answer.contains("Teleported Bravo"), "{answer}");
    assert_eq!(levels.state.players[&2].pos(), Vec3::new(5.5, 70.0, 5.5));
    assert_eq!(levels.state.player_level(2), Some(LevelId::NETHER));
}

#[test]
fn tp_moves_players_across_levels() {
    let mut levels = levels();
    // Alex is in the overworld: to an entity in the nether (M12 T2).
    let answer = levels.rcon("tp Alex Bravo");
    assert!(answer.contains("Teleported Alex"), "{answer}");
    assert_eq!(levels.state.player_level(1), Some(LevelId::NETHER));
    assert_eq!(
        levels.state.players[&1].pos(),
        levels.state.players[&2].pos()
    );
    // Back to an overworld position.
    let answer = levels.rcon("execute in minecraft:overworld run tp Alex 5 70 5");
    assert!(answer.contains("Teleported Alex"), "{answer}");
    assert_eq!(levels.state.player_level(1), Some(LevelId::OVERWORLD));
    assert_eq!(levels.state.players[&1].pos(), Vec3::new(5.5, 70.0, 5.5));
}

#[test]
fn rotated_as_copies_the_rotation() {
    let mut levels = levels();
    // Bravo's rotation is yaw 30, pitch 10: `^ ^ ^2` follows it.
    levels.rcon("execute in minecraft:the_nether positioned 0 64 0 rotated as Bravo run setblock ^ ^ ^2 minecraft:stone");
    levels.rcon("execute in minecraft:the_nether positioned 0 100 0 rotated 30 10 run setblock ^ ^ ^2 minecraft:stone");
    let low = levels.stones(LevelId::NETHER, -4..=4, 56..=68, -4..=4);
    let high = levels.stones(LevelId::NETHER, -4..=4, 92..=104, -4..=4);
    assert_eq!(low.len(), 1, "{low:?}");
    assert_eq!(high.len(), 1, "{high:?}");
    assert_eq!((low[0].0, low[0].1 + 36, low[0].2), high[0]);
    // Straight ahead without a rotation is +z.
    levels.rcon("execute in minecraft:the_nether positioned 0 120 0 rotated 0 0 run setblock ^ ^ ^3 minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::NETHER, BlockPos::new(0, 120, 3)),
        stone()
    );
}

#[test]
fn a_fork_without_targets_does_nothing() {
    let mut levels = levels();
    let answer =
        levels.rcon("execute as @e[type=minecraft:cow] run setblock 3 64 3 minecraft:stone");
    assert!(answer.is_empty(), "{answer}");
    assert_ne!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(3, 64, 3)),
        stone()
    );
}

#[test]
fn world_spawn_commands_work_in_every_level() {
    let mut levels = levels();
    // The world spawn keeps the level it was set in (Paper stores it in that level).
    let answer = levels.rcon("execute in minecraft:the_nether run setworldspawn 1 64 1");
    assert!(
        answer.contains("Set the world spawn point to 1, 64, 1"),
        "{answer}"
    );
    let spawn = levels.state.world.level_state.spawn();
    assert_eq!(
        (spawn.level, spawn.pos),
        (LevelId::NETHER, BlockPos::new(1, 64, 1))
    );
    // Respawn points keep their level (M12 T2).
    let answer = levels.rcon("execute in minecraft:the_nether run spawnpoint Bravo 1 64 1");
    assert!(answer.contains("minecraft:the_nether"), "{answer}");
    assert_eq!(
        levels.state.players[&2].living().respawn.config_dimension(),
        "minecraft:the_nether"
    );
    let answer = levels.rcon("execute in minecraft:overworld run setworldspawn 2 64 2");
    assert!(
        answer.contains("Set the world spawn point to 2, 64, 2"),
        "{answer}"
    );
    let spawn = levels.state.world.level_state.spawn();
    assert_eq!(
        (spawn.level, spawn.pos),
        (LevelId::OVERWORLD, BlockPos::new(2, 64, 2))
    );
}
