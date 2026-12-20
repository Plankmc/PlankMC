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
            difficulty: world.difficulty,
            difficulty_locked: world.difficulty_locked,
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
    let GameInbox { tx, rx, .. } = inbox;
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
            "store",
            "summon",
            "on",
            "if",
            "unless"
        ]
    );
    let child = |parent: i32, wanted: &str| -> i32 {
        *node(parent)
            .children
            .iter()
            .find(|&&c| name(c) == wanted)
            .unwrap_or_else(|| {
                let have: Vec<String> = node(parent).children.iter().map(|&c| name(c)).collect();
                panic!("no child {wanted:?} of {:?}; has {have:?}", name(parent))
            })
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
    assert_eq!(
        children(child(execute, "positioned")),
        ["<pos>", "over", "as"]
    );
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

/// `execute if entity` reads its selector from the `entities` argument (the official name;
/// `as` and `facing entity` use `targets`): a stored entity passes the condition and the
/// command runs.
#[test]
fn if_entity_finds_a_stored_entity() {
    let mut levels = levels();
    let answer = levels.rcon("summon minecraft:pig 0 -60 0 {Tags:[\"probe\"]}");
    assert!(answer.contains("Summoned"), "{answer}");
    let answer = levels.rcon("execute if entity @e[tag=probe] run time query gametime");
    assert!(answer.contains("game time is"), "{answer}");
    let answer = levels.rcon("execute unless entity @e[tag=missing] run time query gametime");
    assert!(answer.contains("game time is"), "{answer}");
}

/// `max_command_forks` (`ExecutionContext.forkLimit`): a stage whose sources reach the
/// limit aborts before any command runs, and a forked stage reports nothing to its source
/// (`handleError` shows the message only when the stage is not forked).
#[test]
fn the_fork_limit_stops_a_stage_that_reaches_it() {
    let mut levels = levels();
    let before: Vec<Vec3> = [1, 2]
        .iter()
        .map(|c| levels.state.players[c].pos())
        .collect();
    levels.rcon("gamerule max_command_forks 2");
    let answer = levels.rcon("execute as @a run tp @s 10 70 10");
    assert!(
        answer.is_empty(),
        "a forked stage reports nothing: {answer}"
    );
    let after: Vec<Vec3> = [1, 2]
        .iter()
        .map(|c| levels.state.players[c].pos())
        .collect();
    assert_eq!(before, after, "the stage aborted before any command ran");
    levels.rcon("gamerule max_command_forks 65536");
}

/// Sets `max_command_forks` to `limit`, runs `command` (which summons what it runs for) and
/// returns how many entities that summoned plus the answer, then restores the world.
fn with_fork_limit(levels: &mut Levels, limit: i32, command: &str) -> (usize, String) {
    levels.rcon(&format!("gamerule max_command_forks {limit}"));
    let before = levels.state.block_changes.context.entities.iter().count();
    let answer = levels.rcon(command);
    let summoned = levels.state.block_changes.context.entities.iter().count() - before;
    levels.rcon("gamerule max_command_forks 65536");
    (summoned, answer)
}

/// `max_command_forks` at the boundary of a plain chain: one source reaches the limit when
/// it is one or less (the check is `>=`), and the failure is shown.
#[test]
fn the_fork_limit_boundary_of_a_plain_chain() {
    let mut levels = levels();
    let mut run = |limit: i32, block: i32| {
        levels.rcon(&format!("gamerule max_command_forks {limit}"));
        let answer = levels.rcon(&format!(
            "execute positioned 0 64 0 run setblock {block} 64 {block} minecraft:stone"
        ));
        let placed =
            levels.block_in(LevelId::OVERWORLD, BlockPos::new(block, 64, block)) == stone();
        levels.rcon("gamerule max_command_forks 65536");
        (placed, answer)
    };
    let (placed, answer) = run(0, 20);
    assert!(!placed);
    assert!(
        answer.contains("Maximum number of contexts (0) reached"),
        "{answer}"
    );
    let (placed, answer) = run(1, 21);
    assert!(!placed);
    assert!(
        answer.contains("Maximum number of contexts (1) reached"),
        "{answer}"
    );
    assert!(run(2, 22).0);
}

/// The same for a fork: `as @a` produces two sources, so limits one and two abort (silently)
/// and three runs both commands.
#[test]
fn the_fork_limit_boundary_of_a_fork() {
    let mut levels = levels();
    let command = "execute as @a run summon minecraft:pig";
    let (summoned, answer) = with_fork_limit(&mut levels, 1, command);
    assert_eq!(summoned, 0);
    assert!(
        answer.is_empty(),
        "a forked stage reports nothing: {answer}"
    );
    let (summoned, answer) = with_fork_limit(&mut levels, 2, command);
    assert_eq!(summoned, 0);
    assert!(
        answer.is_empty(),
        "a forked stage reports nothing: {answer}"
    );
    assert_eq!(with_fork_limit(&mut levels, 3, command).0, 2);
}

/// The same for nested execute: the second stage gathers four sources from two, so limits
/// three and four abort and five runs all four commands.
#[test]
fn the_fork_limit_boundary_of_nested_execute() {
    let mut levels = levels();
    let command = "execute as @a as @a run summon minecraft:pig";
    assert_eq!(with_fork_limit(&mut levels, 3, command).0, 0);
    assert_eq!(with_fork_limit(&mut levels, 4, command).0, 0);
    assert_eq!(with_fork_limit(&mut levels, 5, command).0, 4);
}

/// A redirect without a redirect modifier (`run`) neither costs quota nor counts sources.
#[test]
fn the_fork_limit_does_not_count_a_plain_redirect() {
    let mut levels = levels();
    levels.rcon("gamerule max_command_forks 1");
    levels.rcon("execute run setblock 14 64 14 minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(14, 64, 14)),
        stone()
    );
    levels.rcon("gamerule max_command_forks 65536");
}

/// `max_command_sequence_length` (`ExecutionContext.commandLimit`): each stage and each
/// command costs one, and execution stops once the quota is used up.
#[test]
#[allow(clippy::float_cmp)] // positions are copied, not computed
fn the_command_sequence_length_limits_executed_commands() {
    let mut levels = levels();
    let moved = |levels: &mut Levels| {
        [1, 2]
            .iter()
            .filter(|c| levels.state.players[c].pos().y == 70.0)
            .count()
    };
    levels.rcon("gamerule max_command_sequence_length 1");
    levels.rcon("execute as @a run tp @s 10 70 10");
    assert_eq!(moved(&mut levels), 0, "the stage used the whole quota");
    levels.rcon("gamerule max_command_sequence_length 2");
    levels.rcon("execute as @a run tp @s 11 70 11");
    assert_eq!(moved(&mut levels), 1, "one command after the stage");
    levels.rcon("gamerule max_command_sequence_length 65536");
    levels.rcon("execute as @a run tp @s 12 70 12");
    assert_eq!(moved(&mut levels), 2, "the default lets both run");
}

/// The players carrying `tag`.
fn tagged(levels: &Levels, tag: &str) -> usize {
    [1, 2]
        .iter()
        .filter(|&&connection| {
            levels.state.players[&connection]
                .tags()
                .iter()
                .any(|existing| existing == tag)
        })
        .count()
}

/// Sets `max_command_sequence_length` to `limit`, runs `command` (which tags what it runs
/// for with `seq`), counts the tagged players and restores the world.
fn with_sequence_limit(levels: &mut Levels, limit: i32, command: &str) -> usize {
    levels.rcon(&format!("gamerule max_command_sequence_length {limit}"));
    levels.rcon(command);
    let count = tagged(levels, "seq");
    levels.rcon("gamerule max_command_sequence_length 65536");
    levels.rcon("tag @a remove seq");
    count
}

/// `max_command_sequence_length` at the boundary of a plain chain: one redirect stage and
/// one command cost two.
#[test]
fn the_command_sequence_length_boundary_of_a_plain_chain() {
    let mut levels = levels();
    let mut run = |limit: i32, block: i32| {
        levels.rcon(&format!("gamerule max_command_sequence_length {limit}"));
        levels.rcon(&format!(
            "execute positioned 0 64 0 run setblock {block} 64 {block} minecraft:stone"
        ));
        let placed =
            levels.block_in(LevelId::OVERWORLD, BlockPos::new(block, 64, block)) == stone();
        levels.rcon("gamerule max_command_sequence_length 65536");
        placed
    };
    assert!(!run(1, 10));
    assert!(run(2, 11));
    assert!(run(3, 12));
}

/// The same for a fork: `as @a` costs one and each of the two commands one, so the limit
/// decides how many of them run.
#[test]
fn the_command_sequence_length_boundary_of_a_fork() {
    let mut levels = levels();
    let command = "execute as @a run tag @s add seq";
    assert_eq!(with_sequence_limit(&mut levels, 2, command), 1);
    assert_eq!(with_sequence_limit(&mut levels, 3, command), 2);
    assert_eq!(with_sequence_limit(&mut levels, 4, command), 2);
}

/// The same for nested execute: two stages and two commands cost four.
#[test]
fn the_command_sequence_length_boundary_of_nested_execute() {
    let mut levels = levels();
    let command = "execute positioned 0 64 0 as @a run tag @s add seq";
    assert_eq!(with_sequence_limit(&mut levels, 3, command), 1);
    assert_eq!(with_sequence_limit(&mut levels, 4, command), 2);
    assert_eq!(with_sequence_limit(&mut levels, 5, command), 2);
}

/// A redirect without a redirect modifier (`run`) costs nothing; only the command does.
#[test]
fn the_command_sequence_length_does_not_count_a_plain_redirect() {
    let mut levels = levels();
    levels.rcon("gamerule max_command_sequence_length 1");
    levels.rcon("execute run setblock 13 64 13 minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(13, 64, 13)),
        stone()
    );
    levels.rcon("gamerule max_command_sequence_length 65536");
}

/// The quota stops commands, not stages: once it is used up the rest of the chain still
/// runs (the summon happens), only the command does not.
#[test]
fn the_command_sequence_length_stops_commands_not_stages() {
    let mut levels = levels();
    let entities = |levels: &Levels| levels.state.block_changes.context.entities.iter().count();
    let before = entities(&levels);
    for (limit, block) in [(1, 4), (2, 5), (3, 6)] {
        levels.rcon(&format!("gamerule max_command_sequence_length {limit}"));
        levels.rcon(&format!(
            "execute positioned 0 64 0 summon minecraft:pig run setblock {block} 64 {block} minecraft:stone"
        ));
        assert_eq!(
            entities(&levels),
            before + usize::try_from(limit).unwrap(),
            "every stage runs, even past the quota (limit {limit})"
        );
        let placed =
            levels.block_in(LevelId::OVERWORLD, BlockPos::new(block, 64, block)) == stone();
        assert_eq!(
            placed,
            limit == 3,
            "the command runs only with quota left (limit {limit})"
        );
    }
    levels.rcon("gamerule max_command_sequence_length 65536");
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

#[test]
fn store_writes_command_results() {
    let mut levels = levels();
    levels.rcon("scoreboard objectives add points dummy");
    levels.rcon("execute store result score Alex points run setblock 3 64 3 minecraft:stone");
    assert_eq!(
        levels
            .state
            .scoreboard
            .board
            .score("points", "Alex")
            .unwrap()
            .value,
        1
    );
    // A failing command reports (false, 0).
    levels.rcon("execute store success score Alex points run data get storage test:missing x");
    assert_eq!(
        levels
            .state
            .scoreboard
            .board
            .score("points", "Alex")
            .unwrap()
            .value,
        0
    );
}

#[test]
fn the_store_branches_redirect_to_execute() {
    let registry = CommandRegistry::vanilla();
    let dispatcher = registry.dispatcher();
    for (target, kind) in [
        ("storage", "int"),
        ("storage", "double"),
        ("block", "byte"),
        ("entity", "float"),
    ] {
        let path = [
            "execute", "store", "result", target, "target", "path", kind, "scale",
        ];
        let node = dispatcher
            .find_node(path)
            .unwrap_or_else(|| panic!("missing {path:?}"));
        let node = dispatcher.tree().node(node);
        assert!(node.redirect().is_some(), "{path:?} does not redirect");
    }
}

#[test]
fn store_writes_data_and_bossbars() {
    let mut levels = levels();
    let answer = levels.rcon(
        "execute store result storage test:one value double 0.5 run setblock 6 64 6 minecraft:stone",
    );
    let storage = levels
        .state
        .command_storage()
        .get(&plank_types::Identifier::parse("test:one").unwrap());
    assert_eq!(
        storage.get("value"),
        Some(&plank_nbt::Tag::Double(0.5)),
        "{answer}"
    );
    levels.rcon("setblock 0 -59 0 chest");
    levels.rcon(
        "execute store result block 0 -59 0 CustomName int 3 run setblock 5 64 5 minecraft:stone",
    );
    let answer = levels.rcon("data get block 0 -59 0 CustomName");
    assert!(answer.contains('3'), "{answer}");
    levels.rcon("bossbar add test:bar Test");
    levels.rcon("execute store result bossbar test:bar value run setblock 7 64 7 minecraft:stone");
    assert_eq!(
        levels.state.custom_bossbars.get("test:bar").unwrap().value,
        1
    );
    levels.rcon("execute store success bossbar test:bar max run setblock 8 64 8 minecraft:stone");
    assert_eq!(levels.state.custom_bossbars.get("test:bar").unwrap().max, 1);
}

#[test]
fn positioned_over_uses_the_heightmap() {
    let mut levels = levels();
    // Empty chunks: the first free block is the world bottom.
    levels.rcon(
        "execute positioned 8 100 8 positioned over motion_blocking run setblock ~ ~ ~ minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(8, -64, 8)),
        stone()
    );
    // A block raises the column's height.
    levels.rcon("setblock 8 -60 8 minecraft:stone");
    levels.rcon(
        "execute positioned 8 100 8 positioned over motion_blocking run setblock ~ ~ ~ minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(8, -59, 8)),
        stone()
    );
}

#[test]
fn summon_continues_as_the_new_entity() {
    let mut levels = levels();
    let before = levels.state.block_changes.context.entities.iter().count();
    levels.rcon("execute summon minecraft:pig run setblock 4 64 4 minecraft:stone");
    let after = levels.state.block_changes.context.entities.iter().count();
    assert_eq!(after, before + 1);
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(4, 64, 4)),
        stone()
    );
}

