//! Differential tests: the same scripted client against Paper 26.3 (Docker) and Plank.
//!
//! Run with `cargo nextest run -p plank-testkit --features docker --test docker --profile docker
//! -E 'test(/^differential::/)'`.
//! The Paper container is started (or reused) through `docker/paper/compose.yml`.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing diffs are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::sync::OnceLock;

use plank_protocol::State;
use plank_protocol::ids_26_3::play::clientbound as play_ids;
use plank_protocol::packets::play::{LevelChunkWithLight, Login};
use plank_testkit::client::{JoinTrace, TestClient, decode};
use plank_testkit::harness::{ensure_paper, start_plank};
use plank_testkit::trace::{decode_sections, packet_names, registries, tags};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn paper() -> std::net::SocketAddr {
    static ADDR: OnceLock<std::net::SocketAddr> = OnceLock::new();
    *ADDR.get_or_init(|| ensure_paper().expect("Paper reference server"))
}

/// Joins Paper, waiting out its connection throttle (`bukkit.yml`, 4 s by default).
fn join_paper(name: &str, chunks: usize) -> JoinTrace {
    for _ in 0..5 {
        match runtime().block_on(TestClient::join(paper(), name, chunks)) {
            Ok(trace) => return trace,
            Err(e) if e.to_string().contains("throttled") => {
                std::thread::sleep(std::time::Duration::from_millis(4500));
            }
            Err(e) => panic!("join Paper: {e:#}"),
        }
    }
    panic!("Paper kept throttling the connection");
}

/// Joins both servers with the same client script.
fn join_both(name: &str, chunks: usize) -> (JoinTrace, JoinTrace) {
    let paper_trace = join_paper(name, chunks);
    let plank = start_plank(Some(256)).unwrap();
    let plank_trace = runtime()
        .block_on(TestClient::join(plank.local_addr(), name, chunks))
        .expect("join Plank");
    plank.shutdown();
    (paper_trace, plank_trace)
}

#[test]
fn status_matches_paper() {
    let paper_status = runtime().block_on(TestClient::status(paper())).unwrap();
    let plank = start_plank(Some(256)).unwrap();
    let plank_status = runtime()
        .block_on(TestClient::status(plank.local_addr()))
        .unwrap();
    plank.shutdown();

    println!("Paper: {}", paper_status.json);
    println!("Plank: {}", plank_status.json);
    assert!(paper_status.pong_matches && plank_status.pong_matches);
    // `players.online` depends on what other tests are doing, so it is not compared.
    for pointer in ["/version/protocol", "/players/max"] {
        assert_eq!(
            paper_status.json.pointer(pointer),
            plank_status.json.pointer(pointer),
            "{pointer}"
        );
    }
    // The MOTD text must match whatever JSON shape each server picks.
    let text = |v: &serde_json::Value| match &v["description"] {
        serde_json::Value::String(s) => s.clone(),
        other => other["text"].as_str().unwrap_or_default().to_owned(),
    };
    assert_eq!(text(&paper_status.json), text(&plank_status.json));
}

#[test]
fn configuration_matches_paper() {
    let (paper_trace, plank_trace) = join_both("DiffConfig", 1);

    let paper_names = packet_names(&paper_trace, State::Configuration);
    let plank_names = packet_names(&plank_trace, State::Configuration);
    println!("Paper configuration: {paper_names:#?}");
    println!("Plank configuration: {plank_names:#?}");

    // Registry data must be identical: same registries, same entries, same order.
    let paper_registries = registries(&paper_trace).unwrap();
    let plank_registries = registries(&plank_trace).unwrap();
    let paper_keys: Vec<_> = paper_registries.keys().collect();
    let plank_keys: Vec<_> = plank_registries.keys().collect();
    assert_eq!(paper_keys, plank_keys, "synchronized registries");
    for (name, paper_data) in &paper_registries {
        // Paper registers a few entries of its own (e.g. `paper:raw` chat type). They are a
        // documented, known difference (docs/known-differences.md): compare the rest.
        let mut paper_data = paper_data.clone();
        let extensions: Vec<String> = paper_data
            .entries
            .iter()
            .filter(|e| e.id.namespace() == "paper")
            .map(|e| e.id.to_string())
            .collect();
        if !extensions.is_empty() {
            println!("known Paper extension in {name}: {extensions:?}");
            paper_data.entries.retain(|e| e.id.namespace() != "paper");
        }
        assert_eq!(
            Some(&paper_data),
            plank_registries.get(name),
            "registry {name}"
        );
    }

    // Tags must resolve to the same ids.
    let paper_tags = tags(&paper_trace).unwrap();
    let plank_tags = tags(&plank_trace).unwrap();
    assert_eq!(
        paper_tags.keys().collect::<Vec<_>>(),
        plank_tags.keys().collect::<Vec<_>>(),
        "tag registries"
    );
    for (registry, paper_registry_tags) in &paper_tags {
        let plank_registry_tags = &plank_tags[registry];
        for (tag, ids) in paper_registry_tags {
            assert_eq!(Some(ids), plank_registry_tags.get(tag), "{registry} #{tag}");
        }
        assert_eq!(
            paper_registry_tags.len(),
            plank_registry_tags.len(),
            "{registry} tag count"
        );
    }
}

