//! End-to-end tests against an in-process Plank server (no Docker needed).

// Test code: panicking on failure and printing diffs are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::BTreeSet;
use std::time::Duration;

use plank_protocol::State;
use plank_protocol::ids_26_3::{configuration::clientbound as cfg, play::clientbound as play};
use plank_protocol::packets::play::{Login, PlayerPosition, UpdateRecipes};
use plank_testkit::client::{
    JoinTrace, Kicked, KnownPacks, LoginOptions, TestClient, decode, decode_in,
};
use plank_testkit::harness::{start_plank, start_plank_for_version};
use plank_testkit::session::{PlaySession, chunk_pos};
use plank_testkit::trace::packet_names;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn status_ping_answers_like_vanilla() {
    let server = start_plank(Some(256)).unwrap();
    let status = runtime()
        .block_on(TestClient::status(server.local_addr()))
        .unwrap();
    assert!(status.pong_matches);
    let version = plank_data::GameVersion::default();
    assert_eq!(status.json["version"]["protocol"], version.protocol());
    assert_eq!(status.json["version"]["name"], version.release_name());
    assert_eq!(status.json["players"]["max"], 20);
    assert_eq!(status.json["players"]["online"], 0);
    assert_eq!(status.json["description"], "A Minecraft Server");
    server.shutdown();
}

/// The chunks vanilla's `ChunkTrackingView` covers at view distance 10 around chunk (0, 0):
/// a buffer of two chunks per axis, then a strict `< 10²` (R71).
fn vanilla_view_10() -> BTreeSet<(i32, i32)> {
    let axis = |d: i32| (d.abs() - 2).max(0);
    (-11..=11)
        .flat_map(|x| (-11..=11).map(move |z| (x, z)))
        .filter(|&(x, z)| axis(x).pow(2) + axis(z).pow(2) < 100)
        .collect()
}

#[test]
fn client_26_4_joins_plank() {
    let server = start_plank_for_version(Some(256), plank_data::GameVersion::V26_4).unwrap();
    let trace = runtime()
        .block_on(TestClient::join_26_4(server.local_addr(), "Plank264", 1))
        .unwrap();
    assert_eq!(trace.version, plank_data::GameVersion::V26_4);
    assert_eq!(trace.uuid, Some(plank_types::offline_uuid("Plank264")));
    assert!(trace.chunks >= 1);
    let configuration: Vec<_> = trace
        .in_state(State::Configuration)
        .map(|packet| packet.name_for(trace.version))
        .collect();
    for expected in [
        "minecraft:select_known_packs",
        "minecraft:registry_data",
        "minecraft:update_tags",
        "minecraft:finish_configuration",
    ] {
        assert!(
            configuration.contains(&expected),
            "configuration sent {expected}"
        );
    }
    let login_packet = trace
        .in_state(State::Play)
        .find(|packet| packet.name_for(trace.version) == "minecraft:login")
        .expect("play login");
    let login = decode_in::<Login>(trace.version, login_packet).unwrap();
    assert_eq!(login.spawn.dimension.as_str(), "minecraft:overworld");
    server.shutdown();
}

