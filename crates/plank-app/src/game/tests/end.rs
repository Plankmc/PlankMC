//! M12 (D3): the end's fight without the dragon (`game::end`): the gateways shuffled when the
//! end loads, the first scan once a player is in the end and the arena is loaded (the
//! inactive podium, the exit portal's position), the saved state, and nothing rebuilt when
//! the stored state says the scan is done.

use plank_game::world::BlockWorld;
use plank_game::world::features::{FeaturePlacer, FeatureRandom};
use plank_ports::{EndFightState, LevelData, LevelId};
use plank_world::{BlockEntity, LocalPos};

use super::levels::{run, saved_in, three_levels};
use super::*;

const END_UUID: u128 = 0x3;
const FLOOR_TOP: i32 = 60;

/// An island: end stone up to y 60 everywhere, and an end portal block entity at the origin
/// when `portal` is set.
struct Island {
    portal: bool,
}

impl ChunkGenerator for Island {
    fn generate(
        &self,
        pos: ChunkPos,
        dimension: &'static plank_data::dimension::DimensionType,
    ) -> Chunk {
        let mut chunk = Chunk::empty(pos, dimension, 0);
        let stone = plank_data::blocks::default_state("minecraft:end_stone").unwrap();
        for x in 0..16 {
            for z in 0..16 {
                for y in 0..=FLOOR_TOP {
                    chunk.set_block(x, y, z, stone);
                }
            }
        }
        if self.portal && pos == ChunkPos::new(0, 0) {
            let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
                .and_then(|r| r.id_of("minecraft:end_portal"))
                .unwrap();
            let entity = BlockEntity::new_at(kind, 0, FLOOR_TOP, 0).unwrap();
            chunk
                .block_entities_mut()
                .insert(LocalPos::from_block(0, FLOOR_TOP, 0), entity);
        }
        chunk.prime_heightmaps(&plank_world::HeightmapKind::FINAL);
        chunk
    }

    fn spawn_height(&self, _: &'static plank_data::dimension::DimensionType) -> i32 {
        FLOOR_TOP + 1
    }
}

/// Records the configured features asked for.
#[derive(Debug, Default)]
struct Recording(Mutex<Vec<(String, BlockPos)>>);

/// The placer handed to the server (a newtype so the test keeps its own handle).
#[derive(Debug)]
struct Placer(Arc<Recording>);

impl FeaturePlacer for Placer {
    fn place_configured(
        &self,
        _: &mut dyn BlockWorld,
        id: &str,
        origin: BlockPos,
        _: FeatureRandom<'_>,
    ) -> bool {
        self.0.0.lock().unwrap().push((id.to_owned(), origin));
        true
    }

    fn place_placed(
        &self,
        _: &mut dyn BlockWorld,
        _: &str,
        _: BlockPos,
        _: FeatureRandom<'_>,
    ) -> bool {
        false
    }

    fn bone_meal_features(&self, _: u32) -> Vec<String> {
        Vec::new()
    }
}

fn end_world(stored: Option<&EndFightState>) -> WorldInfo {
    let mut world = three_levels();
    world.seed = 5;
    for data in &mut world.levels {
        if data.level == LevelId::END {
            *data = LevelData {
                end_fight: stored.cloned(),
                ..data.clone()
            };
        }
    }
    world
}

fn end_state(
    world: WorldInfo,
    portal: bool,
) -> (ServerState, Arc<MemoryStorage>, Channel, Arc<Recording>) {
    let inbox = GameInbox::new();
    let storage = Arc::new(MemoryStorage::new(inbox.io_sink()));
    let settings = Arc::new(ServerSettings {
        view_distance: 2,
        storage: StorageTuning {
            max_concurrent_loads_per_player: 10_000,
            max_generations_per_tick: 10_000,
            max_in_flight_chunk_loads: 10_000,
            ..StorageTuning::default()
        },
        white_list: false,
        ..ServerSettings::default()
    });
    let recording = Arc::new(Recording::default());
    let setup = WorldSetup {
        info: world,
        generator: Arc::new(TestGenerator),
        other_levels: vec![(
            LevelId::END,
            Arc::new(Island { portal }) as Arc<dyn ChunkGenerator>,
        )],
        storage: storage.clone(),
        features: Some(Arc::new(Placer(Arc::clone(&recording)))),
    };
    let GameInbox { tx, rx } = inbox;
    let state = ServerState::new(
        settings,
        Arc::new(SharedState::default()),
        setup,
        test_ports(),
    );
    (state, storage, Channel { rx, _tx: tx }, recording)
}

fn fight(state: &ServerState) -> EndFightState {
    state
        .level_world(LevelId::END)
        .and_then(|world| world.end_fight.as_ref())
        .map(|fight| fight.state().clone())
        .unwrap()
}

fn built(recording: &Recording) -> Vec<(String, BlockPos)> {
    recording.0.lock().unwrap().clone()
}

