//! World e2e tests of the composition root (M3 W3-B): Plank started in-process on real Anvil
//! worlds in temporary folders, checked through the files it writes and the lines it logs.
//! No Docker needed.
//!
//! The world files are read with the independent `world_scan` reader and the anvil adapter's
//! NBT file helpers; logs are captured with a subscriber scoped to the test thread (the
//! server's setup and game threads log to their caller's subscriber).

// Test code: panicking on failure and printing diffs are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use plank_anvil::nbt_file::{encode_gzip_nbt, read_gzip_nbt};
use plank_anvil::{LockError, SessionLock};
use plank_app::ServerSettings;
use plank_config::PlankConfig;
use plank_nbt::{Compound, Tag};
use plank_net::RconSettings;
use plank_server::{WorldConfig, launch, launch_cancellable};
use plank_testkit::client::{KnownPacks, Session, TestClient};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, launch_config, launch_config_with, reference_settings,
    reference_world, start_plank_in, start_plank_launch, with_dimensions,
};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_testkit::session::PlaySession;
use plank_testkit::world_scan::{self, ChunkRecord};
use plank_types::ChunkPos;
use tracing_subscriber::fmt::MakeWriter;

/// The overworld folder of a Paper 26.x world.
const OVERWORLD: &str = "dimensions/minecraft/overworld";

/// Log output shared between the capturing subscriber and the test.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

