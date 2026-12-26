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

use plank_testkit::client::Session;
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
        } else if let Err(e) = fs::copy(&path, &target) {
            // The tests run at once and share the cache: a temporary file in it can be
            // renamed away between its listing and its copy.
            assert_eq!(
                e.kind(),
                std::io::ErrorKind::NotFound,
                "{}: {e}",
                path.display()
            );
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
    assert!(!output.contains('\x1b'), "{output:?}");
    assert_eq!(sorted(&output), sorted(&folder.log()));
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
        assert!(
            !output.contains('\x1b') && !output.contains("\n> "),
            "{option:?} {term}: {output:?}"
        );
    }
}

/// The question a start may ask before it goes on ends with this.
const ANSWER: &str = "Answer: ";

impl Folder {
    /// A server folder whose world lies in the server folder while `bukkit.yml` names
    /// `worlds`, which is not there.
    fn with_missing_container() -> Self {
        let folder = Self::new();
        let dir = folder.dir.path();
        fs::create_dir(dir.join("world")).unwrap();
        fs::write(dir.join("world/level.dat"), b"the old world").unwrap();
        fs::write(
            dir.join("bukkit.yml"),
            "settings:\n  world-container: worlds\n",
        )
        .unwrap();
        folder
    }

    fn assert_old_world_untouched(&self) {
        let world = self.dir.path().join("world");
        assert_eq!(fs::read(world.join("level.dat")).unwrap(), b"the old world");
        assert_eq!(fs::read_dir(world).unwrap().count(), 1);
    }

    fn assert_nothing_made(&self) {
        assert!(!self.dir.path().join("worlds").exists(), "{}", self.log());
        self.assert_old_world_untouched();
    }
}

/// A started server at a watched terminal, waiting at a question.
fn asked(folder: &Folder) -> (Terminal, Server) {
    let terminal = Terminal::open();
    let server = terminal.spawn(&folder.command());
    terminal.watch();
    terminal.expect(0, ANSWER);
    (terminal, server)
}

#[test]
fn create_at_the_console_makes_a_new_world_beside_the_old_one() {
    let folder = Folder::with_missing_container();
    let (mut terminal, mut server) = asked(&folder);
    let worlds = folder.dir.path().join("worlds");
    let shown = terminal.output();
    let question = format!(
        "Type create to make a new world \"world\" in {}",
        worlds.display()
    );
    assert!(shown.contains(&question), "{shown}");
    let old = folder.dir.path().join("world");
    assert!(shown.contains(&old.display().to_string()), "{shown}");
    assert!(!worlds.exists(), "made before the answer");
    terminal.type_keys("create\r");
    folder.wait_log("Done (");
    assert!(worlds.join("world/level.dat").is_file());
    folder.assert_old_world_untouched();
    terminal.expect(0, "> ");
    terminal.type_keys("stop\r");
    assert!(server.exit().success());

    // The next start is a normal one.
    let (mut terminal, mut server) = started(&folder);
    assert!(!terminal.output().contains(ANSWER), "{}", terminal.output());
    terminal.type_keys("stop\r");
    assert!(server.exit().success());
    folder.assert_old_world_untouched();
}

#[test]
fn any_other_answer_stops_and_makes_nothing() {
    for typed in ["\r", "yes\r", "create it\r", "\x04"] {
        let folder = Folder::with_missing_container();
        let (mut terminal, mut server) = asked(&folder);
        terminal.type_keys(typed);
        assert_eq!(server.exit().code(), Some(1), "{typed:?}");
        folder.assert_nothing_made();
    }
}

#[test]
fn a_line_typed_before_the_question_is_no_answer() {
    let folder = Folder::with_missing_container();
    let mut terminal = Terminal::open();
    terminal.type_keys("create\r");
    let mut server = terminal.spawn(&folder.command());
    terminal.watch();
    terminal.expect(0, ANSWER);
    terminal.type_keys("\r");
    assert_eq!(server.exit().code(), Some(1));
    folder.assert_nothing_made();
}

/// Both lines are pasted at the EULA question: the second answers nothing.
#[test]
fn the_eula_question_comes_first_and_its_paste_does_not_create() {
    let folder = Folder::with_missing_container();
    let eula = folder.dir.path().join("eula.txt");
    for (paste, answer, made) in [
        ("true\rcreate\r", "\r", false),
        ("true\r", "create\r", true),
    ] {
        fs::remove_file(&eula).unwrap();
        let mut terminal = Terminal::open();
        let mut server = terminal.spawn(&folder.command());
        terminal.watch();
        let asked = terminal.expect(0, "EULA=");
        terminal.type_keys(paste);
        terminal.expect(asked, ANSWER);
        terminal.type_keys(answer);
        if made {
            folder.wait_log("Done (");
            terminal.expect(0, "> ");
            terminal.type_keys("stop\r");
            assert!(server.exit().success());
            assert!(folder.dir.path().join("worlds/world/level.dat").is_file());
            folder.assert_old_world_untouched();
        } else {
            assert_eq!(server.exit().code(), Some(1));
            folder.assert_nothing_made();
        }
    }
}

