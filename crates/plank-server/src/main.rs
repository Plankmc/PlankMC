//! The `plank` executable.

mod closing_window;

use std::ffi::OsString;
use std::io::{BufRead, IsTerminal, Write};
use std::net::SocketAddr;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::builder::StyledStr;
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{CommandFactory, Parser};
use closing_window::{Closing, in_service_session};
use plank_app::{ConsoleInput, start_lines};
use plank_server::console::{self, Typed};
use plank_server::start_questions::{self, MissingWorldFlag};
use plank_server::world_copy::{self, PromptAnswer, StdinPrompt, WorldCopyFlag, WorldCopyPrompt};
use plank_server::{LaunchConfig, eula, launch_cancellable, logging, version_from_world};
use tracing::{error, info};

/// Plank: a Minecraft: Java Edition server written in Rust.
#[derive(Debug, Parser)]
#[command(version = start_lines::version(), display_name = "Plank", about)]
struct Args {
    /// Server directory (holds server.properties, logs/ and worlds).
    #[arg(long, default_value = ".")]
    dir: PathBuf,
    /// World container: the folder level-name is relative to (Paper: --world-dir,
    /// --universe, --world-container or -W). Defaults to the server directory.
    #[arg(
        long = "world-dir",
        visible_aliases = ["universe", "world-container"],
        short = 'W',
        value_name = "DIR"
    )]
    world_dir: Option<PathBuf>,
    /// World name, overriding level-name (Paper: --world, --level-name or -w).
    #[arg(
        long = "world",
        visible_alias = "level-name",
        short = 'w',
        value_name = "NAME"
    )]
    world: Option<String>,
    /// Override `server-port` (Paper: --port, --server-port or -p).
    #[arg(long, short = 'p', visible_alias = "server-port")]
    port: Option<u16>,
    /// Override `[world] game-version` from `plank.toml` (26.3, 26.4 or 26.4.1). Without
    /// either, a world saved by 26.4 or 26.4.1 starts as 26.4.1, anything else as 26.3.
    #[arg(long, value_name = "26.3|26.4|26.4.1")]
    game_version: Option<plank_data::GameVersion>,
    /// What to do when the world needs a copy before it can run (v1.0: it uses data packs):
    /// `yes` copies it and starts on the copy, `no` stops. Overrides `plank.toml`; without it
    /// the console asks, and a non-interactive start acts as `no`.
    #[arg(long, value_name = "yes|no")]
    world_copy: Option<WorldCopyFlag>,
    /// What to do when the folder chosen for the worlds is not there, or has no world while
    /// another folder does: `create` makes a new world there, `stop` stops. Without it the
    /// console asks, and a start without a console stops.
    #[arg(long, value_name = "create|stop")]
    missing_world: Option<MissingWorldFlag>,
    /// Accept (`true`) or refuse (`false`) the Minecraft EULA for this start; `true` is
    /// written to `eula.txt`. Overrides the environment variable `EULA`; without either, an
    /// interactive console asks.
    #[arg(long, value_name = "true|false", value_parser = parse_eula)]
    eula: Option<bool>,
    /// No input line at a terminal: plain lines, as without one (Paper: --nojline).
    #[arg(long)]
    nojline: bool,
    /// Accepted for compatibility with Paper start scripts; Plank never opens a GUI.
    #[arg(long)]
    nogui: bool,
    /// The vanilla launcher's bare `nogui` argument; any other value is an unknown argument.
    #[arg(value_name = "nogui", hide = true)]
    legacy_nogui: Option<String>,
}

/// The Paper launch options Plank accepts, shown as clap's tip after an unknown option so a
/// migrated start script can be fixed without reading the help.
const LAUNCH_OPTIONS_HINT: &str = "Plank accepts Paper's launcher options: \
     --world-dir/--universe/--world-container/-W <dir> (world container), \
     --world/--level-name/-w <name> (world name), --port/--server-port/-p <port> and \
     --nojline, --nogui (also -nogui); plus --dir, --game-version, --world-copy, \
     --missing-world and --eula";