impl Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Logs {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Runs `f` with a subscriber capturing INFO and above on this thread (and on the threads
/// the server propagates it to). Returns `f`'s result and the captured text.
fn capture<T>(f: impl FnOnce() -> T) -> (T, String) {
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let out = tracing::subscriber::with_default(subscriber, f);
    (out, logs.text())
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// The reference world configuration with a pregeneration radius.
fn config(pregen_radius: u32) -> WorldConfig {
    WorldConfig {
        pregen_radius,
        pregen_threads: 2,
        ..reference_world(Path::new("unused"))
    }
}

fn start(world: TempWorld, pregen_radius: u32) -> PlankUnderTest {
    start_plank_in(world, reference_settings(), config(pregen_radius), None).unwrap()
}

fn region_dir(world: &Path) -> PathBuf {
    world.join(OVERWORLD).join("region")
}

fn records(world: &Path) -> BTreeMap<ChunkPos, ChunkRecord> {
    world_scan::chunk_records(&region_dir(world)).unwrap()
}

fn assert_reloaded_with_advanced_tick_metadata(
    before: &ChunkRecord,
    after: &ChunkRecord,
    pos: ChunkPos,
) {
    let mut before_nbt = before.nbt().expect("before chunk NBT").clone();
    let mut after_nbt = after.nbt().expect("after chunk NBT").clone();
    for key in ["InhabitedTime", "LastUpdate"] {
        let old = before_nbt
            .remove(key)
            .and_then(|tag| tag.as_i64())
            .unwrap_or_else(|| panic!("chunk {pos} has no old {key}"));
        let new = after_nbt
            .remove(key)
            .and_then(|tag| tag.as_i64())
            .unwrap_or_else(|| panic!("chunk {pos} has no new {key}"));
        assert!(
            new > old,
            "chunk {pos} did not advance {key}: {old} -> {new}"
        );
    }
    assert_eq!(
        after_nbt, before_nbt,
        "chunk {pos} was regenerated or changed beyond tick metadata"
    );
}

/// The `(2r+1)²` square of chunks around (0, 0).
fn square(r: i32) -> BTreeSet<ChunkPos> {
    (-r..=r)
        .flat_map(|x| (-r..=r).map(move |z| ChunkPos::new(x, z)))
        .collect()
}

fn read_nbt(path: &Path) -> Compound {
    read_gzip_nbt(path).unwrap().expect("file exists")
}

/// The overworld generator `type` stored in `world_gen_settings`.
fn stored_generator_type(world: &Path) -> String {
    let settings = read_nbt(
        &world
            .join(OVERWORLD)
            .join("data/minecraft/world_gen_settings.dat"),
    );
    settings
        .compound("data")
        .and_then(|data| data.compound("dimensions"))
        .and_then(|dims| dims.compound("minecraft:overworld"))
        .and_then(|overworld| overworld.compound("generator"))
        .and_then(|generator| generator.string("type"))
        .expect("an overworld generator type")
        .to_owned()
}

fn assert_unlocked(world: &Path) {
    drop(SessionLock::acquire(world).expect("the world's lock must be released"));
}

#[test]
fn an_empty_folder_gets_a_new_world_and_its_lock() {
    let plank = start(TempWorld::empty().unwrap(), 0);
    let dir = plank.world_path().to_path_buf();

    // R55: the four overworld SavedData files and level.dat, no root data/minecraft.
    for file in [
        "level.dat",
        "session.lock",
        "dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat",
        "dimensions/minecraft/overworld/data/minecraft/world_clocks.dat",
        "dimensions/minecraft/overworld/data/paper/metadata.dat",
        "dimensions/minecraft/overworld/data/paper/level_overrides.dat",
    ] {
        assert!(dir.join(file).is_file(), "{file} is missing");
    }
    assert!(!dir.join("data").exists(), "no root data folder (D11)");
    assert_eq!(stored_generator_type(&dir), "minecraft:flat");

    // The running server holds the lock (R50).
    assert!(matches!(
        SessionLock::acquire(&dir),
        Err(LockError::AlreadyLocked(_))
    ));

    let world = plank.shutdown();
    assert_eq!(
        std::fs::read(world.path().join("session.lock")).unwrap(),
        [0xE2, 0x98, 0x83],
        "the lock file holds a snowman, as in vanilla"
    );
    assert_unlocked(world.path());
    let level = read_nbt(&world.path().join("level.dat"));
    let data = level.compound("Data").unwrap();
    assert_eq!(data.int("DataVersion"), Some(5023));
    assert_eq!(data.string("LevelName"), Some("world"));
    assert!(!world.path().join("data").exists());
}

#[test]
fn a_second_server_on_the_same_world_reports_already_locked() {
    let plank = start(TempWorld::empty().unwrap(), 0);
    let mut second = launch_config(
        &TempWorld::empty().unwrap(),
        reference_settings(),
        config(0),
        None,
    )
    .unwrap();
    second.world.dir = plank.world_path().to_path_buf();
    let error = launch(second)
        .err()
        .expect("the second server must not start");
    let message = format!("{error:#}");
    assert!(
        message.contains("already locked (possibly by other Minecraft instance?)"),
        "{message}"
    );

    // The first server is unaffected.
    let status = runtime()
        .block_on(TestClient::status(plank.local_addr()))
        .unwrap();
    assert!(status.pong_matches);
    plank.shutdown();
}

#[test]
fn a_level_dat_from_an_older_version_is_refused_untouched() {
    let world = TempWorld::from_fixture("flat").unwrap();
    let level_path = world.path().join("level.dat");
    let mut level = read_nbt(&level_path);
    level
        .compound_mut("Data")
        .unwrap()
        .insert("DataVersion", Tag::Int(4903));
    std::fs::write(&level_path, encode_gzip_nbt(&level).unwrap()).unwrap();
    let before = world_scan::snapshot(world.path()).unwrap();

    let error = launch(launch_config(&world, reference_settings(), config(0), None).unwrap())
        .err()
        .expect("a 4903 world must be refused");
    let message = format!("{error:#}");
    assert!(message.contains("DataVersion 4903"), "{message}");
    assert!(
        message.contains("Open the world once in Paper 26.3"),
        "{message}"
    );

    // Nothing was renamed or written; only the lock file was created.
    let mut after = world_scan::snapshot(world.path()).unwrap();
    after.remove(Path::new("session.lock"));
    assert_eq!(before, after);
    assert_unlocked(world.path());
}

#[test]
fn an_unknown_level_type_creates_a_normal_world_with_a_warning() {
    let mut normal = config(0);
    normal.level_type = "minecraft:no_such_preset".to_owned();

    let (world, logs) = capture(|| {
        start_plank_in(
            TempWorld::empty().unwrap(),
            reference_settings(),
            normal.clone(),
            None,
        )
        .unwrap()
        .shutdown()
    });
    assert!(
        logs.contains(
            "Failed to parse level-type minecraft:no_such_preset, defaulting to minecraft:normal"
        ),
        "{logs}"
    );
    assert!(
        logs.contains("Created a new world \"world\" (seed 1234567890, noise overworld)"),
        "{logs}"
    );
    assert_eq!(stored_generator_type(world.path()), "minecraft:noise");

    // The level type only matters when a world is created: reopening it does not warn.
    let (_, logs) = capture(|| {
        start_plank_in(world, reference_settings(), normal, None)
            .unwrap()
            .shutdown()
    });
    assert!(!logs.contains("Failed to parse level-type"), "{logs}");
    assert!(!logs.contains("Created a new world"), "{logs}");
}

#[test]
fn pregeneration_writes_the_square_before_done_and_never_runs_again() {
    let (world, logs) = capture(|| {
        let plank = start(TempWorld::empty().unwrap(), 4);
        // `launch` returned: the whole 9×9 square is on disk before the network bound.
        let stored = records(plank.world_path());
        assert_eq!(stored.len(), 81);
        assert_eq!(world_scan::full_set(&stored), square(4));
        for record in stored.values() {
            assert_eq!(record.data_version(), Some(5023));
        }
        plank.shutdown()
    });
    assert!(logs.contains("Preparing spawn area"), "{logs}");
    let pregen_line = logs.find("Preparing spawn area").unwrap();
    let done_line = logs.find("Done (").unwrap();
    assert!(pregen_line < done_line, "{logs}");
    let regions = world_scan::snapshot(&region_dir(world.path())).unwrap();

    // A restart of the same world does not pregenerate (R80) and rewrites no chunk.
    let (world, logs) = capture(|| start(world, 4).shutdown());
    assert!(!logs.contains("Preparing spawn area"), "{logs}");
    assert!(!logs.contains("Created a new world"), "{logs}");
    assert_eq!(
        world_scan::snapshot(&region_dir(world.path())).unwrap(),
        regions
    );
}

#[test]
fn stored_chunks_are_reloaded_not_regenerated() {
    let world = start(TempWorld::empty().unwrap(), 4).shutdown();
    let pregenerated = records(world.path());
    assert_eq!(pregenerated.len(), 81);
    // Header timestamps have a resolution of one second: make a rewrite visible.
    std::thread::sleep(Duration::from_millis(1100));

    let plank = start(world, 4);
    let addr = plank.local_addr();
    runtime().block_on(async {
        let mut session = PlaySession::join(addr, "Reloader", KnownPacks::Echo)
            .await
            .unwrap();
        let complete = session
            .pump_until(Duration::from_secs(120), &mut |trace| trace.chunks >= 473)
            .await
            .unwrap();
        assert!(complete, "only {} chunks arrived", session.trace().chunks);
    });
    let world = plank.shutdown();

    let after = records(world.path());
    // The chunks generated on demand around the player were saved too...
    assert!(after.len() > pregenerated.len(), "{} chunks", after.len());
    // ...but every stored chunk was served from disk: only the tick metadata advanced.
    for (pos, before) in &pregenerated {
        let now = &after[pos];
        assert!(
            now.timestamp > before.timestamp,
            "chunk {pos} was not rewritten"
        );
        assert_reloaded_with_advanced_tick_metadata(before, now, *pos);
    }
}

#[test]
fn cancelling_pregeneration_returns_none_and_releases_the_lock() {
    let world = TempWorld::empty().unwrap();
    let settings = ServerSettings {
        storage: plank_app::StorageTuning {
            // A short backlog keeps the drain after the cancel quick.
            max_pending_writes: 64,
            ..plank_app::StorageTuning::default()
        },
        ..reference_settings()
    };
    // Far more chunks than can be generated before the cancel lands.
    let launch = launch_config(&world, settings, config(200), None).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));

    // Cancel as soon as the first region file exists: pregeneration is under way.
    let region = region_dir(world.path());
    let canceller = {
        let cancel = Arc::clone(&cancel);
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(120);
            while Instant::now() < deadline {
                let started =
                    std::fs::read_dir(&region).is_ok_and(|mut entries| entries.next().is_some());
                if started {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            cancel.store(true, Ordering::SeqCst);
        })
    };

    let (result, logs) = capture(|| launch_cancellable(launch, cancel));
    canceller.join().unwrap();
    assert!(result.unwrap().is_none(), "a cancelled start returns None");
    assert!(logs.contains("Pregeneration interrupted after"), "{logs}");
    assert!(!logs.contains("Done ("), "{logs}");

    // Storage shut down cleanly: the lock is free, the submitted chunks are on disk and the
    // world opens again (without pregenerating: it was not created by that start).
    assert_unlocked(world.path());
    let written = records(world.path()).len();
    assert!(written > 0 && written < 401 * 401, "{written} chunks");
    let (_, logs) = capture(|| start(world, 200).shutdown());
    assert!(!logs.contains("Preparing spawn area"), "{logs}");
}

/// A new world of `level_type` with structures off (as the reference world), RCON on and a
/// short view distance, started with the default pregeneration (none): `Done` comes right
/// after the spawn search and every chunk is generated on demand.
fn start_new_world(level_type: &str, dimensions: bool) -> (PlankUnderTest, Rcon) {
    start_world(TempWorld::empty().unwrap(), level_type, dimensions)
}

/// Plank with RCON on `world` (view distance 2, `level_type` for a new world), with the nether
/// and the end loaded only when `dimensions` is set.
fn start_world(world: TempWorld, level_type: &str, dimensions: bool) -> (PlankUnderTest, Rcon) {
    let mut settings = reference_settings();
    settings.view_distance = 2;
    settings.simulation_distance = 2;
    let mut config = config(0);
    level_type.clone_into(&mut config.level_type);
    if dimensions {
        config = with_dimensions(config);
    }
    let mut launch =
        launch_config_with(&world, settings, config, None, PlankConfig::default()).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: RCON_PASSWORD.to_owned(),
    });
    let plank = start_plank_launch(world, launch).unwrap();
    let rcon = RconTarget::new(plank.rcon_addr().expect("RCON is enabled"), RCON_PASSWORD)
        .wait_ready(Duration::from_secs(30))
        .unwrap();
    (plank, rcon)
}

