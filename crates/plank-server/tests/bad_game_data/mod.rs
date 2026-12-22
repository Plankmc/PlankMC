//! One join while the game data cannot be built: the client is told why, the server asks to
//! stop and the stored player stays as it was.
//!
//! Each user is its own test binary: a failed build stays for the whole process.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use plank_nbt::Compound;
use plank_testkit::client::{Kicked, TestClient};
use plank_testkit::harness::{TempWorld, launch_config_with, reference_settings, reference_world};
use plank_types::offline_uuid;

const NAME: &str = "Alex";

/// The invented entry `install` puts in the place of the good data.
pub const ENTRY: &str = "plank:invented";

/// Starts a server, lets `spoil` replace the data its first join builds from, joins once and
/// checks what happened.
pub fn one_join_after(spoil: impl FnOnce(plank_data::GameVersion, Vec<(String, String)>)) {
    let world = TempWorld::empty().unwrap();
    let config = reference_world(world.path());
    let config = launch_config_with(
        &world,
        reference_settings(),
        config,
        None,
        plank_config::PlankConfig::default(),
    )
    .unwrap();
    let server = plank_server::launch(config).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let asked = Arc::clone(&stop);
    server
        .server()
        .on_stop_request(move || asked.store(true, Ordering::SeqCst));

    let level = plank_anvil::nbt_file::read_gzip_nbt(&world.path().join("level.dat"))
        .unwrap()
        .unwrap();
    let data_version = level.compound("Data").unwrap().int("DataVersion").unwrap();
    let players = world.path().join("players").join("data");
    std::fs::create_dir_all(&players).unwrap();
    let file = players.join(format!("{}.dat", offline_uuid(NAME)));
    let mut stored = Compound::new();
    stored.insert("DataVersion", data_version);
    let bytes = plank_anvil::nbt_file::encode_gzip_nbt(&stored).unwrap();
    std::fs::write(&file, &bytes).unwrap();

    spoil(
        plank_data::game_data::current(),
        vec![(
            ENTRY.to_owned(),
            r#"{"type":"plank:no_such_type"}"#.to_owned(),
        )],
    );

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let error = runtime
        .block_on(TestClient::join(server.local_addr(), NAME, 1))
        .expect_err("the player is not placed");
    let kicked = error
        .downcast_ref::<Kicked>()
        .unwrap_or_else(|| panic!("a disconnect with a reason: {error:#}"));
    assert!(kicked.reason.contains(ENTRY), "{}", kicked.reason);

    let deadline = Instant::now() + Duration::from_secs(30);
    while !stop.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "no stop was asked for");
        std::thread::sleep(Duration::from_millis(20));
    }
    server.shutdown();
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert_eq!(std::fs::read_dir(&players).unwrap().count(), 1);
}