#[test]
fn if_and_unless_conditions() {
    let mut levels = levels();
    levels.rcon("setblock 2 64 2 minecraft:stone");
    levels.rcon("execute if block 2 64 2 minecraft:stone run setblock 3 64 3 minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(3, 64, 3)),
        stone()
    );
    levels.rcon("execute if block 2 64 2 minecraft:dirt run setblock 4 64 4 minecraft:stone");
    assert_ne!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(4, 64, 4)),
        stone()
    );
    levels.rcon("execute unless block 2 64 2 minecraft:dirt run setblock 5 64 5 minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(5, 64, 5)),
        stone()
    );
    levels.rcon("execute if loaded 0 64 0 run setblock 7 64 7 minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(7, 64, 7)),
        stone()
    );
    levels.rcon(
        "execute in minecraft:the_nether if dimension minecraft:the_nether run setblock 8 64 8 minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::NETHER, BlockPos::new(8, 64, 8)),
        stone()
    );
    levels.rcon("data merge storage test:cond {x:1}");
    levels.rcon("execute if data storage test:cond x run setblock 9 64 9 minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(9, 64, 9)),
        stone()
    );
    // Empty chunks hold biome id 0, minecraft:badlands.
    levels.rcon("execute if biome 0 64 0 minecraft:badlands run setblock 10 64 10 minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(10, 64, 10)),
        stone()
    );
}