/// The RCON password of [`start_new_world`].
const RCON_PASSWORD: &str = "spawn-prep";

/// How long a test waits for chunks generated on demand (noise chunks are slow in a debug
/// build).
const GENERATION_WAIT: Duration = Duration::from_secs(300);

/// Stands still on the ground like a loaded client for 100 client ticks (more than the 80
/// floating ticks a player may spend over air), answering the server meanwhile.
async fn stand_still(session: &mut Session) -> anyhow::Result<()> {
    let at = session.position().expect("a position");
    for _ in 0..100 {
        session.move_tick(at[0], at[1], at[2]).await?;
        session.pump_for(Duration::from_millis(50)).await?;
    }
    Ok(())
}

/// M12 SP (`PrepareSpawnTask`): a player joining the moment a new noise world reaches `Done`
/// waits in configuration until the chunks around the spawn exist, then stands on generated
/// ground: it is not kicked for floating and gets its chunks.
#[test]
fn a_join_at_done_in_a_new_noise_world_stands_on_its_chunks() {
    let (plank, _rcon) = start_new_world("minecraft:normal", false);
    let addr = plank.local_addr();
    let result = runtime().block_on(async {
        let mut session = Session::join(addr, "Early").await?;
        session.wait_ready().await?;
        stand_still(&mut session).await?;
        session.wait_chunks(9, GENERATION_WAIT).await?;
        session.pump_for(Duration::from_millis(500)).await?;
        anyhow::Ok(())
    });
    plank.shutdown();
    result.unwrap();
}