/// The 26.4 mode serves a 26.4 client (protocol 778) and a 26.4.1 one (779) on the same server,
/// each offered the core pack of its own release; a client of the neighbouring protocols
/// (777, 780) is refused with the outdated client or server message.
#[test]
fn both_26_4_releases_join_one_server() {
    let server = start_plank_for_version(Some(256), plank_data::GameVersion::V26_4).unwrap();
    let addr = server.local_addr();
    for (protocol, release) in [(778, "26.4"), (779, "26.4.1")] {
        let login =
            LoginOptions::for_version(addr, plank_data::GameVersion::V26_4).with_protocol(protocol);
        let trace = runtime()
            .block_on(TestClient::join_with_login(
                addr,
                &format!("Both{protocol}"),
                1,
                KnownPacks::Echo,
                &login,
            ))
            .unwrap_or_else(|error| panic!("protocol {protocol} must join: {error:#}"));
        assert!(trace.chunks >= 1, "{protocol}");
        let offer = trace
            .in_state(State::Configuration)
            .find(|packet| packet.name_for(trace.version) == "minecraft:select_known_packs")
            .expect("the known packs request");
        let offer: plank_protocol::packets::configuration::SelectKnownPacksRequest =
            decode_in(trace.version, offer).unwrap();
        assert_eq!(offer.packs.len(), 1, "{protocol}");
        assert_eq!(offer.packs[0].id, "core");
        assert_eq!(offer.packs[0].version, release, "protocol {protocol}");
        // A client that knows the pack it was offered gets the registries without data.
        for packet in trace.in_state(State::Configuration) {
            if packet.name_for(trace.version) == "minecraft:registry_data" {
                let data: plank_protocol::packets::configuration::RegistryData =
                    decode_in(trace.version, packet).unwrap();
                assert!(
                    data.entries.iter().all(|entry| entry.data.is_none()),
                    "{protocol} {}",
                    data.registry
                );
            }
        }
    }
    // Both releases play on the same server at once, and each client sees the other.
    let login = |protocol| {
        LoginOptions::for_version(addr, plank_data::GameVersion::V26_4).with_protocol(protocol)
    };
    let (old, new) = runtime().block_on(async {
        let first = tokio::spawn({
            let login = login(778);
            async move {
                TestClient::join_idle_with_login(
                    addr,
                    "SeenOld",
                    1,
                    std::time::Duration::from_secs(30),
                    &login,
                )
                .await
            }
        });
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        let second = TestClient::join_idle_with_login(
            addr,
            "SeenNew",
            1,
            std::time::Duration::from_secs(5),
            &login(779),
        )
        .await;
        (first.await.unwrap(), second)
    });
    let (old, new) = (
        old.expect("the 778 client plays"),
        new.expect("the 779 client plays"),
    );
    let lists = |trace: &plank_testkit::client::JoinTrace, name: &str| {
        trace
            .play_since_name(0, "minecraft:player_info_update")
            .any(|packet| {
                packet
                    .body
                    .windows(name.len())
                    .any(|w| w == name.as_bytes())
            })
    };
    assert!(
        lists(&old, "SeenNew"),
        "the 26.4 client sees the 26.4.1 client"
    );
    assert!(
        lists(&new, "SeenOld"),
        "the 26.4.1 client sees the 26.4 client"
    );
    for (trace, own) in [(&old, 778), (&new, 779)] {
        assert!(trace.own_entity_id().is_some(), "{own} reaches play");
        assert!(trace.chunks >= 1, "{own}");
    }
    server.shutdown();
}

/// The protocols next to the two accepted ones get the usual outdated answers in 26.4 mode.
#[test]
fn the_neighbours_of_the_26_4_protocols_are_refused() {
    let server = start_plank_for_version(Some(256), plank_data::GameVersion::V26_4).unwrap();
    let addr = server.local_addr();
    for (protocol, key) in [
        (777, "multiplayer.disconnect.outdated_client"),
        (780, "multiplayer.disconnect.outdated_server"),
    ] {
        let login =
            LoginOptions::for_version(addr, plank_data::GameVersion::V26_4).with_protocol(protocol);
        let error = runtime()
            .block_on(TestClient::join_with_login(
                addr,
                "Neighbour",
                1,
                KnownPacks::Echo,
                &login,
            ))
            .expect_err("a neighbouring protocol cannot join");
        let kicked = error
            .downcast_ref::<Kicked>()
            .unwrap_or_else(|| panic!("expected a login disconnect, got {error:#}"));
        assert!(
            kicked.reason.starts_with(key),
            "{protocol}: {}",
            kicked.reason
        );
    }
    server.shutdown();
}

/// The status answer gives an accepted client its own protocol back, so its server list shows
/// no mismatch; every other client gets the canonical one, with the release name.
#[test]
fn the_status_answers_each_clients_own_protocol() {
    let server = start_plank_for_version(Some(256), plank_data::GameVersion::V26_4).unwrap();
    let addr = server.local_addr();
    for (client, expected) in [(778, 778), (779, 779), (777, 779), (780, 779)] {
        let login =
            LoginOptions::for_version(addr, plank_data::GameVersion::V26_4).with_protocol(client);
        let status = runtime()
            .block_on(TestClient::status_with(addr, &login))
            .unwrap();
        assert!(status.pong_matches);
        assert_eq!(
            status.json["version"]["protocol"], expected,
            "client {client}"
        );
        assert_eq!(status.json["version"]["name"], "26.4.1");
    }
    server.shutdown();
}