#[test]
fn the_items_and_predicate_nodes_exist() {
    use plank_protocol::packets::play::command::CommandNodeKind;

    use crate::game::commands::tree::commands_packet;

    let registry = CommandRegistry::vanilla();
    let packet = commands_packet(registry.dispatcher(), 4);
    let root = usize::try_from(packet.root_index.0).unwrap();
    let mut paths = vec![None::<String>; packet.nodes.len()];
    paths[root] = Some(String::new());
    let mut queue = std::collections::VecDeque::from([root]);
    while let Some(index) = queue.pop_front() {
        let base = paths[index].clone().unwrap();
        for &child in &packet.nodes[index].children {
            let child = usize::try_from(child).unwrap();
            if paths[child].is_some() {
                continue;
            }
            let name = match &packet.nodes[child].kind {
                CommandNodeKind::Literal { name } => name.clone(),
                CommandNodeKind::Argument { name, parser, .. } => {
                    format!("<{name} {}>", parser.id)
                }
                CommandNodeKind::Root => String::new(),
            };
            let path = format!("{base} {name}").trim().to_owned();
            paths[child] = Some(path);
            queue.push_back(child);
        }
    }
    let mut interesting: Vec<String> = paths
        .into_iter()
        .flatten()
        .filter(|path| {
            (path.starts_with("execute if ") || path.starts_with("execute unless "))
                && (path.contains(" items ") || path.contains(" predicate"))
        })
        .collect();
    interesting.sort();
    for (source, literal) in [("entity", "items"), ("block", "items")] {
        let branch: Vec<&String> = interesting
            .iter()
            .filter(|path| path.starts_with(&format!("execute if items {source} ")))
            .collect();
        assert_eq!(branch.len(), 3, "{source}: {interesting:#?}");
        assert!(branch[0].contains("<source "), "{branch:?}");
        assert!(branch[1].contains("<slots "), "{branch:?}");
        assert!(
            branch[2].contains("<slots ") && branch[2].contains("<item_predicate "),
            "{literal} {source}: {branch:?}"
        );
    }
    for expected in ["execute if predicate", "execute unless predicate"] {
        assert!(
            interesting.iter().any(|path| path.starts_with(expected)),
            "{expected} in {interesting:#?}"
        );
    }
}