/// Ban lists and a white list that cannot be read: links to a disk that is not there.
fn unreadable_lists() -> Folder {
    let folder = Folder::new();
    let dir = folder.dir.path();
    for name in LISTS {
        std::os::unix::fs::symlink("gone", dir.join(name)).unwrap();
    }
    let properties = dir.join("server.properties");
    let mut text = fs::read_to_string(&properties).unwrap();
    text.push_str("white-list=true\n");
    fs::write(properties, text).unwrap();
    folder
}

const LISTS: [&str; 3] = ["banned-players.json", "banned-ips.json", "whitelist.json"];

fn assert_lists_untouched(folder: &Folder) {
    for name in LISTS {
        let link = fs::read_link(folder.dir.path().join(name));
        assert_eq!(link.expect("still a link"), Path::new("gone"), "{name}");
    }
}

#[test]
fn continue_at_the_console_starts_with_empty_lists_and_never_writes_them() {
    let folder = unreadable_lists();
    let (mut terminal, mut server) = asked(&folder);
    let shown = terminal.output();
    for name in LISTS {
        assert!(shown.contains(name), "{name}: {shown}");
    }
    assert!(
        shown.contains("Type continue to start with an empty list"),
        "{shown}"
    );
    terminal.type_keys("continue\r");
    folder.wait_log("Done (");
    folder.wait_log("do not work in this run");
    folder.wait_log("only operators can join");
    let mut rcon = folder.rcon();
    for command in [
        "ban Alex",
        "pardon Alex",
        "ban-ip 192.0.2.1",
        "pardon-ip 192.0.2.1",
        "whitelist add Alex",
        "whitelist remove Alex",
    ] {
        let answer = rcon.command(command).expect(command);
        assert!(
            answer.contains("nothing was changed"),
            "{command}: {answer}"
        );
    }
    for command in ["banlist", "whitelist list"] {
        let answer = rcon.command(command).expect(command);
        assert!(answer.contains("could not be read"), "{command}: {answer}");
    }
    terminal.type_keys("stop\r");
    assert!(server.exit().success());
    assert_lists_untouched(&folder);
}

#[test]
fn any_other_answer_about_the_lists_stops_and_writes_nothing() {
    for typed in ["\r", "create\r", "\x04"] {
        let folder = unreadable_lists();
        let (mut terminal, mut server) = asked(&folder);
        terminal.type_keys(typed);
        assert_eq!(server.exit().code(), Some(1), "{typed:?}");
        assert!(!folder.dir.path().join("world").exists(), "{typed:?}");
        assert!(!folder.dir.path().join("ops.json").exists(), "{typed:?}");
        assert_lists_untouched(&folder);
    }
}

#[test]
fn a_start_with_nothing_wrong_asks_nothing() {
    let folder = Folder::new();
    let (mut terminal, mut server) = started(&folder);
    let shown = terminal.output();
    for text in [ANSWER, "missing-world", "Type create", "Type continue"] {
        assert!(!shown.contains(text), "{text}: {shown}");
    }
    terminal.type_keys("stop\r");
    assert!(server.exit().success());
}

#[test]
fn a_folder_that_holds_files_is_not_asked_about() {
    let folder = Folder::with_missing_container();
    let world = folder.dir.path().join("worlds/world");
    fs::create_dir_all(world.join("region")).unwrap();
    fs::write(world.join("region/r.0.0.mca"), b"old chunks").unwrap();
    let terminal = Terminal::open();
    let mut server = terminal.spawn(&folder.command());
    terminal.watch();
    assert_eq!(server.exit().code(), Some(1));
    let shown = terminal.output();
    assert!(!shown.contains(ANSWER), "{shown}");
    assert!(
        shown.contains("is not empty and has no level.dat"),
        "{shown}"
    );
    assert_eq!(
        fs::read(world.join("region/r.0.0.mca")).unwrap(),
        b"old chunks"
    );
    assert_eq!(fs::read_dir(&world).unwrap().count(), 1);
    folder.assert_old_world_untouched();
}

#[test]
fn create_then_continue_in_one_start() {
    let folder = Folder::with_missing_container();
    let list = folder.dir.path().join("banned-players.json");
    std::os::unix::fs::symlink("gone", &list).unwrap();
    let (mut terminal, mut server) = asked(&folder);
    let mark = terminal.mark();
    terminal.type_keys("create\r");
    let question = terminal.expect(mark, ANSWER);
    let worlds = folder.dir.path().join("worlds");
    assert!(!worlds.exists(), "made before the last answer");
    assert!(terminal.output().contains("banned players can then join"));
    terminal.type_keys("continue\r");
    terminal.expect(question, "> ");
    folder.wait_log("Done (");
    assert!(worlds.join("world/level.dat").is_file());

    // A login while the ban list is unread gets in, and the log has said so.
    folder.wait_log("do not work in this run");
    let log = folder.log();
    let address = log
        .lines()
        .find_map(|line| line.split("Listening on ").nth(1))
        .expect("address");
    let address: std::net::SocketAddr = address.trim().parse().expect("address");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime
        .block_on(async { Session::join(address, "Alex").await?.disconnect().await })
        .expect("joined");

    terminal.type_keys("stop\r");
    assert!(server.exit().success());
    assert_eq!(fs::read_link(&list).unwrap(), Path::new("gone"));
    folder.assert_old_world_untouched();
}
