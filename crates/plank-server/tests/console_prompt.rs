//! The real `plank` binary at a pseudo terminal: the prompt, the log above it, the ways a
//! server ends while something is typed, and the output without a terminal.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)] // test setup fails loudly

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use plank_testkit::rcon::{Rcon, RconTarget};
use rustix::process::{Pid, Signal, kill_process};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Winsize, tcgetattr, tcsetwinsize};

const BIN: &str = env!("CARGO_BIN_EXE_plank");
const PASSWORD: &str = "console";
/// Ends the line of the prompt and the marking of pasted text.
const RESET: &str = "\r\x1b[K\x1b[?2004l";

fn copy_cache(source: &Path, dest: &Path) {
    if !source.is_dir() {
        return;
    }
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = dest.join(entry.file_name());
        if path.is_dir() {
            copy_cache(&path, &target);
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}

struct Folder {
    dir: tempfile::TempDir,
    rcon: u16,
}

impl Folder {
    fn new() -> Self {
        plank_mojang::testing::install_registries().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let rcon = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        fs::write(
            dir.path().join("server.properties"),
            format!(
                "server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\n\
                 level-type=minecraft:flat\nlevel-name=world\nview-distance=2\n\
                 simulation-distance=2\nenable-rcon=true\nrcon.port={rcon}\n\
                 rcon.password={PASSWORD}\n"
            ),
        )
        .unwrap();
        fs::write(dir.path().join("eula.txt"), "eula=true\n").unwrap();
        let _ = plank_mojang::testing::assets();
        copy_cache(
            &plank_mojang::testing::cache_dir(),
            &dir.path().join("cache"),
        );
        Self { dir, rcon }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(BIN);
        command
            .env_remove("EULA")
            .env_remove("PLANK_LOG")
            .env("TERM", "xterm")
            .arg("--dir")
            .arg(self.dir.path())
            .args(["--port", "0"]);
        command
    }

    fn log_path(&self) -> PathBuf {
        self.dir.path().join("logs").join("latest.log")
    }

    fn log(&self) -> String {
        fs::read_to_string(self.log_path()).unwrap_or_default()
    }

    fn wait_log(&self, text: &str) {
        wait(&format!("{text:?} in the log"), || {
            self.log().contains(text)
        });
    }

    fn rcon(&self) -> Rcon {
        let addr = format!("127.0.0.1:{}", self.rcon).parse().unwrap();
        RconTarget::new(addr, PASSWORD)
            .wait_ready(Duration::from_secs(120))
            .expect("rcon")
    }
}

fn assert_order(log: &str, first: &str, then: &str) {
    let at = |text| {
        log.find(text)
            .unwrap_or_else(|| panic!("no {text:?} in {log}"))
    };
    assert!(at(first) < at(then), "{log}");
}

fn without_colours(text: &str) -> String {
    let mut parts = text.split("\x1b[");
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        plain.push_str(part.split_once('m').map_or(part, |(_, rest)| rest));
    }
    plain
}