fn main() -> ExitCode {
    let window = Closing::new();
    let code = match parse_args_from(std::env::args_os()) {
        // What `run` holds (the server, the terminal, the log file) is gone when it returns.
        Ok(args) => run(&args, &window).unwrap_or_else(|e| {
            let _ = writeln!(std::io::stderr(), "Error: {e:?}");
            window.failed();
            ExitCode::FAILURE
        }),
        // An argument error with its hint, or the text of `--help` and `--version`.
        Err(error) => {
            let _ = error.print();
            let code = u8::try_from(error.exit_code()).unwrap_or(2);
            if code != 0 {
                window.failed();
            }
            ExitCode::from(code)
        }
    };
    // On Windows a window opened for this program would close with an error's text.
    window.hold();
    code
}

/// The server from its start to its stop.
fn run(args: &Args, window: &Closing) -> Result<ExitCode> {
    let log_guard = open_server_dir(&args.dir)?;
    // Before the configuration is read, so that its errors are reported below.
    info!("{}", start_lines::system());

    let mut config = load_config(args)?;
    // Before anything is created in or beside a world folder.
    let console = at_a_console();
    let missing = logged(start_questions::follow(
        &mut config,
        args.missing_world,
        console,
    ))?;
    if let Some(port) = args.port {
        config.net.bind.set_port(port);
    }

    // The official server checks the agreement before it opens world storage: an
    // unaccepted EULA stops the start here, before any world copy could run. The launch
    // path checks again for library callers.
    match agree_to_eula(&args.dir, args.eula, config.net.bind) {
        Ok(true) => {}
        Ok(false) => return Ok(refused(window)),
        Err(e) => {
            error!("Failed to start the server: {e:#}");
            return Err(e);
        }
    }

    // Before a world copy or its question, the longest first start: a busy port.
    logged(plank_server::check_port(config.net.bind))?;

    // Before a world is made, copied or upgraded.
    logged(start_questions::settle(
        &mut config,
        missing,
        args.missing_world,
        console,
        &mut confirm_at_console,
    ))?;

    // Before the console reader starts (it would compete for stdin): refuse a world
    // Plank cannot run, and offer to work on a numbered copy instead.
    let records_marker =
        match world_copy::guard_before_start(&mut config, args.world_copy, &mut ConsolePrompt) {
            Ok(world) => world,
            Err(e) => {
                error!("{e:#}");
                return Err(e);
            }
        };

    // The stop handlers are installed before the world is opened, so Ctrl-C or `stop` during
    // pregeneration cancels it (R83) instead of being lost. A stop request sent while
    // starting is still queued once the server runs, so it then stops right away.
    let cancel = Arc::new(AtomicBool::new(false));
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<&'static str>();
    let console = Arc::new(Mutex::new(ConsoleRelay {
        window: Some(window.clone()),
        ..ConsoleRelay::default()
    }));
    // Dropped when `main` returns, which puts the terminal back.
    let prompt = console_handler(&stop_tx, &cancel, &console, args.nojline)?;
    ctrlc_handler(stop_tx.clone(), Arc::clone(&cancel), window.clone())?;

    let server = match launch_cancellable(config, cancel) {
        Ok(Some(server)) => server,
        Ok(None) => {
            info!("Stopped while starting");
            return Ok(ExitCode::SUCCESS);
        }
        // The official server returns from `main` (a normal exit) when the EULA is not
        // accepted; the gate has already logged its message.
        Err(e) if eula::not_accepted(&e) => return Ok(refused(window)),
        Err(e) => {
            error!("Failed to start the server: {e:#}");
            return Err(e);
        }
    };

    // Console lines now reach the game loop (lines typed while starting run first), and a
    // `/stop` from a player or RCON stops the server like a console `stop` (M6 D10).
    if let Ok(mut relay) = console.lock() {
        relay.connect(server.server().console_input());
    }
    // The watchdog's halt ends the process without dropping anything.
    let restore = prompt.as_ref().map(console::Console::restorer);
    let close_log = Arc::new(log_guard.closer());
    server.server().on_watchdog_halt(move || {
        let close_log = Arc::clone(&close_log);
        halt(
            || {
                if let Some(restore) = &restore {
                    restore();
                }
            },
            move || close_log(),
            || std::process::exit(1),
        );
    });
    let failed = server.server().failure_flag();
    let failure = Arc::clone(&failed);
    server.server().on_stop_request(move || {
        let reason = if failure.load(Ordering::SeqCst) {
            "internal error"
        } else {
            "stop command"
        };
        let _ = stop_tx.send(reason);
    });

    let reason = stop_rx.recv().unwrap_or("console");
    info!("Stopping the server ({reason})");
    // Returns once the game loop ended and storage wrote everything.
    server.shutdown();
    // The stop saved `level.dat`: what the guard found about the records still holds.
    if let Some(world) = records_marker {
        world_copy::refresh_records_marker(&world);
    }
    if failed.load(Ordering::SeqCst) {
        error!("The server stopped after an internal error");
        window.failed();
        return Ok(ExitCode::FAILURE);
    }
    info!("Goodbye");
    Ok(ExitCode::SUCCESS)
}

