//! M12 (D3): the end's fight without the dragon (`game::end`): the gateways shuffled when the
//! end loads, the first scan once a player is in the end and the arena is loaded (the
//! inactive podium, the exit portal's position), the saved state, and nothing rebuilt when
//! the stored state says the scan is done.

use plank_game::entity::EntityKind;
use plank_game::entity::mob::kinds::ender_dragon::death::DEATH_TICKS;
use plank_game::entity::mob::kinds::ender_dragon::record;
use plank_game::world::BlockWorld;
use plank_game::world::EndFightEvent;
use plank_game::world::features::{FeaturePlacer, FeatureRandom};
use plank_ports::{ChunkKey, DragonRespawnStage, EndFightState, LevelData, LevelId};
use plank_types::Vec3;
use plank_world::{BlockEntity, LocalPos};
use uuid::Uuid;

use super::levels::{saved_in, three_levels};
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
    plank_mojang::testing::install_registries().expect("official server jar");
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
    let GameInbox { tx, rx, .. } = inbox;
    let state = ServerState::new(
        settings,
        Arc::new(SharedState::default()),
        setup,
        test_ports(),
    );
    (state, storage, Channel { rx, _tx: tx }, recording)
}

/// One instant for the whole process: ticks run with a frozen clock, so the wall-clock
/// keep-alive timeout never fires however long a slow test machine makes the run take.
fn frozen_now() -> Instant {
    static AT: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *AT.get_or_init(Instant::now)
}

/// Ticks with the frozen clock ([`frozen_now`]).
fn run_frozen(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel, count: usize) {
    let at = frozen_now();
    for _ in 0..count {
        state.tick(at);
        pump(state, storage, channel);
    }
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
        run_frozen(state, storage, channel, 1);
        let current = fight(state);
        if !current.needs_state_scanning {
            return current;
        }
    }
    panic!("the fight never scanned");
}