/// Waits for `done`; the limit fails and names the step.
fn wait(step: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !done() {
        assert!(Instant::now() < deadline, "waiting for {step}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The server process; killed if a test fails.
struct Server(Child);

impl Server {
    fn exit(&mut self) -> ExitStatus {
        let mut status = None;
        wait("the server to exit", || {
            status = self.0.try_wait().unwrap();
            status.is_some()
        });
        status.unwrap()
    }

    fn pid(&self) -> Pid {
        Pid::from_child(&self.0)
    }

    fn signal(&self, signal: Signal) {
        kill_process(self.pid(), signal).expect("signal");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Terminal {
    master: File,
    slave: File,
    screen: Arc<Mutex<Vec<u8>>>,
    before: String,
}

impl Terminal {
    fn open() -> Self {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("pty");
        grantpt(&master).expect("grant");
        unlockpt(&master).expect("unlock");
        let name = ptsname(&master, Vec::new()).expect("name");
        let slave = File::options()
            .read(true)
            .write(true)
            .open(name.to_str().expect("path"))
            .expect("slave");
        // Wide enough that no line of these tests wraps.
        let size = Winsize {
            ws_row: 50,
            ws_col: 250,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        tcsetwinsize(&slave, size).expect("size");
        let before = format!("{:?}", tcgetattr(&slave).expect("settings"));
        Self {
            master: File::from(master),
            slave,
            screen: Arc::default(),
            before,
        }
    }

    /// Starts the command with this terminal as its stdin, stdout, stderr and controlling
    /// terminal, so that the signal keys reach it. `setsid` replaces itself with the command.
    fn spawn(&self, command: &Command) -> Server {
        let mut session = Command::new("setsid");
        session
            .arg("--ctty")
            .arg(command.get_program())
            .args(command.get_args());
        for (name, value) in command.get_envs() {
            match value {
                Some(value) => session.env(name, value),
                None => session.env_remove(name),
            };
        }
        let stdio = || Stdio::from(self.slave.try_clone().expect("copy"));
        Server(
            session
                .stdin(stdio())
                .stdout(stdio())
                .stderr(stdio())
                .spawn()
                .expect("spawn"),
        )
    }

    /// Reads the terminal from now on; until then the server's output stays in it.
    fn watch(&self) {
        let mut master = self.master.try_clone().expect("copy");
        let screen = Arc::clone(&self.screen);
        std::thread::spawn(move || {
            let mut bytes = [0; 4096];
            while let Ok(n @ 1..) = master.read(&mut bytes) {
                screen
                    .lock()
                    .expect("screen")
                    .extend_from_slice(&bytes[..n]);
            }
        });
    }

    fn output(&self) -> String {
        String::from_utf8_lossy(&self.screen.lock().expect("screen")).into_owned()
    }

    fn mark(&self) -> usize {
        self.output().len()
    }

    /// Waits for `text` in the output after `from` and returns where it ends.
    fn expect(&self, from: usize, text: &str) -> usize {
        let mut end = None;
        wait(&format!("{text:?} on the terminal"), || {
            let output = self.output();
            end = output
                .get(from..)
                .and_then(|new| new.find(text))
                .map(|at| from + at + text.len());
            end.is_some()
        });
        end.unwrap()
    }

    fn type_keys(&mut self, keys: &str) {
        self.type_bytes(keys.as_bytes());
    }

    fn type_bytes(&mut self, keys: &[u8]) {
        self.master.write_all(keys).expect("typed");
    }

    fn settings(&self) -> String {
        format!("{:?}", tcgetattr(&self.slave).expect("settings"))
    }

    fn assert_restored(&self) {
        assert_eq!(self.settings(), self.before, "the terminal's settings");
        self.expect(0, RESET);
    }
}

/// A started server at a watched terminal, waiting at its prompt.
fn started(folder: &Folder) -> (Terminal, Server) {
    let terminal = Terminal::open();
    let server = terminal.spawn(&folder.command());
    terminal.watch();
    let done = terminal.expect(0, "Done (");
    terminal.expect(done, "> ");
    (terminal, server)
}

#[test]
fn the_log_goes_above_the_typed_text_and_the_keys_edit_it() {
    let folder = Folder::new();
    let (mut terminal, mut server) = started(&folder);
    let mut rcon = folder.rcon();

    let mark = terminal.mark();
    terminal.type_keys("say par");
    terminal.expect(mark, "say par");
    let mark = terminal.mark();
    rcon.command("say between").expect("say");
    let shown = terminal.expect(mark, "between");
    terminal.expect(shown, "> say par");
    terminal.type_keys("tial\r");
    folder.wait_log("[Server] partial");

    // Up: the command before. Left and Backspace edit it.
    terminal.type_keys("\x1b[A\x1b[D\x7f\r");
    folder.wait_log("[Server] partil");

    // A pasted block is one entry, and each of its lines a command.
    terminal.type_keys("\x1b[200~say first\nsay second\x1b[201~\r");
    folder.wait_log("[Server] second");
    assert!(folder.log().contains("[Server] first"));

    terminal.type_keys("stop\r");
    assert!(server.exit().success());
    terminal.assert_restored();
    terminal.expect(0, "Goodbye");
    let log = folder.log();
    assert!(!log.contains('\x1b') && !log.contains("\n> "), "{log}");
}

#[test]
fn ctrl_c_with_text_typed_saves_and_restores() {
    let folder = Folder::new();
    let (mut terminal, mut server) = started(&folder);
    let mark = terminal.mark();
    terminal.type_keys("say half");
    terminal.expect(mark, "say half");
    terminal.type_keys("\x03");
    assert!(server.exit().success());
    let log = folder.log();
    assert!(log.contains("Stopping the server (interrupt)"), "{log}");
    assert!(log.contains("Goodbye") && !log.contains("[Server] half"));
    terminal.assert_restored();
}

#[test]
fn a_signal_with_text_typed_saves_and_restores() {
    for (signal, reason) in [
        (Signal::INT, "interrupt"),
        (Signal::TERM, "terminate"),
        (Signal::HUP, "hangup"),
    ] {
        let folder = Folder::new();
        let (mut terminal, mut server) = started(&folder);
        let mark = terminal.mark();
        terminal.type_keys("say half");
        terminal.expect(mark, "say half");
        server.signal(signal);
        assert!(server.exit().success(), "{reason}");
        let log = folder.log();
        assert!(
            log.contains(&format!("Stopping the server ({reason})")),
            "{log}"
        );
        terminal.expect(0, "Goodbye");
        terminal.assert_restored();
    }
}

/// Without a prompt the end of the input only ends the reader; so here.
#[test]
fn end_of_input_leaves_the_server_running() {
    let folder = Folder::new();
    let (mut terminal, mut server) = started(&folder);
    terminal.type_keys("\x04");
    wait("the terminal as before", || {
        terminal.settings() == terminal.before
    });
    let mut rcon = folder.rcon();
    rcon.command("say still here").expect("say");
    terminal.expect(0, "still here");
    assert!(server.0.try_wait().unwrap().is_none());
    let _ = rcon.command("stop");
    assert!(server.exit().success());
    terminal.assert_restored();
}

#[test]
fn a_stop_from_elsewhere_drops_the_typed_line() {
    let folder = Folder::new();
    let (mut terminal, mut server) = started(&folder);
    let mark = terminal.mark();
    terminal.type_keys("say half");
    terminal.expect(mark, "say half");
    let _ = folder.rcon().command("stop");
    assert!(server.exit().success());
    terminal.expect(0, "Goodbye");
    terminal.assert_restored();
    assert!(!folder.log().contains("[Server] half"));
}

/// A shell with job control, which puts its own settings back when its job stops.
#[test]
fn ctrl_z_and_fg_give_the_prompt_again() {
    let folder = Folder::new();
    let server = folder.command();
    let mut shell = Command::new("bash");
    shell
        .args([
            "-c",
            "own=$(stty -g); set -m; \"$@\"; stty \"$own\"; echo suspended; read -r _; fg",
            "bash",
        ])
        .arg(server.get_program())
        .args(server.get_args())
        .env_remove("EULA")
        .env_remove("PLANK_LOG")
        .env("TERM", "xterm");
    let mut terminal = Terminal::open();
    let mut shell = terminal.spawn(&shell);
    terminal.watch();
    let done = terminal.expect(0, "Done (");
    terminal.expect(done, "> ");
    terminal.type_keys("say af");
    terminal.expect(done, "say af");
    let mark = terminal.mark();
    terminal.type_keys("\x1a");
    terminal.expect(mark, "suspended");
    assert_eq!(terminal.settings(), terminal.before, "while suspended");
    let mark = terminal.mark();
    terminal.type_keys("\n");
    terminal.expect(mark, "> say af");
    wait("the editing mode", || {
        terminal.settings() != terminal.before
    });
    terminal.type_keys("ter\r");
    folder.wait_log("[Server] after");
    terminal.type_keys("stop\r");
    assert!(shell.exit().success());
    terminal.assert_restored();
}

#[test]
fn lines_typed_while_starting_run_first() {
    let folder = Folder::new();
    let mut terminal = Terminal::open();
    terminal.type_keys("say early\rsay second\r");
    let mut server = terminal.spawn(&folder.command());
    terminal.watch();
    folder.wait_log("[Server] second");
    assert_order(&folder.log(), "[Server] early", "[Server] second");
    terminal.type_keys("stop\r");
    assert!(server.exit().success());
    terminal.assert_restored();
}

/// What one write brings is read at once; every line of it runs.
#[test]
fn lines_that_arrive_in_one_write_all_run_in_order() {
    let folder = Folder::new();
    let (mut terminal, mut server) = started(&folder);
    terminal.type_keys("say one\rsay two\rsay three\r");
    folder.wait_log("[Server] three");
    let log = folder.log();
    assert_order(&log, "[Server] one", "[Server] two");
    assert_order(&log, "[Server] two", "[Server] three");
    terminal.type_keys("stop\r");
    assert!(server.exit().success());
}

/// The rest of a line with a byte that is not UTF-8 is no command of its own.
#[test]
fn no_part_of_a_line_that_is_not_utf8_runs() {
    let folder = Folder::new();
    let (mut terminal, mut server) = started(&folder);
    terminal.type_bytes(b"say head \xff");
    folder.wait_log("not UTF-8");
    terminal.type_keys("say tail\r");
    terminal.type_keys("say next\r");
    folder.wait_log("[Server] next");
    let log = folder.log();
    assert!(!log.contains("[Server] tail"), "{log}");
    terminal.type_keys("stop\r");
    assert!(server.exit().success());
}

/// Nobody reads the terminal: the game still answers, and the server still ends.
#[test]
fn a_blocked_terminal_holds_neither_the_game_nor_the_stop() {
    let folder = Folder::new();
    let terminal = Terminal::open();
    let mut server = terminal.spawn(&folder.command());
    folder.wait_log("Done (");
    let mut rcon = folder.rcon();
    let long = "x".repeat(200);
    // Far more than a pseudo terminal holds.
    for n in 0..1000 {
        rcon.command(&format!("say {n} {long}")).expect("say");
    }
    folder.wait_log("[Rcon] 999 ");
    let _ = rcon.command("stop");
    assert!(server.exit().success());
    assert!(folder.log().contains("Goodbye"));
    assert_eq!(terminal.settings(), terminal.before);
}

/// Without a terminal stdout is the log, byte for byte. Two threads that log at once may reach
/// the two outputs in either order, so the lines are compared sorted.
#[test]
fn piped_output_is_the_log_and_nothing_else() {
    let folder = Folder::new();
    let mut server = Server(
        folder
            .command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn"),
    );
    let mut stdout = server.0.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).unwrap();
        bytes
    });
    folder.wait_log("Done (");
    let mut stdin = server.0.stdin.take().unwrap();
    stdin.write_all(b"say piped\nstop\n").unwrap();
    assert!(server.exit().success());
    let output = String::from_utf8(reader.join().unwrap()).unwrap();
    let sorted = |text: &str| {
        let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
        lines.sort();
        lines
    };
    // The file has no colours; stdout keeps those of field names.
    assert_eq!(sorted(&without_colours(&output)), sorted(&folder.log()));
    assert!(output.contains("[Server] piped"));
}

#[test]
fn nojline_and_a_dumb_terminal_have_no_prompt() {
    for (option, term) in [(Some("--nojline"), "xterm"), (None, "dumb")] {
        let folder = Folder::new();
        let mut terminal = Terminal::open();
        let mut command = folder.command();
        command.args(option).env("TERM", term);
        let mut server = terminal.spawn(&command);
        terminal.watch();
        terminal.expect(0, "Done (");
        terminal.type_keys("stop\r");
        assert!(server.exit().success());
        let output = terminal.expect(0, "Goodbye");
        let output = &terminal.output()[..output];
        // The log's own colouring of field names is there without a terminal too.
        assert!(
            !output.contains("\x1b[?2004")
                && !output.contains("\x1b[K")
                && !output.contains("\n> "),
            "{option:?} {term}: {output:?}"
        );
    }
}