/// A 26.3 server started after a 26.4 one in the same process still serves 26.3, and the
/// 26.4 one keeps serving 26.4: the process-wide version install is first-call-wins and the
/// recipe packet was cached once, so without a per-server version the second server runs
/// with the first one's data and drops a play packet per join.
#[test]
fn a_26_3_server_started_after_a_26_4_one_keeps_its_version() {
    let first = start_plank_for_version(Some(256), plank_data::GameVersion::V26_4).unwrap();
    let second = start_plank_for_version(Some(256), plank_data::GameVersion::V26_3).unwrap();
    let trace_26_3 = runtime()
        .block_on(TestClient::join(second.local_addr(), "Plank263", 1))
        .unwrap();
    assert_eq!(trace_26_3.version, plank_data::GameVersion::V26_3);
    let trace_26_4 = runtime()
        .block_on(TestClient::join_26_4(first.local_addr(), "Plank264", 1))
        .unwrap();
    assert_eq!(trace_26_4.version, plank_data::GameVersion::V26_4);

    // Each session got the recipe property sets of its own version: every item of the 26.3
    // packet exists in 26.3, and the 26.4 packet names at least one item 26.3 lacks.
    let item_ids = |trace: &JoinTrace| -> Vec<u32> {
        let packet = trace
            .in_state(State::Play)
            .find(|p| p.name_for(trace.version) == "minecraft:update_recipes")
            .expect("update_recipes");
        decode_in::<UpdateRecipes>(trace.version, packet)
            .unwrap()
            .property_sets
            .iter()
            .flat_map(|set| set.items.iter().map(|id| u32::try_from(id.0).unwrap()))
            .collect()
    };
    let in_version = |version, id| {
        plank_data::game_data::with_version(version, || {
            plank_data::registry::entry_in_version("minecraft:item", id)
        })
    };
    let ids_26_3 = item_ids(&trace_26_3);
    let ids_26_4 = item_ids(&trace_26_4);
    assert!(!ids_26_3.is_empty() && !ids_26_4.is_empty());
    for id in ids_26_3 {
        assert!(
            in_version(plank_data::GameVersion::V26_3, id),
            "the 26.3 recipe packet names item {id}, which 26.3 lacks"
        );
    }
    assert!(
        ids_26_4
            .into_iter()
            .any(|id| !in_version(plank_data::GameVersion::V26_3, id)),
        "the 26.4 recipe packet names no item 26.3 lacks: it is the 26.3 packet"
    );
    second.shutdown();
    first.shutdown();
}

/// A client of the other version is refused right after the handshake with Paper's login
/// disconnect, not left hanging: 26.3 against a 26.4 server and 26.4 against a 26.3 server.
/// Paper 26.3 sends its configured sentences; Paper 26.4 sends the vanilla translation keys
/// (measured against both reference servers).
#[test]
fn wrong_version_clients_get_the_paper_disconnect() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for (server_version, client_version) in [
        (
            plank_data::GameVersion::V26_4,
            plank_data::GameVersion::V26_3,
        ),
        (
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ),
    ] {
        let server = start_plank_for_version(None, server_version).unwrap();
        let addr = server.local_addr();
        let error = runtime()
            .block_on(TestClient::join_with_login(
                addr,
                "WrongVersion",
                1,
                KnownPacks::Echo,
                &LoginOptions::for_version(addr, client_version),
            ))
            .expect_err("a client of another version cannot join");
        let kicked = error
            .downcast_ref::<Kicked>()
            .unwrap_or_else(|| panic!("expected a login disconnect, got {error:#}"));
        assert_eq!(
            kicked.state,
            State::Login,
            "{client_version} on {server_version}"
        );
        let json: serde_json::Value = serde_json::from_str(
            kicked
                .json
                .as_deref()
                .expect("a login disconnect carries JSON text"),
        )
        .unwrap();
        match server_version {
            plank_data::GameVersion::V26_3 => {
                // A newer client: Paper 26.3's second case.
                let text = "Outdated server! I'm still on 26.3";
                assert_eq!(kicked.reason, text);
                assert_eq!(json, serde_json::json!(text));
            }
            plank_data::GameVersion::V26_4 => {
                // An older client: Paper 26.4's first case.
                assert_eq!(
                    kicked.reason,
                    "multiplayer.disconnect.outdated_client[26.4.1]"
                );
                assert_eq!(json["translate"], "multiplayer.disconnect.outdated_client");
                assert_eq!(json["with"], serde_json::json!(["26.4.1"]));
            }
        }
        server.shutdown();
    }
}