/// Whether `trace` holds a `respawn` after packet `mark` and at least `chunks` chunk packets
/// after that `respawn`.
fn chunks_after_respawn(
    trace: &plank_testkit::client::JoinTrace,
    mark: usize,
    chunks: usize,
) -> bool {
    use plank_protocol::ids_26_3::play::clientbound as cb;
    let packets = &trace.packets[mark.min(trace.packets.len())..];
    packets
        .iter()
        .position(|p| p.state == plank_protocol::State::Play && p.id == cb::RESPAWN)
        .is_some_and(|at| {
            packets[at..]
                .iter()
                .filter(|p| p.id == cb::LEVEL_CHUNK_WITH_LIGHT)
                .count()
                >= chunks
        })
}

/// M12 SP: in a new world, a level change into the ungenerated (noise) nether and a respawn
/// at a world spawn nobody generated yet both end with the player in generated terrain, receiving its chunks, and
/// still online. The level change is not held (as in vanilla), but a confirmation into a
/// chunk that is not loaded yet is not judged floating; the respawn waits for the spawn
/// walk's chunks before `respawn` is sent, so it lands on generated ground.
#[test]
fn a_level_change_and_a_respawn_into_ungenerated_terrain_get_their_chunks() {
    use plank_protocol::packets::play::{ClientCommand, ClientCommandAction};

    // A superflat overworld keeps the test short; its nether is a noise level all the same.
    let (plank, mut rcon) = start_new_world("minecraft:flat", true);
    let addr = plank.local_addr();
    let result = runtime().block_on(async {
        let mut session = Session::join(addr, "Traveller").await?;
        session.wait_ready().await?;
        session.wait_chunks(9, GENERATION_WAIT).await?;

        // Into the nether, where nothing was generated, onto its bedrock roof. The client
        // confirms the teleport at once and sends no move while it waits for its chunks.
        let mark = session.mark();
        rcon.command("execute in minecraft:the_nether run tp Traveller 0.5 128 0.5")?;
        let moved = session
            .pump_until(GENERATION_WAIT, &mut |t| chunks_after_respawn(t, mark, 9))
            .await?;
        anyhow::ensure!(moved, "no nether chunks: {} in all", session.trace().chunks);
        session.pump_for(Duration::from_secs(5)).await?;

        // Death there, with the world spawn moved to terrain nobody generated.
        let mark = session.mark();
        rcon.command("setworldspawn 4000 100 4000")?;
        rcon.command("kill Traveller")?;
        session
            .send(&ClientCommand {
                action: ClientCommandAction::PerformRespawn,
            })
            .await?;
        let respawned = session
            .pump_until(GENERATION_WAIT, &mut |t| chunks_after_respawn(t, mark, 9))
            .await?;
        anyhow::ensure!(respawned, "no chunks after the respawn");
        let at = session.position().expect("a position");
        anyhow::ensure!(
            (at[0] - 4000.5).abs() <= 11.0 && (at[2] - 4000.5).abs() <= 11.0,
            "respawned at {at:?}"
        );
        session.pump_for(Duration::from_secs(5)).await?;
        anyhow::Ok(())
    });
    plank.shutdown();
    result.unwrap();
}