/// The end of a start whose EULA was not accepted: no error, as in the official server, but
/// a window of its own stays open for the text.
fn refused(window: &Closing) -> ExitCode {
    window.keep_open();
    ExitCode::SUCCESS
}

/// The configuration of the server folder, with the world folder of the command line.
fn load_config(args: &Args) -> Result<LaunchConfig> {
    // Paper's launcher overrides: a relative world container is resolved against the server
    // directory, as it is against the working directory there.
    let container = args.world_dir.clone().map(|dir| {
        if dir.is_absolute() {
            dir
        } else {
            args.dir.join(dir)
        }
    });
    // Before the configuration: the release decides how the Paper files are read.
    let version = logged(version_from_world::settle(
        &args.dir,
        args.game_version,
        container.as_deref(),
        args.world.as_deref(),
    ))?;
    let mut config = match LaunchConfig::load_for(&args.dir, version) {
        Ok(config) => config,
        Err(e) => {
            error!("Failed to load the configuration: {e:#}");
            return Err(e);
        }
    };
    let release = config.plank.world.game_version.release_name();
    info!("{}", start_lines::loading(release));
    config.set_world_location(container, args.world.clone());
    Ok(config)
}

/// How long the watchdog's exit waits for the log file.
const LOG_CLOSE_LIMIT: Duration = Duration::from_millis(1500);

/// The end of the process at the watchdog's halt: the console and then the log file are
/// written out, then `exit`. The file has a thread of its own and a limit: a writer that
/// hangs, or a terminal that the appender's own message cannot reach, must not keep the
/// process from ending. The console's step has its own limits.
fn halt(restore: impl FnOnce(), close_log: impl FnOnce() + Send + 'static, exit: impl FnOnce()) {
    restore();
    let (done, closed) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("Server log closer".into())
        .spawn(move || {
            close_log();
            let _ = done.send(());
        });
    if spawned.is_ok() {
        let _ = closed.recv_timeout(LOG_CLOSE_LIMIT);
    }
    exit();
}

/// Logs why a step of the start failed, before the process ends with it.
fn logged<T>(step: Result<T>) -> Result<T> {
    step.inspect_err(|e| error!("Failed to start the server: {e:#}"))
}

/// The value of `--eula`.
fn parse_eula(value: &str) -> Result<bool, &'static str> {
    plank_server::eula::parse_value(value).ok_or("expected true or false")
}