#[test]
fn player_joins_flat_world_and_receives_chunks() {
    let expected_view = vanilla_view_10();
    assert_eq!(expected_view.len(), 473);
    for threshold in [None, Some(256)] {
        let server = start_plank(threshold).unwrap();
        let addr = server.local_addr();
        let trace = runtime().block_on(async {
            let mut session = PlaySession::join(addr, "PlankTester", KnownPacks::Echo)
                .await
                .unwrap();
            // Vanilla's tracking view at view distance 10: the 473 chunks Paper sends too.
            let complete = session
                .pump_until(Duration::from_secs(60), &mut |trace| trace.chunks >= 473)
                .await
                .unwrap();
            assert!(complete, "only {} chunks arrived", session.trace().chunks);
            // Nothing beyond the view follows.
            session.pump_for(Duration::from_millis(500)).await.unwrap();
            let sent: BTreeSet<(i32, i32)> =
                session.chunk_packets().filter_map(chunk_pos).collect();
            assert_eq!(session.trace().chunks, 473, "threshold {threshold:?}");
            assert_eq!(sent, expected_view, "threshold {threshold:?}");

            // While connected, the status shows the player.
            let status = TestClient::status(addr).await.unwrap();
            assert_eq!(status.json["players"]["online"], 1);
            assert_eq!(status.json["players"]["sample"][0]["name"], "PlankTester");
            session.into_trace()
        });

        // Offline UUID, like vanilla and Paper.
        assert_eq!(trace.uuid, Some(plank_types::offline_uuid("PlankTester")));

        // Configuration: every synced registry, tags, then finish.
        let config = packet_names(&trace, State::Configuration);
        assert_eq!(
            config,
            [
                "minecraft:custom_payload",
                "minecraft:update_enabled_features",
                "minecraft:select_known_packs",
                "minecraft:registry_data x32",
                "minecraft:update_tags",
                "minecraft:finish_configuration",
            ],
            "threshold {threshold:?}"
        );
        assert!(
            trace
                .first(State::Configuration, cfg::UPDATE_TAGS)
                .is_some()
        );

        // Play: login first, then the spawn teleport, then chunks.
        let login: Login = decode(trace.first(State::Play, play::LOGIN).unwrap()).unwrap();
        assert_eq!(login.spawn.dimension.as_str(), "minecraft:overworld");
        assert!(login.spawn.is_flat);
        let teleport: PlayerPosition =
            decode(trace.first(State::Play, play::PLAYER_POSITION).unwrap()).unwrap();
        assert_eq!(teleport.teleport_id.0, 1);
        assert!((teleport.y - -60.0).abs() < f64::EPSILON);
        server.shutdown();
    }
}

#[test]
fn client_without_known_packs_gets_full_registry_data() {
    use plank_testkit::trace::registries;

    let server = start_plank(Some(256)).unwrap();
    let trace = runtime()
        .block_on(TestClient::join_with(
            server.local_addr(),
            "Modded",
            9,
            KnownPacks::None,
        ))
        .unwrap();
    server.shutdown();

    let registries = registries(&trace).unwrap();
    assert_eq!(registries.len(), 32);
    for (name, data) in &registries {
        assert!(!data.entries.is_empty(), "{name} is empty");
        assert!(
            data.entries.iter().all(|e| e.data.is_some()),
            "{name} has entries without data"
        );
    }
    assert!(trace.chunks >= 9);
}
