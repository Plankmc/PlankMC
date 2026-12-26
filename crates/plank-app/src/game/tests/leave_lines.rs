//! The "lost connection" line of a player: the reason of the kick, of the failed connection
//! or of the stop, as Paper shows it.

use std::io::Write;

use plank_protocol::packets::play::{Chat, ChatCommand, LastSeenUpdate};
use plank_protocol::types::BoundedString;
use tracing_subscriber::fmt::MakeWriter;

use super::*;

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl MakeWriter<'_> for Logs {
    type Writer = Logs;

    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

/// The "lost connection" lines `body` logs on a server with the players Alpha and Bravo.
fn leave_lines(body: impl FnOnce(&mut ServerState)) -> Vec<String> {
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .without_time()
        .with_level(false)
        .with_target(false)
        .finish();
    super::with_subscriber(subscriber, || {
        let (mut state, storage, rx) = state(2);
        for (connection, name) in [(1, "Alpha"), (2, "Bravo")] {
            join(&mut state, &storage, &rx, connection, name);
        }
        body(&mut state);
    });
    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    text.lines()
        .map(str::trim)
        .filter(|line| line.contains(" lost connection: "))
        .map(str::to_owned)
        .collect()
}

fn leave(state: &mut ServerState, connection: ConnectionId) {
    state.handle(Inbound::Leave { connection }, Instant::now());
}

#[test]
fn a_kick_names_its_reason_and_it_stays_on_one_line() {
    let lines = leave_lines(|state| {
        state.handle(
            Inbound::Kick {
                connection: 2,
                reason: TextComponent::text("go\naway"),
            },
            Instant::now(),
        );
        // What ends the connection afterwards does not replace the kick's reason.
        state.handle(
            Inbound::Lost {
                connection: 2,
                reason: "Timed out".to_owned(),
            },
            Instant::now(),
        );
    });
    assert_eq!(lines, ["Bravo lost connection: go away"]);
}

#[test]
fn the_kick_command_reason_is_the_leave_reason() {
    let lines = leave_lines(|state| {
        state.handle(
            Inbound::Console {
                line: "kick Bravo".to_owned(),
            },
            Instant::now(),
        );
        leave(state, 2);
    });
    assert_eq!(lines, ["Bravo lost connection: Kicked by an operator"]);
}

#[test]
fn a_failed_connection_names_its_failure() {
    let lines = leave_lines(|state| {
        state.handle(
            Inbound::Lost {
                connection: 1,
                reason: "Timed out".to_owned(),
            },
            Instant::now(),
        );
        leave(state, 2);
    });
    assert_eq!(
        lines,
        [
            "Alpha lost connection: Timed out",
            "Bravo lost connection: Disconnected",
        ]
    );
}

#[test]
fn a_server_stop_names_every_player() {
    let lines = leave_lines(ServerState::shutdown);
    assert_eq!(
        lines,
        [
            "Alpha lost connection: Server closed",
            "Bravo lost connection: Server closed",
        ]
    );
}

/// A name the network does not check (offline mode without a proxy), chat and a command with
/// characters that pass the chat checks: none of them reaches any log line, at any level.
#[test]
fn no_line_of_the_log_holds_a_raw_character_from_a_player() {
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .without_time()
        .finish();
    super::with_subscriber(subscriber, || {
        let (mut state, storage, rx) = state(2);
        let name = "Ev\nil\u{1b}[31m";
        // Three short visits, so that the join loop warning names the player too.
        for _ in 0..3 {
            join(&mut state, &storage, &rx, 1, name);
            let chat = play::Serverbound::Chat(Chat {
                message: BoundedString("one\u{2028}two\u{202e}three".to_owned()),
                timestamp: 1,
                salt: 7,
                signature: None,
                last_seen: LastSeenUpdate::default(),
            });
            let command = play::Serverbound::ChatCommand(ChatCommand {
                command: BoundedString("me four\u{85}five\u{200f}".to_owned()),
            });
            for packet in [chat, command] {
                state.handle(
                    Inbound::Packet {
                        connection: 1,
                        packet,
                    },
                    Instant::now(),
                );
            }
            leave(&mut state, 1);
        }
    });
    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    for expected in [
        "logged in with entity id",
        "issued server command: /me four five",
        "<Ev il [31m> one two three",
        "lost connection: Disconnected",
        "join loop",
    ] {
        assert!(text.contains(expected), "no {expected:?} in\n{text:?}");
    }
    let raw: Vec<&str> = text
        .split('\n')
        .filter(|line| {
            line.contains(['\u{1b}', '\u{85}', '\u{200f}', '\u{2028}', '\u{202e}'])
                || line.ends_with("Ev")
        })
        .collect();
    assert!(raw.is_empty(), "{raw:?}");
}