/// M12 FX6: with `allow-nether` and `allow-end` off, as on Paper, only the overworld is loaded
/// and listed at login, a player saved in the nether joins the overworld at their saved
/// position, commands naming a disabled level fail as for an unknown dimension, and nothing is
/// written in the disabled levels' folders.
#[test]
fn disabled_levels_are_neither_loaded_nor_listed_nor_written() {
    use plank_protocol::packets::play::Login;

    // A first start with both levels on leaves a player saved in the nether.
    let (plank, mut rcon) = start_new_world("minecraft:flat", true);
    let addr = plank.local_addr();
    let result = runtime().block_on(async {
        let mut session = Session::join(addr, "Traveller").await?;
        session.wait_ready().await?;
        session.wait_chunks(9, GENERATION_WAIT).await?;
        let mark = session.mark();
        rcon.command("execute in minecraft:the_nether run tp Traveller 0.5 128 0.5")?;
        let moved = session
            .pump_until(GENERATION_WAIT, &mut |t| chunks_after_respawn(t, mark, 9))
            .await?;
        anyhow::ensure!(moved, "no nether chunks");
        session.disconnect().await?;
        anyhow::Ok(())
    });
    let world = plank.shutdown();
    result.unwrap();
    let nether = world.path().join("dimensions/minecraft/the_nether");
    let end = world.path().join("dimensions/minecraft/the_end");
    let snapshot = |dir: &Path| world_scan::snapshot(dir).unwrap();
    let nether_before = snapshot(&nether);
    let end_before = snapshot(&end);

    // The second start has both off.
    let (plank, mut rcon) = start_world(world, "minecraft:flat", false);
    let addr = plank.local_addr();
    let result = runtime().block_on(async {
        let mut session = Session::join(addr, "Traveller").await?;
        session.wait_ready().await?;
        let login: Login = plank_testkit::compare::first_login(session.trace())?;
        let levels: Vec<String> = login.levels.iter().map(ToString::to_string).collect();
        anyhow::ensure!(levels == ["minecraft:overworld"], "login levels {levels:?}");
        anyhow::ensure!(
            login.spawn.dimension.to_string() == "minecraft:overworld",
            "joined {}",
            login.spawn.dimension
        );
        let position = plank_testkit::compare::first_position(session.trace())?;
        anyhow::ensure!(
            (position.x, position.y, position.z) == (0.5, 128.0, 0.5),
            "joined at {:?}",
            (position.x, position.y, position.z)
        );
        for level in ["the_nether", "the_end"] {
            let reply = rcon.command(&format!(
                "execute in minecraft:{level} run tp Traveller 0 100 0"
            ))?;
            anyhow::ensure!(
                reply.contains(&format!("Unknown dimension 'minecraft:{level}'")),
                "{level}: {reply}"
            );
        }
        session.disconnect().await?;
        anyhow::Ok(())
    });
    // Keeps the folder until the checks below.
    let _world = plank.shutdown();
    result.unwrap();
    assert_eq!(snapshot(&nether), nether_before, "the nether's folder");
    assert_eq!(snapshot(&end), end_before, "the end's folder");
}