/// An independent implementation of `java.util.Random` and `Util.shuffle`, for the expected
/// gateways.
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
    run_frozen(&mut state, &storage, &rx, 100);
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
fn a_stored_finished_scan_rebuilds_nothing_and_starts_the_fight() {
    let stored = EndFightState {
        needs_state_scanning: false,
        exit_portal_location: Some(BlockPos::new(0, 61, 0)),
        gateways: vec![4, 3, 2, 1],
        ..EndFightState::new()
    };
    let (mut state, storage, rx, recording) = end_state(end_world(Some(&stored)), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    let mut spawned = None;
    for _ in 0..400 {
        run_frozen(&mut state, &storage, &rx, 1);
        let current = fight(&state);
        if let Some(uuid) = current.dragon_uuid {
            spawned = Some(uuid);
            break;
        }
    }
    let current = fight(&state);
    assert!(!current.needs_state_scanning);
    assert_eq!(current.exit_portal_location, stored.exit_portal_location);
    assert_eq!(
        current.gateways, stored.gateways,
        "the gateways are not shuffled again"
    );
    assert!(spawned.is_some(), "the fight starts its dragon");
    assert!(!current.dragon_killed && !current.previously_killed);
    assert!(built(&recording).is_empty());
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
    run_frozen(&mut state, &storage, &rx, 60);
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

// --- M11c2 DF: the fight manager -------------------------------------------------------------

/// The dragon of the end, if one is loaded: `(id, uuid)`. Runs with the end as the level
/// worked on (the entity store of the level is the state's).
fn dragon(state: &mut ServerState) -> Option<(i32, u128)> {
    state
        .in_level(LevelId::END, true, |state| {
            state
                .block_changes
                .context
                .entities
                .iter()
                .find(|entity| {
                    entity.base.is_alive()
                        && plank_game::entity::mob::kinds::ender_dragon::record::is_dragon(entity)
                })
                .map(|entity| (entity.base.id, entity.base.uuid))
        })
        .flatten()
}

/// Ticks until the arena (289 chunks) is loaded, so the fight does its work.
fn wait_for_arena(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel) {
    for _ in 0..400 {
        if state
            .level_world(LevelId::END)
            .unwrap()
            .chunks
            .get(ChunkPos::new(8, 8))
            .is_some()
        {
            return;
        }
        run_frozen(state, storage, channel, 1);
    }
    panic!("the arena never loaded");
}

/// A named dragon renames its bar (`EnderDragonFight.updateDragon` sets the display name
/// when the dragon has a custom name).
#[test]
fn a_named_dragon_renames_its_bar() {
    let (mut state, storage, rx, _recording) = end_state(end_world(None), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    run_until_scanned(&mut state, &storage, &rx);
    let (id, _uuid) = dragon(&mut state).expect("the fight started its dragon");
    state.in_level(LevelId::END, true, |state| {
        let entity = state
            .block_changes
            .context
            .entities
            .get_mut(id)
            .expect("the dragon");
        entity.base.custom_name = Some(plank_nbt::Tag::String("Renamed".into()));
    });
    run_frozen(&mut state, &storage, &rx, 2);
    let name = state
        .in_level(LevelId::END, true, |state| {
            state
                .world
                .end_fight
                .as_ref()
                .expect("the fight")
                .boss()
                .name()
                .to_plain_string()
        })
        .unwrap();
    assert_eq!(name, "Renamed");
}

#[test]
fn the_first_kill_activates_the_portal_spawns_the_egg_and_a_gateway() {
    let (mut state, storage, rx, recording) = end_state(end_world(None), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    let scanned = run_until_scanned(&mut state, &storage, &rx);
    assert_eq!(
        scanned.exit_portal_location,
        Some(BlockPos::new(0, FLOOR_TOP, 0))
    );
    let (id, uuid) = dragon(&mut state).expect("the fight started its dragon");
    assert_eq!(scanned.dragon_uuid, Some(Uuid::from_u128(uuid)));
    state.in_level(LevelId::END, true, |state| {
        let bar = state.world.end_fight.as_ref().unwrap().boss();
        assert!(!bar.players().is_empty(), "the player watches the bar");
        assert!((bar.progress() - 1.0).abs() < f32::EPSILON);
        state
            .block_changes
            .context
            .end_fight_events
            .push(EndFightEvent::DragonKilled { id, uuid });
    });
    run_frozen(&mut state, &storage, &rx, 1);
    let killed = fight(&state);
    assert!(killed.dragon_killed && killed.previously_killed);
    state.in_level(LevelId::END, true, |state| {
        assert!(!state.world.end_fight.as_ref().unwrap().boss().visible());
    });
    let features: Vec<String> = built(&recording).into_iter().map(|(id, _)| id).collect();
    assert!(features.contains(&"minecraft:end_podium_active".to_owned()));
    assert!(features.contains(&"minecraft:end_gateway_delayed".to_owned()));
    assert_eq!(killed.gateways.len(), 19, "one gateway was taken");
    let egg = state
        .in_level(LevelId::END, true, |state| {
            let world = state.level_blocks();
            world.state(BlockPos::new(0, FLOOR_TOP + 1, 0))
        })
        .unwrap();
    assert_eq!(
        egg,
        plank_data::blocks::default_state("minecraft:dragon_egg").unwrap()
    );
}

/// The dragon tells the fight in the tick it dies (`EnderDragon.tickDeath` calls
/// `setDragonKilled`), with no player near either: the kill is stored by the next save and no
/// second dragon comes after the load.
#[test]
fn a_dragon_dying_without_players_near_is_stored_as_killed() {
    let (mut state, storage, rx, _recording) = end_state(end_world(None), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    run_until_scanned(&mut state, &storage, &rx);
    let (id, _uuid) = dragon(&mut state).expect("the fight started its dragon");
    state.in_level(LevelId::END, true, |state| {
        let mut world = state.level_blocks();
        record::of_mut(&mut world, id).unwrap().death_time = DEATH_TICKS - 1;
        let entity = world.context().entities.get_mut(id).expect("the dragon");
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("the dragon is a mob");
        };
        mob.living.health = 0.0;
    });
    state.handle(Inbound::Leave { connection: 1 }, frozen_now());
    state.in_level(LevelId::END, true, |state| {
        let fight = state.world.end_fight.as_mut().unwrap();
        fight.expire_player_scan();
    });
    run_frozen(&mut state, &storage, &rx, 1);
    assert!(dragon(&mut state).is_none(), "the dragon died");
    assert!(
        state
            .in_level(LevelId::END, true, |state| state
                .block_changes
                .context
                .end_fight_events
                .is_empty())
            .unwrap(),
        "nothing stays queued"
    );

    storage.clear_requests();
    state.save_level();
    storage.complete_all();
    let stored = storage
        .level()
        .unwrap()
        .end_fight
        .expect("the fight is saved");
    assert!(
        stored.dragon_killed && stored.previously_killed,
        "{stored:?}"
    );

    let (mut state, storage, rx, _recording) = end_state(end_world(Some(&stored)), true);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    wait_for_arena(&mut state, &storage, &rx);
    run_frozen(&mut state, &storage, &rx, 40);
    assert!(fight(&state).dragon_killed);
    assert!(dragon(&mut state).is_none(), "no second dragon");
}

/// A command kills the dragon of an end that nobody is in and that does not tick: the portal,
/// the egg and the gateway go into chunks that the death loads itself.
#[test]
fn a_death_in_an_unloaded_end_places_the_portal_the_egg_and_a_gateway() {
    let uuid = 0x1234_u128;
    let stored = EndFightState {
        needs_state_scanning: false,
        dragon_uuid: Some(Uuid::from_u128(uuid)),
        exit_portal_location: Some(BlockPos::new(0, FLOOR_TOP, 0)),
        gateways: expected_gateways(5),
        ..EndFightState::new()
    };
    let (mut state, storage, rx, recording) = end_state(end_world(Some(&stored)), false);
    run_frozen(&mut state, &storage, &rx, 1);
    state.in_level(LevelId::END, true, |state| {
        state
            .block_changes
            .context
            .end_fight_events
            .push(EndFightEvent::DragonKilled { id: 7, uuid });
        state.apply_dragon_kills();
    });
    let killed = fight(&state);
    assert!(killed.dragon_killed && killed.previously_killed);
    let features: Vec<String> = built(&recording).into_iter().map(|(id, _)| id).collect();
    assert!(features.contains(&"minecraft:end_podium_active".to_owned()));
    assert!(features.contains(&"minecraft:end_gateway_delayed".to_owned()));
    let egg = state
        .in_level(LevelId::END, true, |state| {
            state
                .level_blocks()
                .state(BlockPos::new(0, FLOOR_TOP + 1, 0))
        })
        .unwrap();
    assert_eq!(
        egg,
        plank_data::blocks::default_state("minecraft:dragon_egg").unwrap()
    );
}

#[test]
fn four_crystals_start_the_respawn_and_it_summons_the_dragon() {
    let stored = EndFightState {
        needs_state_scanning: false,
        dragon_killed: true,
        previously_killed: true,
        exit_portal_location: Some(BlockPos::new(0, FLOOR_TOP, 0)),
        gateways: vec![4, 3, 2, 1],
        ..EndFightState::new()
    };
    let (mut state, storage, rx, recording) = end_state(end_world(Some(&stored)), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    wait_for_arena(&mut state, &storage, &rx);
    let center = BlockPos::new(0, FLOOR_TOP + 1, 0);
    state.in_level(LevelId::END, true, |state| {
        for (dx, dz) in [(0, -3), (0, 3), (-3, 0), (3, 0)] {
            state
                .summon_entity(
                    "minecraft:end_crystal",
                    Vec3::new(
                        f64::from(center.x + dx) + 0.5,
                        f64::from(center.y),
                        f64::from(center.z + dz) + 0.5,
                    ),
                    None,
                )
                .expect("the ritual crystal");
        }
        state.try_respawn_end_dragon();
    });
    let started = fight(&state);
    assert_eq!(started.respawn_stage, Some(DragonRespawnStage::Start));
    assert_eq!(started.respawn_crystals.len(), 4);
    let mut trace = Vec::new();
    for i in 0..900 {
        run_frozen(&mut state, &storage, &rx, 1);
        let current = fight(&state);
        if i % 50 == 0 {
            trace.push((i, current.respawn_stage, current.respawn_time));
        }
        if current.respawn_stage.is_none() && !current.dragon_killed {
            break;
        }
    }
    let finished = fight(&state);
    assert_eq!(
        finished.respawn_stage, None,
        "respawn_time {} trace {trace:?}",
        finished.respawn_time
    );
    assert!(!finished.dragon_killed, "the respawn unmarks the kill");
    assert!(dragon(&mut state).is_some(), "the ritual summoned a dragon");
    // `setRespawnStage(END)`: the fight's players got the summoned-entity trigger.
    let manager = plank_game::advancement::AdvancementManager::vanilla();
    let respawn_dragon = manager.by_id("minecraft:end/respawn_dragon").unwrap();
    assert!(
        state.players[&1].advancements().is_done(respawn_dragon),
        "the ritual completed the respawn-dragon advancement for its player"
    );
    let spikes = built(&recording)
        .into_iter()
        .filter(|(id, _)| id == "minecraft:end_spike")
        .count();
    assert_eq!(spikes, 10, "one spike per pillar");
}

/// `DragonRespawnStage.SUMMONING_DRAGON` at time 100: every ritual crystal explodes at its
/// own position, even though an earlier crystal's blast destroys the later ones (the
/// official loop reads each crystal's position and discards it after its explosion).
#[test]
fn all_four_ritual_crystals_explode_at_the_summoning() {
    use plank_protocol::ids::play::clientbound as cb;

    let stored = EndFightState {
        needs_state_scanning: false,
        dragon_killed: true,
        previously_killed: true,
        exit_portal_location: Some(BlockPos::new(0, FLOOR_TOP, 0)),
        gateways: vec![4, 3, 2, 1],
        ..EndFightState::new()
    };
    let (mut state, storage, rx, _recording) = end_state(end_world(Some(&stored)), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    wait_for_arena(&mut state, &storage, &rx);
    let center = BlockPos::new(0, FLOOR_TOP + 1, 0);
    state.in_level(LevelId::END, true, |state| {
        for (dx, dz) in [(0, -3), (0, 3), (-3, 0), (3, 0)] {
            state
                .summon_entity(
                    "minecraft:end_crystal",
                    Vec3::new(
                        f64::from(center.x + dx) + 0.5,
                        f64::from(center.y),
                        f64::from(center.z + dz) + 0.5,
                    ),
                    None,
                )
                .expect("the ritual crystal");
        }
        state.try_respawn_end_dragon();
    });
    assert_eq!(fight(&state).respawn_stage, Some(DragonRespawnStage::Start));
    let explode_packets = |alex: &Recorder| {
        alex.packet_ids()
            .iter()
            .filter(|id| **id == cb::EXPLODE)
            .count()
    };
    let mut before = None;
    for _ in 0..900 {
        run_frozen(&mut state, &storage, &rx, 1);
        let current = fight(&state);
        if current.respawn_stage == Some(DragonRespawnStage::SummoningDragon)
            && current.respawn_time >= 95
            && before.is_none()
        {
            before = Some(explode_packets(&alex));
        }
        if before.is_some() && current.respawn_stage.is_none() && !current.dragon_killed {
            break;
        }
    }
    let before = before.expect("the summoning stage was reached");
    run_frozen(&mut state, &storage, &rx, 2);
    assert_eq!(
        explode_packets(&alex) - before,
        4,
        "one explosion per ritual crystal"
    );
}

/// `EnderDragonFight.tryRespawn`: a crystal counts for a side when its box intersects the
/// unit box of the block three out from the portal centre — on the block beside the exact
/// one, or one block lower, the ritual still starts.
#[test]
fn crystals_touching_the_ritual_blocks_start_the_respawn() {
    let stored = EndFightState {
        needs_state_scanning: false,
        dragon_killed: true,
        previously_killed: true,
        exit_portal_location: Some(BlockPos::new(0, FLOOR_TOP, 0)),
        gateways: vec![4, 3, 2, 1],
        ..EndFightState::new()
    };
    let (mut state, storage, rx, _recording) = end_state(end_world(Some(&stored)), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    wait_for_arena(&mut state, &storage, &rx);
    let center = BlockPos::new(0, FLOOR_TOP + 1, 0);
    state.in_level(LevelId::END, true, |state| {
        // North and east one block to the side, south one block down, west exact.
        for pos in [
            Vec3::new(1.5, f64::from(center.y), -2.5),
            Vec3::new(3.5, f64::from(center.y), 1.5),
            Vec3::new(0.5, f64::from(center.y - 1), 3.5),
            Vec3::new(-2.5, f64::from(center.y), 0.5),
        ] {
            state
                .summon_entity("minecraft:end_crystal", pos, None)
                .expect("the ritual crystal");
        }
        state.try_respawn_end_dragon();
    });
    let started = fight(&state);
    assert_eq!(started.respawn_stage, Some(DragonRespawnStage::Start));
    assert_eq!(started.respawn_crystals.len(), 4);
}

/// `updateCrystalCount`/`resetSpikeCrystals` use the spike's top bounding box: a crystal
/// whose box only touches the box at the spike's edge block (centre offset radius + 0.5)
/// still counts and is reset.
#[test]
fn a_spike_edge_crystal_counts_and_resets() {
    let (mut state, storage, rx, _recording) = end_state(end_world(None), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    wait_for_arena(&mut state, &storage, &rx);
    let spike = plank_game::world::end_spikes::end_spikes(5)
        .into_iter()
        .find(|spike| spike.radius >= 3)
        .expect("a wide spike");
    let pos = Vec3::new(
        f64::from(spike.center_x + spike.radius) + 0.5,
        f64::from(spike.height + 1),
        f64::from(spike.center_z) + 0.5,
    );
    state
        .in_level(LevelId::END, true, |state| {
            let id = state
                .summon_entity("minecraft:end_crystal", pos, None)
                .expect("the edge crystal");
            assert_eq!(state.spike_crystals(5), vec![id], "the edge crystal counts");
            state
                .block_changes
                .context
                .entities
                .get_mut(id)
                .unwrap()
                .base
                .invulnerable = true;
            state.reset_spike_crystals(5);
            let entity = state
                .block_changes
                .context
                .entities
                .get(id)
                .expect("the crystal is still there");
            assert!(
                !entity.base.invulnerable,
                "the reset made the edge crystal vulnerable"
            );
            id
        })
        .expect("the end");
}

/// Paper's invulnerable-crystal fix in the end: a generated invulnerable crystal keeps
/// its invulnerability and beam while a respawn ritual is active, and loses both once
/// the ritual is gone (here: aborted).
#[test]
fn a_generated_crystal_heals_once_the_ritual_is_gone() {
    let stored = EndFightState {
        needs_state_scanning: false,
        dragon_killed: true,
        previously_killed: true,
        exit_portal_location: Some(BlockPos::new(0, FLOOR_TOP, 0)),
        gateways: vec![4, 3, 2, 1],
        ..EndFightState::new()
    };
    let (mut state, storage, rx, _recording) = end_state(end_world(Some(&stored)), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    wait_for_arena(&mut state, &storage, &rx);
    let center = BlockPos::new(0, FLOOR_TOP + 1, 0);
    let (ritual_crystal, generated) = state
        .in_level(LevelId::END, true, |state| {
            let mut ritual = None;
            for (dx, dz) in [(0, -3), (0, 3), (-3, 0), (3, 0)] {
                let id = state
                    .summon_entity(
                        "minecraft:end_crystal",
                        Vec3::new(
                            f64::from(center.x + dx) + 0.5,
                            f64::from(center.y),
                            f64::from(center.z + dz) + 0.5,
                        ),
                        None,
                    )
                    .expect("the ritual crystal");
                ritual.get_or_insert(id);
            }
            state.try_respawn_end_dragon();
            let generated = state
                .summon_entity(
                    "minecraft:end_crystal",
                    Vec3::new(10.5, f64::from(FLOOR_TOP + 1), 10.5),
                    None,
                )
                .expect("the generated crystal");
            let mut world = state.level_blocks();
            if let plank_game::entity::EntityKind::Static(stored) =
                &mut world.context().entities.get_mut(generated).unwrap().kind
            {
                stored.raw.insert("Paper.GeneratedByDragonFight", true);
            }
            plank_game::entity::static_entity::end_crystal::set_invulnerable(
                &mut world, generated, true,
            );
            plank_game::entity::static_entity::end_crystal::set_beam_target(
                &mut world,
                generated,
                Some(BlockPos::new(0, 128, 0)),
            );
            (ritual.unwrap(), generated)
        })
        .expect("the end");
    assert_eq!(fight(&state).respawn_stage, Some(DragonRespawnStage::Start));
    let guarded = |state: &mut ServerState| {
        state.in_level(LevelId::END, true, |state| {
            let world = state.level_blocks();
            let entity = world.context_ref().entities.get(generated).unwrap();
            (
                entity.base.invulnerable,
                plank_game::entity::static_entity::end_crystal::beam_target(entity),
            )
        })
    };
    run_frozen(&mut state, &storage, &rx, 3);
    assert_eq!(
        guarded(&mut state).expect("the end"),
        (true, Some(BlockPos::new(0, 128, 0))),
        "during the ritual the crystal keeps its invulnerability and beam"
    );
    let destroyed = state
        .in_level(LevelId::END, true, |state| {
            state.hurt_end_crystal(ritual_crystal, None)
        })
        .unwrap();
    assert!(destroyed);
    assert_eq!(fight(&state).respawn_stage, None, "the ritual aborted");
    run_frozen(&mut state, &storage, &rx, 3);
    assert_eq!(
        guarded(&mut state).expect("the end"),
        (false, None),
        "with no ritual left the generated crystal heals"
    );
}

/// `SUMMONING_PILLARS`: the regeneration explosion hurts the spike's old crystal through
/// the normal rules — an invulnerable one survives (and the feature adds a second), a
/// vulnerable one is destroyed by the blast.
#[test]
fn spike_regeneration_blast_spares_an_invulnerable_crystal() {
    let (mut state, storage, rx, _recording) = end_state(end_world(None), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    wait_for_arena(&mut state, &storage, &rx);
    let spikes = plank_game::world::end_spikes::end_spikes(5);
    let top = |index: usize| {
        let spike = &spikes[index];
        Vec3::new(
            f64::from(spike.center_x) + 0.5,
            f64::from(spike.height + 1),
            f64::from(spike.center_z) + 0.5,
        )
    };
    let guarded = state
        .in_level(LevelId::END, true, |state| {
            let guarded = state
                .summon_entity("minecraft:end_crystal", top(0), None)
                .expect("the guarded crystal");
            let mut world = state.level_blocks();
            plank_game::entity::static_entity::end_crystal::set_invulnerable(
                &mut world, guarded, true,
            );
            drop(world);
            state.regenerate_spike(5, 0);
            guarded
        })
        .expect("the end");
    let plain = state
        .in_level(LevelId::END, true, |state| {
            let plain = state
                .summon_entity("minecraft:end_crystal", top(1), None)
                .expect("the plain crystal");
            state.regenerate_spike(5, 1);
            plain
        })
        .expect("the end");
    state.in_level(LevelId::END, true, |state| {
        let world = state.level_blocks();
        assert!(
            world.context_ref().entities.get(guarded).is_some(),
            "the invulnerable crystal survives its spike's regeneration blast"
        );
        assert!(
            world.context_ref().entities.get(plain).is_none(),
            "the vulnerable crystal dies in the blast"
        );
    });
}

/// A crystal the entity rules destroyed (an explosion) reaches the fight through the queued
/// event: a ritual crystal still aborts the respawn.
#[test]
fn a_ritual_crystal_destroyed_by_an_explosion_aborts_the_respawn() {
    let stored = EndFightState {
        needs_state_scanning: false,
        dragon_killed: true,
        previously_killed: true,
        exit_portal_location: Some(BlockPos::new(0, FLOOR_TOP, 0)),
        gateways: vec![4, 3, 2, 1],
        ..EndFightState::new()
    };
    let (mut state, storage, rx, _recording) = end_state(end_world(Some(&stored)), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    wait_for_arena(&mut state, &storage, &rx);
    let center = BlockPos::new(0, FLOOR_TOP + 1, 0);
    state.in_level(LevelId::END, true, |state| {
        for (dx, dz) in [(0, -3), (0, 3), (-3, 0), (3, 0)] {
            state
                .summon_entity(
                    "minecraft:end_crystal",
                    Vec3::new(
                        f64::from(center.x + dx) + 0.5,
                        f64::from(center.y),
                        f64::from(center.z + dz) + 0.5,
                    ),
                    None,
                )
                .expect("the ritual crystal");
        }
        state.try_respawn_end_dragon();
    });
    assert_eq!(fight(&state).respawn_stage, Some(DragonRespawnStage::Start));
    let respawn = fight(&state).respawn_crystals;
    let (id, uuid, pos) = state
        .in_level(LevelId::END, true, |state| {
            let world = state.level_blocks();
            let entity = world
                .context_ref()
                .entities
                .iter()
                .find(|entity| {
                    plank_game::entity::static_entity::end_crystal::is_end_crystal(entity)
                        && respawn.contains(&Uuid::from_u128(entity.base.uuid))
                })
                .expect("a ritual crystal");
            (entity.base.id, entity.base.uuid, entity.base.pos)
        })
        .expect("the end");
    {
        let mut world = state.level_blocks();
        plank_game::entity::remove_entity(
            &mut world,
            id,
            plank_game::entity::RemovalReason::Killed,
        );
    }
    state.in_level(LevelId::END, true, |state| {
        state
            .block_changes
            .context
            .end_fight_events
            .push(EndFightEvent::CrystalDestroyed {
                id,
                uuid,
                pos,
                player: None,
                dragon_told: false,
            });
    });
    run_frozen(&mut state, &storage, &rx, 1);
    assert_eq!(fight(&state).respawn_stage, None);
}

#[test]
fn a_ritual_crystal_destroyed_aborts_the_respawn() {
    let stored = EndFightState {
        needs_state_scanning: false,
        dragon_killed: true,
        previously_killed: true,
        exit_portal_location: Some(BlockPos::new(0, FLOOR_TOP, 0)),
        gateways: vec![4, 3, 2, 1],
        ..EndFightState::new()
    };
    let (mut state, storage, rx, recording) = end_state(end_world(Some(&stored)), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    wait_for_arena(&mut state, &storage, &rx);
    let center = BlockPos::new(0, FLOOR_TOP + 1, 0);
    let crystal = state
        .in_level(LevelId::END, true, |state| {
            let mut crystal = None;
            for (dx, dz) in [(0, -3), (0, 3), (-3, 0), (3, 0)] {
                let id = state
                    .summon_entity(
                        "minecraft:end_crystal",
                        Vec3::new(
                            f64::from(center.x + dx) + 0.5,
                            f64::from(center.y),
                            f64::from(center.z + dz) + 0.5,
                        ),
                        None,
                    )
                    .expect("the ritual crystal");
                crystal.get_or_insert(id);
            }
            state.try_respawn_end_dragon();
            crystal
        })
        .flatten()
        .expect("a ritual crystal");
    assert_eq!(fight(&state).respawn_stage, Some(DragonRespawnStage::Start));
    let before = built(&recording).len();
    let destroyed = state
        .in_level(LevelId::END, true, |state| {
            state.hurt_end_crystal(crystal, None)
        })
        .unwrap();
    assert!(destroyed);
    let aborted = fight(&state);
    assert_eq!(aborted.respawn_stage, None);
    assert!(aborted.dragon_killed);
    let features: Vec<String> = built(&recording)
        .into_iter()
        .skip(before)
        .map(|(id, _)| id)
        .collect();
    assert!(features.contains(&"minecraft:end_podium_active".to_owned()));
}

/// A crystal that is not one of the four ritual crystals leaves the respawn running.
#[test]
fn a_bystander_crystal_destroyed_keeps_the_respawn() {
    let stored = EndFightState {
        needs_state_scanning: false,
        dragon_killed: true,
        previously_killed: true,
        exit_portal_location: Some(BlockPos::new(0, FLOOR_TOP, 0)),
        gateways: vec![4, 3, 2, 1],
        ..EndFightState::new()
    };
    let (mut state, storage, rx, _recording) = end_state(end_world(Some(&stored)), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    wait_for_arena(&mut state, &storage, &rx);
    let center = BlockPos::new(0, FLOOR_TOP + 1, 0);
    let bystander = state
        .in_level(LevelId::END, true, |state| {
            for (dx, dz) in [(0, -3), (0, 3), (-3, 0), (3, 0)] {
                state
                    .summon_entity(
                        "minecraft:end_crystal",
                        Vec3::new(
                            f64::from(center.x + dx) + 0.5,
                            f64::from(center.y),
                            f64::from(center.z + dz) + 0.5,
                        ),
                        None,
                    )
                    .expect("the ritual crystal");
            }
            let bystander =
                state.summon_entity("minecraft:end_crystal", Vec3::new(20.5, 90.0, 20.5), None);
            state.try_respawn_end_dragon();
            bystander
        })
        .expect("the end")
        .expect("the bystander crystal");
    assert_eq!(fight(&state).respawn_stage, Some(DragonRespawnStage::Start));
    let destroyed = state
        .in_level(LevelId::END, true, |state| {
            state.hurt_end_crystal(bystander, None)
        })
        .unwrap();
    assert!(destroyed);
    assert_eq!(fight(&state).respawn_stage, Some(DragonRespawnStage::Start));
}

#[test]
fn a_hit_crystal_explodes_and_an_invulnerable_one_refuses() {
    let (mut state, storage, rx, _recording) = end_state(end_world(None), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    let id = state
        .summon_entity("minecraft:end_crystal", Vec3::new(5.5, 64.0, 5.5), None)
        .expect("a crystal");
    assert!(state.hurt_end_crystal(id, None));
    assert!(
        state.block_changes.context.entities.get(id).is_none(),
        "the crystal is gone"
    );
    let exploded = state
        .block_changes
        .context
        .events
        .entities
        .events()
        .iter()
        .any(|event| {
            matches!(
                event,
                plank_game::entity::events::EntityEvent::Explode(outcome)
                    if (outcome.radius - 6.0).abs() < f32::EPSILON
            )
        });
    assert!(exploded, "the crystal exploded");
    let guarded = state
        .summon_entity("minecraft:end_crystal", Vec3::new(6.5, 64.0, 6.5), None)
        .expect("a guarded crystal");
    state
        .block_changes
        .context
        .entities
        .get_mut(guarded)
        .unwrap()
        .base
        .invulnerable = true;
    assert!(!state.hurt_end_crystal(guarded, None));
    assert!(state.block_changes.context.entities.get(guarded).is_some());
}

// --- M11c2 OR2: the fight digest -------------------------------------------------------------

/// The official jar's fight digest (committed in plank-game's testdata; its loader is
/// `plank_game::entity::ai::oracle_or2`).
const FIGHT_DIGEST: &str =
    include_str!("../../../../plank-game/src/entity/ai/testdata/fight.digest");

/// A digest file as `<key> <hash>`.
fn digest_entries(text: &str) -> std::collections::BTreeMap<String, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.rsplit_once(' '))
        .map(|(key, hash)| (key.to_owned(), hash.to_owned()))
        .collect()
}

/// The oracle's `sha16`: the first 8 bytes of SHA-256, in hex.
fn sha16(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())[..8]
        .iter()
        .fold(String::new(), |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// The dragons of the end, as `(id, uuid)`.
fn dragons(state: &mut ServerState) -> Vec<(i32, u128)> {
    state
        .in_level(LevelId::END, true, |state| {
            state
                .block_changes
                .context
                .entities
                .iter()
                .filter(|entity| {
                    entity.base.is_alive()
                        && plank_game::entity::mob::kinds::ender_dragon::record::is_dragon(entity)
                })
                .map(|entity| (entity.base.id, entity.base.uuid))
                .collect()
        })
        .unwrap_or_default()
}

/// One `F <fx> <idx> <tick>` line of the ritual: stage, time, beam targets (crystals sorted by
/// position) and the dragon count.
fn ritual_line(state: &mut ServerState, tick: usize) -> (String, String) {
    let text = state
        .in_level(LevelId::END, true, |state| {
            use plank_game::entity::static_entity::end_crystal;
            let (stage, time, respawn_crystals) = {
                let fight = state.world.end_fight.as_ref().expect("the fight");
                let current = fight.state();
                (
                    current.respawn_stage,
                    current.respawn_time,
                    current.respawn_crystals.clone(),
                )
            };
            let mut crystals: Vec<((i32, i32, i32), Option<BlockPos>)> = state
                .block_changes
                .context
                .entities
                .iter()
                .filter(|entity| {
                    entity.base.is_alive()
                        && end_crystal::is_end_crystal(entity)
                        && respawn_crystals.contains(&Uuid::from_u128(entity.base.uuid))
                })
                .map(|entity| {
                    let pos = entity.base.block_pos();
                    ((pos.x, pos.y, pos.z), end_crystal::beam_target(entity))
                })
                .collect();
            crystals.sort_by_key(|crystal| crystal.0);
            let beams = crystals
                .iter()
                .map(|(_, beam)| {
                    beam.map_or_else(
                        || "-".to_owned(),
                        |pos| format!("{},{},{}", pos.x, pos.y, pos.z),
                    )
                })
                .collect::<Vec<_>>()
                .join("|");
            let dragons = state
                .block_changes
                .context
                .entities
                .iter()
                .filter(|entity| {
                    entity.base.is_alive()
                        && plank_game::entity::mob::kinds::ender_dragon::record::is_dragon(entity)
                })
                .count();
            format!(
                "F c2f_arena 0 {tick} stage={} time={time} beams={beams} dragon={dragons}",
                stage.map_or_else(|| "none".to_owned(), |stage| stage.name().to_owned())
            )
        })
        .expect("the end is loaded");
    (format!("F c2f_arena 0 {tick}"), text)
}

/// One `<kill1|kill2>` line: the egg count around the podium, the gateways, the popped one and
/// the flags of the fight and its boss bar.
fn kill_line(state: &mut ServerState, name: &str, before: &[i32]) -> (String, String) {
    let text = state
        .in_level(LevelId::END, true, |state| {
            let (current, visible, players) = {
                let fight = state.world.end_fight.as_ref().expect("the fight");
                (
                    fight.state().clone(),
                    fight.boss().visible(),
                    fight.boss().players().len(),
                )
            };
            let egg = plank_data::blocks::default_state("minecraft:dragon_egg").unwrap();
            let mut eggs = 0;
            if let Some(location) = current.exit_portal_location {
                let world = state.level_blocks();
                for x in -6..=6 {
                    for y in -4..=8 {
                        for z in -6..=6 {
                            if world.state(BlockPos::new(location.x + x, location.y + y, location.z + z))
                                == egg
                            {
                                eggs += 1;
                            }
                        }
                    }
                }
            }
            let popped = before.last().copied().unwrap_or(-1);
            format!(
                "F c2f_arena 0 {name} egg={eggs} gateways={} popped={popped} previously={} killed={} bar={} players={players}",
                current.gateways.len(),
                u8::from(current.previously_killed),
                u8::from(current.dragon_killed),
                u8::from(visible)
            )
        })
        .expect("the end is loaded");
    (format!("F c2f_arena 0 {name}"), text)
}

/// The end of the ritual: the fight's kill flag and the dragon it summoned.
fn end_line(state: &mut ServerState) -> (String, String) {
    let killed = fight(state).dragon_killed;
    let dragon_count = dragons(state).len();
    (
        "F c2f_arena 0 end".to_owned(),
        format!(
            "F c2f_arena 0 end killed={} dragon={dragon_count}",
            u8::from(killed)
        ),
    )
}

/// The fight digest: the first kill's outputs, the 600-tick crystal respawn ritual and the
/// later kill (no second egg, one gateway less).
#[test]
fn m11c2_or2_fight_matches_the_oracle() {
    let stored = EndFightState {
        needs_state_scanning: false,
        exit_portal_location: Some(BlockPos::new(0, FLOOR_TOP, 0)),
        ..EndFightState::new()
    };
    let mut world = end_world(Some(&stored));
    world.seed = 1;
    let (mut state, storage, rx, _recording) = end_state(world, false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    wait_for_arena(&mut state, &storage, &rx);
    let mut spawned = Vec::new();
    for _ in 0..200 {
        run_frozen(&mut state, &storage, &rx, 1);
        spawned = dragons(&mut state);
        if !spawned.is_empty() {
            break;
        }
    }
    let (id, uuid) = *spawned.first().expect("the fight starts its dragon");
    // First kill through the fight's own event path (the oracle calls setDragonKilled).
    let before = fight(&state).gateways.clone();
    state.in_level(LevelId::END, true, |state| {
        state
            .block_changes
            .context
            .end_fight_events
            .push(EndFightEvent::DragonKilled { id, uuid });
    });
    run_frozen(&mut state, &storage, &rx, 1);
    let mut lines = vec![kill_line(&mut state, "kill1", &before)];
    state.in_level(LevelId::END, true, |state| {
        let mut world = state.level_blocks();
        plank_game::entity::remove_entity(
            &mut world,
            id,
            plank_game::entity::RemovalReason::Discarded,
        );
    });
    // The ritual: four crystals three blocks out from the portal's centre, one per side.
    let center = BlockPos::new(0, FLOOR_TOP + 1, 0);
    state.in_level(LevelId::END, true, |state| {
        for (dx, dz) in [(0, -3), (3, 0), (0, 3), (-3, 0)] {
            state
                .summon_entity(
                    "minecraft:end_crystal",
                    Vec3::new(
                        f64::from(center.x + dx) + 0.5,
                        f64::from(center.y),
                        f64::from(center.z + dz) + 0.5,
                    ),
                    None,
                )
                .expect("the ritual crystal");
        }
        state.try_respawn_end_dragon();
    });
    for tick in 1..=700 {
        run_frozen(&mut state, &storage, &rx, 1);
        lines.push(ritual_line(&mut state, tick));
        if fight(&state).respawn_stage.is_none() {
            break;
        }
    }
    lines.push(end_line(&mut state));
    if let Some((id, uuid)) = dragons(&mut state).first().copied() {
        let before = fight(&state).gateways.clone();
        state.in_level(LevelId::END, true, |state| {
            state
                .block_changes
                .context
                .end_fight_events
                .push(EndFightEvent::DragonKilled { id, uuid });
        });
        run_frozen(&mut state, &storage, &rx, 1);
        lines.push(kill_line(&mut state, "kill2", &before));
    }
    let expected = digest_entries(FIGHT_DIGEST);
    let mut problems = Vec::new();
    for (key, line) in &lines {
        match expected.get(key) {
            Some(hash) if *hash == sha16(line) => {}
            Some(_) => problems.push(format!("{key}: plank {line}")),
            None => problems.push(format!("{key}: not in the digest")),
        }
    }
    for key in expected.keys() {
        if !lines.iter().any(|(k, _)| k == key) {
            problems.push(format!("{key}: missing in Plank"));
        }
    }
    assert!(
        problems.is_empty(),
        "{} problems:\n{}",
        problems.len(),
        problems
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// `/kill` of the dragon tells the fight inside the command, before any tick
/// (`EnderDragon.kill`).
#[test]
fn a_killed_dragon_is_recorded_by_the_command_itself() {
    let (mut state, storage, rx, _recording) = end_state(end_world(None), false);
    storage.script_player(uuid_of("Alex"), saved_in(END_UUID));
    join(&mut state, &storage, &rx, 1, "Alex");
    run_until_scanned(&mut state, &storage, &rx);
    dragon(&mut state).expect("the fight started its dragon");
    state.handle(
        Inbound::Console {
            line: "execute in minecraft:the_end run kill @e[type=minecraft:ender_dragon]".into(),
        },
        frozen_now(),
    );
    assert!(fight(&state).dragon_killed);
}

/// A chunk of the death's blocks whose stored record is unreadable is named in the log.
#[test]
fn a_death_names_the_chunk_that_will_not_be_saved() {
    let uuid = 0x1234_u128;
    let stored = EndFightState {
        needs_state_scanning: false,
        dragon_uuid: Some(Uuid::from_u128(uuid)),
        exit_portal_location: Some(BlockPos::new(0, FLOOR_TOP, 0)),
        gateways: expected_gateways(5),
        ..EndFightState::new()
    };
    let (mut state, storage, rx, _recording) = end_state(end_world(Some(&stored)), false);
    storage.script_chunk(
        ChunkKey::new(LevelId::END, ChunkPos::new(0, 0)),
        plank_ports::ChunkLoadResult::Corrupt {
            reason: "test".into(),
        },
    );
    run_frozen(&mut state, &storage, &rx, 1);
    let logs = super::commands_players::with_logs(|| {
        state.in_level(LevelId::END, true, |state| {
            state
                .block_changes
                .context
                .end_fight_events
                .push(EndFightEvent::DragonKilled { id: 7, uuid });
            state.apply_dragon_kills();
        });
    });
    assert!(fight(&state).dragon_killed);
    assert!(
        logs.iter()
            .any(|line| line.contains("chunk [0, 0] is not saved")),
        "{logs:?}"
    );
}

mod real_ritual;