/// Ticks until the first scan ran (the arena is 289 chunks).
fn run_until_scanned(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
) -> EndFightState {
    for _ in 0..400 {
        run(state, storage, channel, 1);
        let current = fight(state);
        if !current.needs_state_scanning {
            return current;
        }
    }
    panic!("the fight never scanned");
}

/// An independent port of `java.util.Random` and `Util.shuffle`, for the expected gateways.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]
fn expected_gateways(seed: i64) -> Vec<i32> {
    const MASK: u64 = (1 << 48) - 1;
    let mut state = (seed.cast_unsigned() ^ 0x5_DEEC_E66D) & MASK;
    let mut next = |bits: u32| -> i32 {
        state = (state.wrapping_mul(0x5_DEEC_E66D).wrapping_add(11)) & MASK;
        ((state >> (48 - bits)) as u32).cast_signed()
    };
    let mut next_int = |bound: i32| -> i32 {
        if bound & (bound - 1) == 0 {
            return ((i64::from(bound) * i64::from(next(31))) >> 31) as i32;
        }
        loop {
            let bits = next(31);
            let value = bits % bound;
            if bits.wrapping_sub(value).wrapping_add(bound - 1) >= 0 {
                return value;
            }
        }
    };
    let mut list: Vec<i32> = (0..20).collect();
    for i in (2..=20usize).rev() {
        let swap_to = next_int(i as i32) as usize;
        list.swap(i - 1, swap_to);
    }
    list
}

#[test]
fn a_new_end_shuffles_its_gateways_from_the_seed_and_needs_a_scan() {
    let (state, _storage, _rx, recording) = end_state(end_world(None), false);
    let fight = fight(&state);
    assert!(fight.needs_state_scanning);
    assert!(!fight.dragon_killed && !fight.previously_killed);
    assert_eq!(fight.exit_portal_location, None);
    assert_eq!(fight.gateways, expected_gateways(5));
    let mut sorted = fight.gateways.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, (0..20).collect::<Vec<_>>());
    assert!(
        built(&recording).is_empty(),
        "nothing is built before a player"
    );
    // Only the end has a fight.
    assert!(state.world.end_fight.is_none());
    assert!(
        state
            .level_world(LevelId::NETHER)
            .is_none_or(|world| world.end_fight.is_none())
    );
}

#[test]
fn the_first_player_in_the_end_gets_the_inactive_podium_once_and_it_is_saved() {
    let (mut state, storage, rx, recording) = end_state(end_world(None), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    assert_eq!(state.player_level(1), Some(LevelId::END));

    let scanned = run_until_scanned(&mut state, &storage, &rx);
    assert!(!scanned.previously_killed && !scanned.dragon_killed);
    assert_eq!(
        scanned.exit_portal_location,
        Some(BlockPos::new(0, FLOOR_TOP, 0))
    );
    assert_eq!(scanned.gateways, expected_gateways(5));
    run(&mut state, &storage, &rx, 100);
    assert_eq!(
        built(&recording),
        [(
            "minecraft:end_podium_inactive".to_owned(),
            BlockPos::new(0, FLOOR_TOP, 0)
        )],
        "built once, inactive"
    );

    // The next level save carries the state, and only once.
    storage.clear_requests();
    state.save_level();
    storage.complete_all();
    let end_save = storage.level().unwrap();
    assert_eq!(end_save.level, LevelId::END);
    assert_eq!(end_save.end_fight, Some(scanned));
    state.save_level();
    storage.complete_all();
    assert_eq!(
        storage.level().unwrap().end_fight,
        None,
        "an unchanged state is not saved again"
    );
}

#[test]
fn a_stored_finished_scan_rebuilds_nothing() {
    let stored = EndFightState {
        needs_state_scanning: false,
        exit_portal_location: Some(BlockPos::new(0, 61, 0)),
        gateways: vec![4, 3, 2, 1],
        ..EndFightState::new()
    };
    let (mut state, storage, rx, recording) = end_state(end_world(Some(&stored)), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 120);
    assert_eq!(fight(&state), stored, "the gateways are not shuffled again");
    assert!(built(&recording).is_empty());
    // Nothing changed, so nothing is saved for the end.
    storage.clear_requests();
    state.save_level();
    storage.complete_all();
    assert_eq!(storage.level().unwrap().end_fight, None);
}

#[test]
fn an_existing_end_portal_means_the_dragon_was_killed_and_no_podium_is_built() {
    let (mut state, storage, rx, recording) = end_state(end_world(None), true);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    let scanned = run_until_scanned(&mut state, &storage, &rx);
    assert!(scanned.previously_killed);
    assert!(scanned.dragon_killed);
    assert!(built(&recording).is_empty());
}

#[test]
fn nothing_scans_without_a_player_in_the_end() {
    let (mut state, storage, rx, recording) = end_state(end_world(None), false);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 60);
    assert!(fight(&state).needs_state_scanning);
    assert!(built(&recording).is_empty());
    assert!(
        state
            .level_world(LevelId::END)
            .unwrap()
            .chunks
            .state(ChunkPos::new(8, 8))
            .is_none(),
        "the arena is not loaded for nobody"
    );
}