#[test]
fn if_items_counts_matching_stacks() {
    let mut levels = levels();
    levels.rcon("scoreboard objectives add points dummy");
    levels.rcon("item replace entity Alex weapon.mainhand with minecraft:stick 5");
    // The result is the total item count of matching stacks, like vanilla.
    levels.rcon(
        "execute store result score Alex points run execute if items entity Alex weapon.mainhand minecraft:stick",
    );
    assert_eq!(
        levels
            .state
            .scoreboard
            .board
            .score("points", "Alex")
            .unwrap()
            .value,
        5
    );
    levels.rcon(
        "execute if items entity Alex weapon.mainhand minecraft:stick run setblock 12 64 12 minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(12, 64, 12)),
        stone()
    );
    levels.rcon(
        "execute if items entity Alex weapon.mainhand minecraft:dirt run setblock 12 64 13 minecraft:stone",
    );
    assert_ne!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(12, 64, 13)),
        stone()
    );
    levels.rcon(
        "execute unless items entity Alex weapon.mainhand minecraft:dirt run setblock 12 64 14 minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(12, 64, 14)),
        stone()
    );
    // A block container, and a block that is not one.
    levels.rcon("setblock 0 -60 0 chest");
    levels.rcon("item replace block 0 -60 0 container.0 with minecraft:apple 3");
    levels.rcon(
        "execute if items block 0 -60 0 container.0 minecraft:apple run setblock 13 64 13 minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(13, 64, 13)),
        stone()
    );
    let answer = levels.rcon(
        "execute if items block 0 -59 0 container.0 minecraft:apple run setblock 12 64 15 minecraft:stone",
    );
    assert_ne!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(12, 64, 15)),
        stone(),
        "{answer}"
    );
}