/// The EULA gate with this process's environment and console. It asks only when both the
/// input and the output that shows the question are terminals.
fn agree_to_eula(dir: &Path, option: Option<bool>, bind: SocketAddr) -> Result<bool> {
    let variable = std::env::var_os(eula::VARIABLE);
    let given = eula::given_answer(option, variable.as_deref());
    let interactive = at_a_console();
    check_port_before_question(interactive && given.is_none(), bind)?;
    let (mut input, mut output) = (std::io::stdin().lock(), std::io::stdout());
    let mut discard = discard_typed_input;
    let console = if interactive {
        Some(eula::Console {
            input: &mut input,
            output: &mut output,
            discard_typed: &mut discard,
        })
    } else {
        None
    };
    eula::settle(dir, given, console)
}

/// Whether somebody can be asked: both the input and the output that shows the question are
/// terminals, and this is not the services' session.
fn at_a_console() -> bool {
    !in_service_session() && std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// The world copy question's console: [`StdinPrompt`], but nobody is asked in the services'
/// session.
struct ConsolePrompt;

impl WorldCopyPrompt for ConsolePrompt {
    fn ask(&mut self, message: &str) -> PromptAnswer {
        if in_service_session() {
            PromptAnswer::NoInput
        } else {
            StdinPrompt.ask(message)
        }
    }
}

/// A question of the start at this process's console.
fn confirm_at_console(word: &str, question: &str) -> bool {
    let next_line = || {
        let mut line = Vec::new();
        match std::io::stdin().lock().read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line),
        }
    };
    start_questions::confirm(
        word,
        question,
        next_line,
        &mut std::io::stdout(),
        &mut discard_typed_input,
    )
}

/// Drops the input the terminal holds that nobody has read yet, such as the rest of a pasted
/// block of lines. A failure leaves it there.
#[cfg(unix)]
fn discard_typed_input() {
    let _ = rustix::termios::tcflush(std::io::stdin(), rustix::termios::QueueSelector::IFlush);
}

/// Without a safe call for it, what was typed before the EULA question stays and answers it;
/// the other questions drop it themselves ([`start_questions::confirm`]).
#[cfg(not(unix))]
fn discard_typed_input() {}

/// Nobody should answer a question for a start that cannot work: a busy port stops the
/// start before the console is asked. A start that asks nothing keeps the official order,
/// the agreement first.
fn check_port_before_question(may_ask: bool, bind: SocketAddr) -> Result<()> {
    if may_ask {
        plank_server::check_port(bind)?;
    }
    Ok(())
}

/// Creates the server folder and opens its log files. A refused folder is named in the
/// error: nothing is logged yet, and the system's own message has no path.
fn open_server_dir(dir: &Path) -> Result<logging::LogGuard> {
    let shown = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    std::fs::create_dir_all(dir)
        .with_context(|| format!("creating the server folder {}", shown.display()))?;
    logging::init(dir)
        .with_context(|| format!("opening the log files in {}", shown.join("logs").display()))
}

/// Parses the command line. A bare `nogui` (the vanilla launcher's spelling) is accepted;
/// any other positional is an unknown argument.
fn parse_args_from(argv: impl IntoIterator<Item = OsString>) -> Result<Args, clap::Error> {
    let mut args = Args::try_parse_from(normalize_args(argv)).map_err(with_hint)?;
    match args.legacy_nogui.take() {
        Some(extra) if extra == "nogui" => {
            args.nogui = true;
            Ok(args)
        }
        Some(extra) => Err(with_hint(Args::command().error(
            ErrorKind::UnknownArgument,
            format!("unexpected argument '{extra}' found"),
        ))),
        None => Ok(args),
    }
}

