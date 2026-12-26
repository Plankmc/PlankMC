//! The "lost connection" line of a player: the reason of the kick, of the failed connection
//! or of the stop, as Paper shows it.

use std::io::Write;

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