#[test]
fn if_predicate_evaluates_inline_conditions() {
    let mut levels = levels();
    levels.rcon("setblock 3 64 3 minecraft:stone");
    levels.rcon(
        "execute positioned 3 64 3 if predicate {type:\"minecraft:location_check\",predicate:{block:{blocks:\"minecraft:stone\"}}} run setblock 14 64 14 minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(14, 64, 14)),
        stone()
    );
    levels.rcon(
        "execute unless predicate {type:\"minecraft:random_chance\",chance:0.0} run setblock 15 64 15 minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(15, 64, 15)),
        stone()
    );
    // THIS_ENTITY is the source's entity.
    levels.rcon(
        "execute as Alex if predicate {type:\"minecraft:entity_properties\",entity:\"this\",predicate:{}} run setblock 16 64 16 minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(16, 64, 16)),
        stone()
    );
    levels.rcon(
        "execute if predicate {type:\"minecraft:entity_properties\",entity:\"this\",predicate:{}} run setblock 17 64 17 minecraft:stone",
    );
    assert_ne!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(17, 64, 17)),
        stone()
    );
    // A predicate id does not resolve without registry data.
    let answer = levels.rcon("execute if predicate minecraft:nope run say no");
    assert!(answer.contains("minecraft:predicate"), "{answer}");
}