/// Rewrites the single-dash long spellings Paper's launcher (joptsimple) accepts
/// (`-nogui`, `-world-dir maps`, `-universe=maps`, ...) into clap's `--` form. Short options
/// (`-W`, `-w`, `-p`) and values are left alone.
fn normalize_args(argv: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    const LONG: &[&str] = &[
        "dir",
        "world-dir",
        "universe",
        "world-container",
        "world",
        "level-name",
        "port",
        "server-port",
        "game-version",
        "world-copy",
        "missing-world",
        "eula",
        "nogui",
        "nojline",
    ];
    argv.into_iter()
        .map(|arg| {
            let Some(text) = arg.to_str() else {
                return arg;
            };
            let Some(rest) = text.strip_prefix('-').filter(|rest| !rest.starts_with('-')) else {
                return arg;
            };
            let (name, value) = match rest.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (rest, None),
            };
            if !LONG.contains(&name) {
                return arg;
            }
            match value {
                Some(value) => OsString::from(format!("--{name}={value}")),
                None => OsString::from(format!("--{name}")),
            }
        })
        .collect()
}

/// Adds the launch options tip to an unknown-argument error, so a migrated Paper start
/// script names what Plank does accept instead of a bare parse error.
fn with_hint(mut error: clap::Error) -> clap::Error {
    if error.kind() == ErrorKind::UnknownArgument {
        error.insert(
            ContextKind::Suggested,
            ContextValue::StyledStrs(vec![StyledStr::from(LAUNCH_OPTIONS_HINT)]),
        );
    }
    error
}

/// Where console lines go: queued until the game loop runs, then straight into it.
#[derive(Default)]
struct ConsoleRelay {
    input: Option<ConsoleInput>,
    queued: Vec<String>,
    /// Takes the lines entered while the window waits to be closed.
    window: Option<Closing>,
}

impl ConsoleRelay {
    /// Hands a line to the game loop, or queues it while the server is starting.
    fn submit(&mut self, line: String) {
        match &self.input {
            Some(input) => {
                let _ = input.submit(line);
            }
            None => self.queued.push(line),
        }
    }

    /// Connects the game loop and runs the lines typed while starting.
    fn connect(&mut self, input: ConsoleInput) {
        for line in self.queued.drain(..) {
            let _ = input.submit(line);
        }
        self.input = Some(input);
    }
}

/// Reads console lines and runs them as console commands in the game loop (M6 D10): at a
/// prompt when the console is a terminal, else plain lines. `stop` keeps its fast path: it
/// sets the cancel flag, which ends a running pregeneration, and sends the stop request at
/// once; once the server runs it also goes to the game loop first, so its feedback is logged
/// and broadcast to ops before the shutdown sequence.
fn console_handler(
    stop: &Sender<&'static str>,
    cancel: &Arc<AtomicBool>,
    console: &Arc<Mutex<ConsoleRelay>>,
    nojline: bool,
) -> Result<Option<console::Console>> {
    let handles = || (stop.clone(), Arc::clone(cancel), Arc::clone(console));
    let window = console.lock().ok().and_then(|relay| relay.window.clone());
    // Dropped with the thread that reads the console.
    let reading = || window.as_ref().map(Closing::reader);
    if console::wanted(nojline) {
        let (stop, cancel, console) = handles();
        let (reader, interrupted) = (reading(), window.clone());
        let prompt = console::start(move |typed| {
            let _held = &reader;
            match typed {
                Typed::Line(line) => take_line(line, &stop, &cancel, &console),
                // What the signal listener does for Ctrl+C without a prompt.
                Typed::Interrupt => {
                    if let Some(window) = &interrupted {
                        window.interrupted();
                    }
                    cancel.store(true, Ordering::SeqCst);
                    let _ = stop.send("interrupt");
                    ControlFlow::Break(())
                }
            }
        });
        if prompt.is_some() {
            return Ok(prompt);
        }
    }
    let (stop, cancel, console) = handles();
    let reader = reading();
    std::thread::Builder::new()
        .name("Server console handler".into())
        .spawn(move || {
            let _held = reader;
            read_console(std::io::stdin().lock(), &stop, &cancel, &console);
        })?;
    Ok(None)
}

