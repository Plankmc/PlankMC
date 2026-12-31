//! A debug world (`minecraft:debug_all_block_states`): the login says so, the chunks read as
//! the debug world's blocks, every block write is refused and no block ticks run, in every
//! level of the world.

use plank_game::world::BlockWorld;

use super::*;
use crate::game::level_tick::Phase;

const STONE: u16 = 1;

/// Makes chunks with stone at y=65 and reports a view with a barrier at y=60 and `STONE`
/// at y=70 above odd columns, standing in for the debug generator.
struct DebugTestGenerator;

fn debug_view(x: i32, y: i32, _z: i32) -> u16 {
    match y {
        60 => 2,
        70 if x % 2 != 0 => STONE,
        _ => 0,
    }
}

impl ChunkGenerator for DebugTestGenerator {
    fn generate(
        &self,
        pos: ChunkPos,
        dimension: &'static plank_data::dimension::DimensionType,
    ) -> Chunk {
        let mut chunk = Chunk::empty(pos, dimension, 0);
        chunk.set_block(3, 65, 3, STONE);
        chunk
    }

    fn debug_blocks(&self) -> Option<plank_world::DebugBlocks> {
        Some(debug_view)
    }

    fn spawn_height(&self, _dimension: &'static plank_data::dimension::DimensionType) -> i32 {
        80
    }
}

fn state_of(generator: Arc<dyn ChunkGenerator>) -> (ServerState, Arc<MemoryStorage>, Channel) {
    plank_mojang::testing::install_registries().expect("official server jar");
    let inbox = GameInbox::new();
    let storage = Arc::new(MemoryStorage::new(inbox.io_sink()));
    let settings = Arc::new(ServerSettings {
        view_distance: 2,
        white_list: false,
        ..ServerSettings::default()
    });
    let setup = WorldSetup {
        info: info(),
        generator,
        other_levels: Vec::new(),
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
    (state, storage, Channel { rx, _tx: tx })
}

#[test]
fn the_login_and_the_respawn_say_debug_and_not_flat() {
    let (mut state, storage, rx) = state_of(Arc::new(DebugTestGenerator));
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    let login: play::Login = first(&client).unwrap();
    assert!(login.spawn.is_debug);
    assert!(!login.spawn.is_flat);

    let (mut normal, storage, rx) = super::state(2);
    let client = join(&mut normal, &storage, &rx, 1, "Alex");
    let login: play::Login = first(&client).unwrap();
    assert!(!login.spawn.is_debug);
}

#[test]
fn loaded_chunks_read_the_debug_blocks_and_refuse_writes() {
    let (mut state, storage, rx) = state_of(Arc::new(DebugTestGenerator));
    join(&mut state, &storage, &rx, 1, "Alex");
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    let origin = ChunkPos::new(0, 0);
    let chunk = state.world.chunks.get(origin).expect("the chunk is loaded");
    // What is stored (stone at y=65) is hidden.
    assert_eq!(chunk.block(3, 65, 3), 0);
    assert_eq!(chunk.block(3, 60, 3), 2);
    assert_eq!(chunk.block(3, 70, 3), STONE);
    assert_eq!(chunk.block(4, 70, 3), 0);

    let mut world = state.level_blocks();
    assert!(world.write_state(BlockPos::new(3, 66, 3), STONE).is_none());
    assert!(world.write_state(BlockPos::new(3, 60, 3), 0).is_none());
    assert_eq!(world.state(BlockPos::new(3, 66, 3)), 0);
    assert_eq!(world.state(BlockPos::new(3, 60, 3)), 2);
}

#[test]
fn a_debug_level_runs_no_block_fluid_or_random_ticks() {
    let (mut state, storage, rx) = state_of(Arc::new(DebugTestGenerator));
    join(&mut state, &storage, &rx, 1, "Alex");
    state.block_changes.probe.phases.clear();
    state.tick(Instant::now());
    let phases = std::mem::take(&mut state.block_changes.probe.phases);
    assert!(!phases.contains(&Phase::Scheduled), "{phases:?}");
    assert!(!phases.contains(&Phase::Random), "{phases:?}");
    assert!(phases.contains(&Phase::Levels), "{phases:?}");

    let (mut normal, storage, rx) = super::state(2);
    join(&mut normal, &storage, &rx, 1, "Alex");
    normal.block_changes.probe.phases.clear();
    normal.tick(Instant::now());
    let phases = std::mem::take(&mut normal.block_changes.probe.phases);
    assert!(phases.contains(&Phase::Scheduled), "{phases:?}");
    assert!(phases.contains(&Phase::Random), "{phases:?}");
}

/// The one-lookup `state_if_loaded` of the level view answers as `is_loaded` and `state` did:
/// loaded and unloaded chunks, inside and outside the world's height, debug levels and others.
fn assert_state_if_loaded_agrees(state: &mut ServerState, storage: &MemoryStorage, rx: &Channel) {
    join(state, storage, rx, 1, "Alex");
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(state, storage, rx);
    }
    let mut world = state.level_blocks();
    let written = BlockPos::new(5, 80, 5);
    world.write_state(written, STONE);
    let (bottom, top) = (world.min_y(), world.min_y() + world.height());
    let mut seen = [false; 2];
    for x in [-1000, -17, -16, -1, 0, 3, 5, 15, 16, 1000] {
        for z in [-1000, -1, 0, 3, 5, 15, 16] {
            for y in [
                bottom - 1,
                bottom,
                0,
                60,
                65,
                70,
                80,
                top - 1,
                top,
                i32::MIN,
                i32::MAX,
            ] {
                let pos = BlockPos::new(x, y, z);
                let expected = world.is_loaded(pos).then(|| world.state(pos));
                assert_eq!(world.state_if_loaded(pos), expected, "{pos}");
                seen[usize::from(expected.is_some())] = true;
            }
        }
    }
    assert_eq!(seen, [true; 2], "loaded and unloaded positions");
}

#[test]
fn state_if_loaded_answers_as_the_two_lookups_did() {
    let (mut debug, storage, rx) = state_of(Arc::new(DebugTestGenerator));
    assert_state_if_loaded_agrees(&mut debug, &storage, &rx);
    let (mut normal, storage, rx) = super::state(2);
    assert_state_if_loaded_agrees(&mut normal, &storage, &rx);
}
