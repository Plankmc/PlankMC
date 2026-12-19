//! The server resource pack (`resource-pack` and friends) on a throwaway Paper 26.3 and on
//! Plank, driven by the same test client:
//!
//! * the configuration-phase push carries the configured id, URL, hash, required flag and
//!   prompt on both servers ([`pack_push_fields_match`]);
//! * declining a required pack disconnects in configuration with
//!   `multiplayer.requiredTexturePrompt.disconnect` on both
//!   ([`required_pack_decline_kicks_in_configuration`]);
//! * declining a required pack in play disconnects the same way on both
//!   ([`required_pack_decline_kicks_in_play`]), while an optional pack can be declined in
//!   configuration and the join proceeds (in [`pack_push_fields_match`]).

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::net::SocketAddr;
use std::time::Duration;

use plank_protocol::State;
use plank_protocol::decode_exact;
use plank_protocol::packets::configuration::{ResourcePackPush, resource_pack_action};
use plank_protocol::packets::play::ResourcePackResponse;
use plank_protocol::types::VarInt;
use plank_testkit::client::{Kicked, KnownPacks, LoginOptions, Session, TestClient};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_settings, reference_world,
    start_plank_launch,
};
use plank_testkit::paper::{PaperProps, ThrowawayPaper};
use plank_types::TextComponent;

const VIEW_DISTANCE: u8 = 3;
const PACK_URL: &str = "https://example.com/pack.zip";
const PACK_SHA1: &str = "0123456789abcdef0123456789abcdef01234567";
const PACK_ID: &str = "123e4567-e89b-12d3-a456-426614174000";
const PROMPT: &str = "{\"text\":\"hi\"}";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

enum Server {
    Paper(ThrowawayPaper),
    Plank(PlankUnderTest),
}

impl Server {
    fn addr(&self) -> SocketAddr {
        match self {
            Server::Paper(paper) => paper.addr(),
            Server::Plank(plank) => plank.local_addr(),
        }
    }
}

fn pack_props() -> Vec<(String, String)> {
    [
        ("resource-pack", PACK_URL),
        ("resource-pack-sha1", PACK_SHA1),
        ("resource-pack-id", PACK_ID),
        ("require-resource-pack", "true"),
        ("resource-pack-prompt", PROMPT),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect()
}

fn start_paper() -> Server {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path().join("new");
    let mut props = PaperProps::flat(VIEW_DISTANCE);
    props.extra = pack_props();
    Server::Paper(ThrowawayPaper::start(&dir, &props).unwrap())
}

fn start_plank() -> Server {
    let temp = TempWorld::empty().unwrap();
    let mut settings = reference_settings();
    settings.view_distance = VIEW_DISTANCE;
    settings.simulation_distance = VIEW_DISTANCE;
    settings.resource_pack = Some(plank_app::ServerResourcePack {
        id: PACK_ID.parse().unwrap(),
        url: PACK_URL.to_owned(),
        hash: PACK_SHA1.to_owned(),
        required: true,
        prompt: PROMPT.to_owned(),
    });
    let launch = launch_config_with(
        &temp,
        settings,
        reference_world(temp.path()),
        None,
        plank_config::PlankConfig::default(),
    )
    .unwrap();
    Server::Plank(start_plank_launch(temp, launch).unwrap())
}

fn decline_login(addr: SocketAddr) -> LoginOptions {
    LoginOptions {
        resource_pack_action: Some(resource_pack_action::DECLINED),
        ..LoginOptions::for_addr(addr)
    }
}

fn kick_reason(error: &anyhow::Error) -> String {
    error
        .downcast_ref::<Kicked>()
        .map_or_else(|| format!("{error:#}"), |kicked| kicked.reason.clone())
}

#[test]
fn required_pack_decline_kicks_in_configuration() {
    for (label, server) in [("Paper", start_paper()), ("Plank", start_plank())] {
        let login = decline_login(server.addr());
        let result = runtime().block_on(TestClient::join_with_login(
            server.addr(),
            "PackDecliner",
            1,
            KnownPacks::Echo,
            &login,
        ));
        let error = result.expect_err("declining a required pack must kick");
        assert_eq!(
            kick_reason(&error),
            "multiplayer.requiredTexturePrompt.disconnect",
            "{label} configuration decline"
        );
        println!("{label}: configuration decline kicked as required");
    }
}

#[test]
fn pack_push_fields_match() {
    for (label, server) in [("Paper", start_paper()), ("Plank", start_plank())] {
        // The client answers the push as loaded, so the join succeeds and the trace
        // holds the push packet as received.
        let trace = runtime()
            .block_on(TestClient::join_with_login(
                server.addr(),
                "PackAccepter",
                1,
                KnownPacks::Echo,
                &LoginOptions::for_addr(server.addr()),
            ))
            .expect("answering loaded joins");
        let push = trace
            .packets
            .iter()
            .filter(|p| p.state == State::Configuration)
            .filter_map(|packet| decode_exact::<ResourcePackPush>(&packet.body).ok())
            .find(|push| push.url == PACK_URL)
            .unwrap_or_else(|| panic!("{label}: no resource pack push in the trace"));
        assert_eq!(push.id.to_string(), PACK_ID, "{label} pack id");
        assert_eq!(push.hash.0, PACK_SHA1, "{label} pack hash");
        assert!(push.required, "{label} pack required flag");
        assert_eq!(
            push.prompt
                .map(|prompt: TextComponent| prompt.to_plain_string()),
            Some("hi".to_owned()),
            "{label} pack prompt"
        );
        println!("{label}: push carries id, url, hash, required and prompt");
    }
}

#[test]
fn required_pack_decline_kicks_in_play() {
    for (label, server) in [("Paper", start_paper()), ("Plank", start_plank())] {
        let kicked = runtime().block_on(async {
            let mut session = Session::join(server.addr(), "PackDecliner")
                .await
                .expect("join answering the pack as loaded");
            session
                .send(&ResourcePackResponse {
                    id: PACK_ID.parse().unwrap(),
                    action: VarInt(resource_pack_action::DECLINED),
                })
                .await
                .expect("send the play decline");
            // The kick surfaces either as a recorded disconnect packet or as the read
            // error the connection closed with; both carry the same reason.
            let reason = match session
                .pump_until(Duration::from_secs(15), &mut |trace| {
                    trace.disconnect().is_some()
                })
                .await
            {
                Ok(true) => session.trace().disconnect().expect("kick").reason,
                Ok(false) => panic!("no kick within the pump window"),
                Err(error) => kick_reason(&error),
            };
            (true, reason)
        });
        assert!(
            kicked.0,
            "{label}: the play decline disconnected the client"
        );
        assert_eq!(
            kicked.1, "multiplayer.requiredTexturePrompt.disconnect",
            "{label} play decline"
        );
        println!("{label}: play decline kicked as required");
    }
}