/// The console reader's loop, until `stop` or the end of the input. Bytes that are not UTF-8
/// are replaced, as by the official server's reader, and the line still counts.
fn read_console(
    mut input: impl BufRead,
    stop: &Sender<&'static str>,
    cancel: &AtomicBool,
    console: &Mutex<ConsoleRelay>,
) {
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        match input.read_until(b'\n', &mut bytes) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                error!("Exception handling console input: {e}");
                break;
            }
        }
        let line = String::from_utf8_lossy(&bytes);
        let line = line.strip_suffix('\n').unwrap_or(&line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if take_line(line, stop, cancel, console).is_break() {
            break;
        }
    }
}

/// One console line; breaks at `stop`, after which nothing is read.
fn take_line(
    line: &str,
    stop: &Sender<&'static str>,
    cancel: &AtomicBool,
    console: &Mutex<ConsoleRelay>,
) -> ControlFlow<()> {
    if let Ok(relay) = console.lock()
        && relay.window.as_ref().is_some_and(Closing::line)
    {
        return ControlFlow::Continue(());
    }
    // Some shells (Windows PowerShell redirecting stdin) send a UTF-8 byte order
    // mark before the first line.
    let line = line.trim_start_matches('\u{feff}');
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return ControlFlow::Continue(());
    }
    if trimmed.strip_prefix('/').unwrap_or(trimmed) == "stop" {
        if let Ok(relay) = console.lock()
            && let Some(input) = &relay.input
        {
            let _ = input.submit(line.to_owned());
        }
        cancel.store(true, Ordering::SeqCst);
        let _ = stop.send("console");
        return ControlFlow::Break(());
    }
    if let Ok(mut relay) = console.lock() {
        relay.submit(line.to_owned());
    }
    ControlFlow::Continue(())
}

/// Sets the cancel flag and sends a stop request when the process is asked to stop, using a
/// tiny dedicated runtime. Besides Ctrl-C this covers SIGTERM and SIGHUP on Unix (`docker
/// stop`, `systemctl stop`, a closed SSH session) and console close, Ctrl-Break and system
/// shutdown on Windows, like the shutdown hook vanilla registers, so the world is saved
/// instead of the process ending at once.
fn ctrlc_handler(
    stop: Sender<&'static str>,
    cancel: Arc<AtomicBool>,
    window: Closing,
) -> Result<()> {
    std::thread::Builder::new()
        .name("Signal handler".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            if let Ok(runtime) = runtime {
                runtime.block_on(async {
                    if let Some(reason) = stop_signal().await {
                        window.interrupted();
                        cancel.store(true, Ordering::SeqCst);
                        let _ = stop.send(reason);
                    }
                });
            }
        })?;
    Ok(())
}

/// Waits for the first stop signal and names it, or returns `None` when no listener could
/// be installed.
#[cfg(unix)]
async fn stop_signal() -> Option<&'static str> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate()).ok();
    let mut hangup = signal(SignalKind::hangup()).ok();
    tokio::select! {
        result = tokio::signal::ctrl_c() => result.ok().map(|()| "interrupt"),
        Some(()) = recv_unix(terminate.as_mut()) => Some("terminate"),
        Some(()) = recv_unix(hangup.as_mut()) => Some("hangup"),
    }
}

#[cfg(unix)]
async fn recv_unix(signal: Option<&mut tokio::signal::unix::Signal>) -> Option<()> {
    match signal {
        Some(signal) => signal.recv().await,
        None => std::future::pending().await,
    }
}