#[test]
fn predicates_follow_the_running_version() {
    let mut levels = levels();
    let pos = BlockPos::new(18, 64, 18);
    let command = "execute if predicate {type:\"minecraft:any_of\",terms:[{type:\"minecraft:survives_explosion\"},{type:\"minecraft:match_tool\",predicate:{items:\"minecraft:ice_ball\"}}]} run setblock 18 64 18 minecraft:stone";
    // 26.3 does not know the 26.4-only item in the predicate: the command fails to parse.
    plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
        levels.rcon(command);
    });
    assert_ne!(levels.block_in(LevelId::OVERWORLD, pos), stone());
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        levels.rcon(command);
    });
    assert_eq!(levels.block_in(LevelId::OVERWORLD, pos), stone());
}

#[test]
fn if_blocks_compares_regions() {
    let mut levels = levels();
    levels.rcon("fill 0 64 0 1 64 1 minecraft:stone");
    levels.rcon("fill 10 64 10 11 64 11 minecraft:stone");
    levels.rcon("execute if blocks 0 64 0 1 64 1 10 64 10 all run setblock 5 64 5 minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(5, 64, 5)),
        stone()
    );
    levels.rcon("setblock 11 64 11 minecraft:dirt");
    levels.rcon("execute if blocks 0 64 0 1 64 1 10 64 10 all run setblock 6 64 6 minecraft:stone");
    assert_ne!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(6, 64, 6)),
        stone()
    );
}

/// A villager that changed dimension dies: its bed in the nether is free again, and a bed at
/// the same position in the overworld, which belongs to somebody else, stays taken.
#[test]
fn a_dead_villager_frees_its_bed_in_the_level_of_the_memory() {
    use plank_game::village::poi::PoiKind;

    let mut levels = levels();
    let bed = BlockPos::new(9, 64, 9);
    for level in [LevelId::OVERWORLD, LevelId::NETHER] {
        let name = level.name().unwrap();
        levels.rcon(&format!(
            "execute in {name} run setblock 9 64 9 minecraft:red_bed[part=head]"
        ));
        let pois = &mut levels.state.level_world_mut(level).unwrap().chunks.poi;
        let ticket = pois.take(|kind| kind == PoiKind::Home, |_, _| true, bed, 1, 7);
        assert!(ticket.is_some(), "{name}");
    }
    let answer = levels.rcon(
        "summon minecraft:villager 3 64 3 {NoAI:1b,Brain:{memories:{\"minecraft:home\":\
         {value:{dimension:\"minecraft:the_nether\",pos:[I;9,64,9]}}}}}",
    );
    assert!(answer.contains("Summoned"), "{answer}");
    let answer = levels.rcon("damage @e[type=minecraft:villager,limit=1] 1000");
    assert!(answer.contains("Applied"), "{answer}");
    levels.state.tick(Instant::now());
    let free = [LevelId::OVERWORLD, LevelId::NETHER].map(|level| {
        let world = levels.state.level_world_mut(level).unwrap();
        world.chunks.poi.free_tickets(bed)
    });
    assert_eq!(free, [Some(0), Some(1)], "overworld, nether");
}