/// A client that does not confirm the core pack gets every registry entry with data. Paper's
/// data (vanilla network codecs) must be contained in Plank's (data generator JSON).
#[test]
fn full_registry_data_matches_paper() {
    use plank_testkit::client::KnownPacks;
    use plank_testkit::trace::nbt_contained;

    let paper_trace = (0..5)
        .find_map(|_| {
            match runtime().block_on(TestClient::join_with(
                paper(),
                "DiffFull",
                1,
                KnownPacks::None,
            )) {
                Ok(trace) => Some(trace),
                Err(e) if e.to_string().contains("throttled") => {
                    std::thread::sleep(std::time::Duration::from_millis(4500));
                    None
                }
                Err(e) => panic!("join Paper: {e:#}"),
            }
        })
        .expect("Paper kept throttling");
    let plank = start_plank(Some(256)).unwrap();
    let plank_trace = runtime()
        .block_on(TestClient::join_with(
            plank.local_addr(),
            "DiffFull",
            1,
            KnownPacks::None,
        ))
        .unwrap();
    plank.shutdown();

    let paper_registries = registries(&paper_trace).unwrap();
    let plank_registries = registries(&plank_trace).unwrap();
    let mut problems = Vec::new();
    for (name, paper_data) in &paper_registries {
        let plank_data = &plank_registries[name];
        let paper_entries: Vec<_> = paper_data
            .entries
            .iter()
            .filter(|e| e.id.namespace() != "paper")
            .collect();
        let paper_ids: Vec<_> = paper_entries.iter().map(|e| e.id.as_str()).collect();
        let plank_ids: Vec<_> = plank_data.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(paper_ids, plank_ids, "{name} entries");
        for (paper_entry, plank_entry) in paper_entries.iter().zip(&plank_data.entries) {
            let (Some(expected), Some(actual)) = (
                paper_entry.data.as_ref().and_then(|n| n.0.as_ref()),
                plank_entry.data.as_ref().and_then(|n| n.0.as_ref()),
            ) else {
                problems.push(format!("{}: missing data", paper_entry.id));
                continue;
            };
            for problem in nbt_contained(expected, actual) {
                problems.push(format!("{} {problem}", paper_entry.id));
            }
        }
    }
    for problem in problems.iter().take(40) {
        println!("{problem}");
    }
    assert!(
        problems.is_empty(),
        "{} differences in full registry data",
        problems.len()
    );
}

#[test]
fn join_sequence_and_chunks_match_paper() {
    let (paper_trace, plank_trace) = join_both("DiffJoin", 49);
    println!("Paper play: {:#?}", packet_names(&paper_trace, State::Play));
    println!("Plank play: {:#?}", packet_names(&plank_trace, State::Play));

    let paper_login: Login =
        decode(paper_trace.first(State::Play, play_ids::LOGIN).unwrap()).unwrap();
    let plank_login: Login =
        decode(plank_trace.first(State::Play, play_ids::LOGIN).unwrap()).unwrap();
    assert_eq!(paper_login.max_players, plank_login.max_players);
    assert_eq!(paper_login.view_distance, plank_login.view_distance);
    assert_eq!(
        paper_login.simulation_distance,
        plank_login.simulation_distance
    );
    assert_eq!(
        paper_login.spawn.dimension_type,
        plank_login.spawn.dimension_type
    );
    assert_eq!(paper_login.spawn.dimension, plank_login.spawn.dimension);
    assert_eq!(paper_login.spawn.game_mode, plank_login.spawn.game_mode);
    assert_eq!(paper_login.spawn.is_flat, plank_login.spawn.is_flat);
    assert_eq!(paper_login.spawn.sea_level, plank_login.spawn.sea_level);
    assert_eq!(
        paper_login.spawn.hashed_seed, plank_login.spawn.hashed_seed,
        "same seed → same hash"
    );

    // Chunk (0, 0): decode Paper's bytes with Plank's codec (proves the layout) and compare
    // the decoded contents.
    let chunk_at = |trace: &JoinTrace| -> LevelChunkWithLight {
        trace
            .in_state(State::Play)
            .filter(|p| p.id == play_ids::LEVEL_CHUNK_WITH_LIGHT)
            .map(|p| decode::<LevelChunkWithLight>(p).expect("chunk packet layout"))
            .find(|c| c.x == 0 && c.z == 0)
            .expect("chunk 0,0")
    };
    let paper_chunk = chunk_at(&paper_trace);
    let plank_chunk = chunk_at(&plank_trace);
    // Heightmaps are a Java map on Paper's side; their wire order is not deterministic.
    let sorted = |c: &LevelChunkWithLight| {
        let mut maps = c.chunk.heightmaps.clone();
        maps.sort_by_key(|h| h.kind.0);
        maps
    };
    assert_eq!(sorted(&paper_chunk), sorted(&plank_chunk), "heightmaps");
    let paper_sections = decode_sections(&paper_chunk.chunk.sections.0, 24).unwrap();
    let plank_sections = decode_sections(&plank_chunk.chunk.sections.0, 24).unwrap();
    for (i, (p, q)) in paper_sections.iter().zip(&plank_sections).enumerate() {
        assert_eq!(p, q, "section {i}");
    }
    assert_eq!(paper_chunk.light, plank_chunk.light, "light");
}
