//! Join messages, the tab list and chat between two clients on an in-process Plank (M4 W1-C).
//! No Docker needed.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use plank_protocol::ids_26_3::play::{clientbound as cb, serverbound as sb};
use plank_protocol::packets::play::{
    Chat, LastSeenUpdate, PlayerChat, PlayerInfoRemove, PlayerInfoUpdate, SystemChat,
};
use plank_protocol::types::BoundedString;
use plank_protocol::{Encode, State};
use plank_testkit::client::{Captured, JoinTrace, Session, decode};
use plank_testkit::harness::start_plank;
use plank_types::text::{ClickEvent, HoverEvent, NamedColor, TextColor};
use plank_types::{Identifier, TextComponent, offline_uuid};

const WAIT: Duration = Duration::from_secs(30);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// The chat and tab list packets of a trace, in order.
fn social(trace: &JoinTrace) -> Vec<&Captured> {
    trace
        .in_state(State::Play)
        .filter(|p| {
            [
                cb::SYSTEM_CHAT,
                cb::PLAYER_INFO_UPDATE,
                cb::PLAYER_INFO_REMOVE,
                cb::PLAYER_CHAT,
            ]
            .contains(&p.id)
        })
        .collect()
}

fn count(trace: &JoinTrace, id: i32) -> usize {
    trace.in_state(State::Play).filter(|p| p.id == id).count()
}

/// The yellow join or quit message of `name`, as Paper sends it.
fn message(key: &str, name: &str) -> TextComponent {
    let display = TextComponent::text(name)
        .insertion(name)
        .click(ClickEvent::SuggestCommand(format!("/tell {name} ")))
        .hover(HoverEvent::ShowEntity {
            entity_type: Identifier::minecraft("player").unwrap(),
            uuid: offline_uuid(name),
            name: Some(Box::new(TextComponent::text(name))),
        });
    TextComponent::translatable(key, vec![display]).color(TextColor::Named(NamedColor::Yellow))
}

fn chat_body(text: &str) -> Vec<u8> {
    let mut body = Vec::new();
    Chat {
        message: BoundedString(text.to_owned()),
        timestamp: 0,
        salt: 0,
        signature: None,
        last_seen: LastSeenUpdate {
            checksum: 1,
            ..LastSeenUpdate::default()
        },
    }
    .encode(&mut body)
    .unwrap();
    body
}

#[test]
fn two_players_see_each_other_join_chat_and_quit() {
    let server = start_plank(None).unwrap();
    let addr = server.local_addr();
    runtime().block_on(async {
        let mut alpha = Session::join(addr, "Alpha").await.unwrap();
        assert!(
            alpha
                .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_INFO_UPDATE) >= 1)
                .await
                .unwrap()
        );
        let alpha_before = social(alpha.trace()).len();

        // Bravo: its own join message, its own entry, then Alpha's entry.
        let mut bravo = Session::join(addr, "Bravo").await.unwrap();
        assert!(
            bravo
                .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_INFO_UPDATE) >= 2)
                .await
                .unwrap()
        );
        let view = social(bravo.trace());
        let ids: Vec<i32> = view.iter().map(|p| p.id).collect();
        assert_eq!(
            ids,
            [
                cb::SYSTEM_CHAT,
                cb::PLAYER_INFO_UPDATE,
                cb::PLAYER_INFO_UPDATE
            ]
        );
        let own: PlayerInfoUpdate = decode(view[1]).unwrap();
        assert_eq!(own.entries[0].profile.name, "Bravo");
        let others: PlayerInfoUpdate = decode(view[2]).unwrap();
        assert_eq!(others.entries[0].profile.name, "Alpha");

        // Alpha: Bravo's join message, then Bravo's entry.
        assert!(
            alpha
                .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_INFO_UPDATE) >= 2)
                .await
                .unwrap()
        );
        let view = social(alpha.trace());
        let new = &view[alpha_before..];
        assert_eq!(new.len(), 2);
        let joined: SystemChat = decode(new[0]).unwrap();
        assert_eq!(
            joined.content,
            message("multiplayer.player.joined", "Bravo")
        );
        assert!(!joined.overlay);
        let entry: PlayerInfoUpdate = decode(new[1]).unwrap();
        assert_eq!(entry.actions, 0xFF);
        assert_eq!(entry.entries[0].profile.id, offline_uuid("Bravo"));

        // Bravo chats: both receive an unsigned player_chat named plainly "Bravo".
        bravo.send_raw(sb::CHAT, &chat_body("hello")).await.unwrap();
        for session in [&mut bravo, &mut alpha] {
            assert!(
                session
                    .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_CHAT) >= 1)
                    .await
                    .unwrap()
            );
            let packet = session.trace().first(State::Play, cb::PLAYER_CHAT).unwrap();
            let chat: PlayerChat = decode(packet).unwrap();
            assert_eq!(chat.global_index.0, 0);
            assert_eq!(chat.sender, offline_uuid("Bravo"));
            assert_eq!(chat.signature, None);
            assert_eq!(chat.body.content, "hello");
            assert_eq!(chat.chat_type.chat_type, 0);
            assert_eq!(chat.chat_type.name, TextComponent::text("Bravo"));
        }

        // Bravo quits: Alpha gets the tab list removal, then the left message.
        let before = social(alpha.trace()).len();
        bravo.disconnect().await.unwrap();
        assert!(
            alpha
                .pump_until(WAIT, &mut |t| count(t, cb::SYSTEM_CHAT) >= 3)
                .await
                .unwrap()
        );
        let view = social(alpha.trace());
        let tail = &view[before..];
        let ids: Vec<i32> = tail.iter().map(|p| p.id).collect();
        assert_eq!(ids, [cb::PLAYER_INFO_REMOVE, cb::SYSTEM_CHAT]);
        let removal: PlayerInfoRemove = decode(tail[0]).unwrap();
        assert_eq!(removal.profile_ids, [offline_uuid("Bravo")]);
        let left: SystemChat = decode(tail[1]).unwrap();
        assert_eq!(left.content, message("multiplayer.player.left", "Bravo"));
    });
    server.shutdown();
}