#[test]
fn align_accepts_an_empty_swizzle() {
    let mut levels = levels();
    // Vanilla's SwizzleArgument reads an empty set: aligning no axis changes nothing.
    levels.rcon("execute align  run setblock 20 64 20 minecraft:stone");
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(20, 64, 20)),
        stone()
    );
    // The invalid message is vanilla's, with no argument of its own.
    let answer = levels.rcon("execute align q run say no");
    assert!(
        answer.contains("Invalid swizzle: expected combination of 'x', 'y' and 'z'"),
        "{answer}"
    );
}

#[test]
fn store_narrows_like_java() {
    let mut levels = levels();
    // Java's (byte)(1 * 200) is -56 and (short)(1 * 40000) is -25536; a saturating
    // float-to-integer cast would give 127 and 32767.
    levels.rcon(
        "execute store result storage test:cast b byte 200 run setblock 21 64 21 minecraft:stone",
    );
    levels.rcon(
        "execute store result storage test:cast s short 40000 run setblock 22 64 22 minecraft:stone",
    );
    let storage = levels
        .state
        .command_storage()
        .get(&plank_types::Identifier::parse("test:cast").unwrap());
    assert_eq!(storage.get("b"), Some(&plank_nbt::Tag::Byte(-56)));
    assert_eq!(storage.get("s"), Some(&plank_nbt::Tag::Short(-25536)));
}

#[test]
fn if_score_reads_missing_scores_like_vanilla() {
    let mut levels = levels();
    levels.rcon("scoreboard objectives add points dummy");
    levels.rcon("scoreboard players set Alex points 5");
    // A missing score is false even when the range contains 0, so `unless` passes.
    levels.rcon("execute if score Nobody points matches 0.. run setblock 23 64 23 minecraft:stone");
    assert_ne!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(23, 64, 23)),
        stone()
    );
    levels.rcon(
        "execute unless score Nobody points matches 0.. run setblock 24 64 24 minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(24, 64, 24)),
        stone()
    );
    // The comparator form too.
    levels.rcon(
        "execute unless score Alex points = Nobody points run setblock 25 64 25 minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(25, 64, 25)),
        stone()
    );
    // An unknown objective is an error, also for `matches` (bare: a forked chain swallows
    // modifier errors, like vanilla).
    let answer = levels.rcon("execute if score Alex nope matches 0");
    assert!(
        answer.contains("Unknown scoreboard objective 'nope'"),
        "{answer}"
    );
    // The bare condition reports vanilla's pass or fail.
    let answer = levels.rcon("execute if score Alex points matches 0..");
    assert!(answer.contains("Test passed"), "{answer}");
    let answer = levels.rcon("execute if score Alex points matches 10..");
    assert!(answer.contains("Test failed"), "{answer}");
}

#[test]
fn if_blocks_ignores_block_entity_positions() {
    let mut levels = levels();
    levels.rcon("setblock 0 -60 0 chest");
    levels.rcon("setblock 5 -60 5 chest");
    levels.rcon("item replace block 0 -60 0 container.0 with minecraft:apple 2");
    levels.rcon("item replace block 5 -60 5 container.0 with minecraft:apple 2");
    levels.rcon(
        "execute if blocks 0 -60 0 0 -60 0 5 -60 5 all run setblock 26 64 26 minecraft:stone",
    );
    assert_eq!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(26, 64, 26)),
        stone()
    );
    // Different contents do not match.
    levels.rcon("item replace block 5 -60 5 container.0 with minecraft:dirt 2");
    levels.rcon(
        "execute if blocks 0 -60 0 0 -60 0 5 -60 5 all run setblock 27 64 27 minecraft:stone",
    );
    assert_ne!(
        levels.block_in(LevelId::OVERWORLD, BlockPos::new(27, 64, 27)),
        stone()
    );
}