/// Waits for the first stop signal and names it, or returns `None` when no listener could
/// be installed.
///
/// While a listener exists, tokio's console handler blocks a close or shutdown event instead
/// of letting Windows end the process, so the save runs; Windows still kills the process once
/// its own timeout (about 5 s for a closed console window) runs out.
#[cfg(windows)]
async fn stop_signal() -> Option<&'static str> {
    use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};

    let mut close = ctrl_close().ok();
    let mut brk = ctrl_break().ok();
    let mut shutdown = ctrl_shutdown().ok();
    tokio::select! {
        result = tokio::signal::ctrl_c() => result.ok().map(|()| "interrupt"),
        Some(()) = async {
            match close.as_mut() {
                Some(signal) => signal.recv().await,
                None => std::future::pending().await,
            }
        } => Some("console closed"),
        Some(()) = async {
            match brk.as_mut() {
                Some(signal) => signal.recv().await,
                None => std::future::pending().await,
            }
        } => Some("break"),
        Some(()) = async {
            match shutdown.as_mut() {
                Some(signal) => signal.recv().await,
                None => std::future::pending().await,
            }
        } => Some("system shutdown"),
    }
}

#[cfg(not(any(unix, windows)))]
async fn stop_signal() -> Option<&'static str> {
    tokio::signal::ctrl_c().await.ok().map(|()| "interrupt")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(argv: &[&str]) -> Result<Args, clap::Error> {
        parse_args_from(
            std::iter::once(OsString::from("plank")).chain(argv.iter().map(OsString::from)),
        )
    }

    /// Paper's launcher spellings, as a start script passes them.
    #[test]
    fn paper_launch_options_are_accepted() {
        for argv in [
            vec!["-nogui"],
            vec!["--nogui"],
            vec!["--nojline"],
            vec!["-nojline"],
            vec!["--world-dir", "maps"],
            vec!["--universe", "maps"],
            vec!["--world-container", "maps"],
            vec!["-W", "maps"],
            vec!["--world", "survival"],
            vec!["--level-name", "survival"],
            vec!["-w", "survival"],
            vec!["-p", "25570"],
            vec!["--server-port", "25570"],
        ] {
            let parsed = parse(&argv);
            assert!(parsed.is_ok(), "{argv:?}: {parsed:?}");
        }
    }

    #[test]
    fn paper_launch_option_values_map_like_paper() {
        let args = parse(&[
            "--world-dir",
            "maps",
            "--world",
            "survival",
            "-p",
            "25570",
            "-nogui",
        ])
        .expect("Paper's options parse");
        assert_eq!(
            args.world_dir.as_deref(),
            Some(std::path::Path::new("maps"))
        );
        assert_eq!(args.world.as_deref(), Some("survival"));
        assert_eq!(args.port, Some(25570));
        assert!(args.nogui);
    }

    #[test]
    fn the_eula_option_takes_only_true_and_false() {
        assert_eq!(parse(&[]).expect("no option").eula, None);
        assert_eq!(parse(&["--eula", "TRUE"]).expect("true").eula, Some(true));
        assert_eq!(parse(&["-eula=False"]).expect("false").eula, Some(false));
        for argv in [vec!["--eula"], vec!["--eula", "yes"], vec!["--eula="]] {
            assert!(parse(&argv).is_err(), "{argv:?}");
        }
    }

    #[test]
    fn the_watchdog_halt_writes_the_console_and_the_log_before_it_exits() {
        let steps = Arc::new(Mutex::new(Vec::new()));
        let step = |name: &'static str| {
            let steps = Arc::clone(&steps);
            move || steps.lock().expect("steps").push(name)
        };
        halt(step("console"), step("log file"), step("exit"));
        assert_eq!(
            *steps.lock().expect("steps"),
            ["console", "log file", "exit"]
        );
    }

    #[test]
    fn a_log_that_cannot_be_closed_does_not_keep_the_process() {
        let exited = AtomicBool::new(false);
        let (_release, released) = std::sync::mpsc::channel::<()>();
        let start = std::time::Instant::now();
        halt(
            || {},
            move || {
                let _ = released.recv();
            },
            || exited.store(true, Ordering::SeqCst),
        );
        assert!(exited.load(Ordering::SeqCst));
        assert!(start.elapsed() < LOG_CLOSE_LIMIT * 4);
        let exited = AtomicBool::new(false);
        halt(
            || {},
            || panic!("the terminal is gone"),
            || exited.store(true, Ordering::SeqCst),
        );
        assert!(exited.load(Ordering::SeqCst));
    }

    #[test]
    fn a_busy_port_stops_only_a_start_that_would_ask() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let bind = taken.local_addr().expect("address");
        assert!(check_port_before_question(true, bind).is_err());
        assert!(check_port_before_question(false, bind).is_ok());
    }

    /// The vanilla launcher also takes a bare `nogui`; any other positional is unknown.
    #[test]
    fn a_bare_nogui_is_accepted_and_other_positionals_are_not() {
        assert!(parse(&["nogui"]).expect("bare nogui").nogui);
        assert!(
            !parse(&["--world", "nogui"])
                .expect("a world named nogui")
                .nogui
        );
        let error = parse(&["survival"]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnknownArgument);
    }

    /// Every line until the end of the input reaches the game: one with bad bytes, a very
    /// long one, one after them, and `stop` without a line end.
    #[test]
    fn a_line_with_bad_bytes_does_not_end_the_console() {
        let long = "x".repeat(1 << 20);
        let mut bytes = b"say \xf1\r\n".to_vec();
        bytes.extend_from_slice(long.as_bytes());
        bytes.extend_from_slice(b"\n\nsay last\n/stop");
        let (stop, stopped) = std::sync::mpsc::channel();
        let cancel = AtomicBool::new(false);
        let console = Mutex::new(ConsoleRelay::default());
        read_console(bytes.as_slice(), &stop, &cancel, &console);
        assert_eq!(stopped.try_recv(), Ok("console"));
        assert!(cancel.load(Ordering::SeqCst));
        let queued = console.lock().expect("console").queued.clone();
        assert_eq!(queued, ["say \u{fffd}", long.as_str(), "say last"]);
    }

    #[test]
    fn the_enter_of_a_waiting_window_closes_it_and_is_no_command() {
        let window = Closing::new();
        let _reader = window.reader();
        let console = Mutex::new(ConsoleRelay {
            window: Some(window.clone()),
            ..ConsoleRelay::default()
        });
        let (stop, stopped) = std::sync::mpsc::channel();
        let cancel = AtomicBool::new(false);
        let (shown, done) = closing_window::tests::waiting(&window, || false);
        let patience = Duration::from_secs(10);
        shown.recv_timeout(patience).expect("asked");
        for line in ["", "stop"] {
            assert!(take_line(line, &stop, &cancel, &console).is_continue());
        }
        done.recv_timeout(patience).expect("closes");
        assert!(stopped.try_recv().is_err());
        assert!(console.lock().expect("console").queued.is_empty());
    }

    #[test]
    fn a_refused_server_folder_is_named() {
        let dir = std::env::temp_dir().join(format!("plank-refused-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        std::fs::write(dir.join("logs"), "a file").expect("file");
        for refused in [dir.join("logs"), dir.clone()] {
            let error = open_server_dir(&refused).map(drop).expect_err("refused");
            let text = format!("{error:#}");
            assert!(
                text.contains(&dir.join("logs").display().to_string()),
                "{text}"
            );
        }
        std::fs::remove_dir_all(&dir).expect("removed");
    }

    #[test]
    fn the_version_option_names_the_product_as_the_start_does() {
        let shown = Args::command().render_version();
        assert_eq!(shown, format!("Plank {}\n", start_lines::version()));
    }

    #[test]
    fn an_unknown_option_names_the_accepted_paper_options() {
        let error = parse(&["--worlddir", "maps"]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnknownArgument);
        let text = error.to_string();
        assert!(
            text.contains("--world-dir") && text.contains("-nogui"),
            "{text}"
        );

        // Other parse errors keep clap's own message without the hint.
        let missing_value = parse(&["--world-dir"]).unwrap_err();
        assert!(
            !missing_value
                .to_string()
                .contains("Paper's launcher options"),
            "{missing_value}"
        );
    }
}
