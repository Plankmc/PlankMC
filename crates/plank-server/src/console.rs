//! The input line of an interactive console: a `> ` prompt that stays below the log, line
//! editing and the commands typed earlier in this run.
//!
//! It runs only when both the input and the output are terminals ([`wanted`]). Without it the
//! log is written to stdout by the thread that logs, and nothing here changes a byte of it.
//!
//! With it, one thread edits the line and a second one writes the log above it. The log waits
//! for the second thread in a queue of fixed size, so a terminal that takes no output holds no
//! other thread: the lines that do not fit are counted, and one line says how many once the
//! terminal goes on. The log file is not touched by any of this.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, IsTerminal, Write};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use rustyline::config::{ColorMode, Config};
use rustyline::error::ReadlineError;
use rustyline::{DefaultEditor, ExternalPrinter};
use tracing::{error, warn};
use tracing_subscriber::fmt::MakeWriter;

/// The prompt.
const PROMPT: &str = "> ";
/// The most log lines that wait for the terminal.
const QUEUED_LINES: usize = 8192;
/// About the most text written to the terminal at once; the prompt is drawn once per write.
const BATCH_BYTES: usize = 16 * 1024;
/// How long the end of the run waits for a terminal that takes nothing more.
const STALL_LIMIT: Duration = Duration::from_secs(2);
/// How long it waits in all for the queued lines, however slowly they are taken.
const FLUSH_LIMIT: Duration = Duration::from_secs(10);
/// Both limits for an exit that cannot wait, the watchdog's: under a second in all, with the
/// terminal's reset.
const HALT_STALL_LIMIT: Duration = Duration::from_millis(500);
const HALT_FLUSH_LIMIT: Duration = Duration::from_millis(600);
/// The commands kept for the up and down keys.
const HISTORY_LINES: usize = 100;

/// Where the log goes once a console with a prompt runs.
static QUEUE: OnceLock<Arc<LogQueue>> = OnceLock::new();

/// What the operator did at the prompt.
#[derive(Debug, PartialEq, Eq)]
pub enum Typed<'a> {
    /// A line was entered.
    Line(&'a str),
    /// Ctrl+C where the console makes it a key and no signal (Windows). Elsewhere the
    /// signal keys stay signals.
    Interrupt,
}

/// Whether to show a prompt: not switched off, a terminal on both ends and one that can move
/// its cursor.
pub fn wanted(switched_off: bool) -> bool {
    !switched_off
        && io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && std::env::var_os("TERM").is_none_or(|term| term != "dumb")
}

/// The running console. Dropping it writes the queued log lines and puts the terminal back.
pub struct Console {
    saved: Arc<Saved>,
    closing: Arc<AtomicBool>,
    queue: Arc<LogQueue>,
}

impl Console {
    /// What dropping the console does, for an exit that drops nothing: the queued log lines
    /// are written, within a short limit, and the terminal is put back.
    pub fn restorer(&self) -> impl Fn() + Send + 'static {
        let (saved, closing) = (Arc::clone(&self.saved), Arc::clone(&self.closing));
        let queue = Arc::clone(&self.queue);
        move || {
            end(&saved, &closing, &queue, HALT_STALL_LIMIT, HALT_FLUSH_LIMIT);
        }
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        end(
            &self.saved,
            &self.closing,
            &self.queue,
            STALL_LIMIT,
            FLUSH_LIMIT,
        );
    }
}

/// The end of the console. A terminal that takes no output holds it only for the limits.
fn end(saved: &Saved, closing: &AtomicBool, queue: &LogQueue, stall: Duration, total: Duration) {
    closing.store(true, Ordering::SeqCst);
    let missing = queue.close(stall, total);
    let mut note = String::new();
    if missing == 0 {
        // The editor thread draws the last lines it was handed.
        std::thread::sleep(Duration::from_millis(100));
    } else {
        // For the log file; the queue takes no more lines for the terminal.
        warn!("{missing} log lines were not shown on the terminal");
        note = format!(
            "[{} WARN]: {missing} log lines are not shown here: the terminal did not take them \
             in time (logs/latest.log has them)\n",
            crate::logging::clock()
        );
    }
    saved.restore_and_clear_line(note);
}

/// Starts the prompt: every line entered there goes to `deliver`, until it breaks, the input
/// ends or Ctrl+C is pressed. Returns `None`, with the terminal as before, when this terminal
/// cannot be edited on; the caller then reads plain lines.
pub fn start(
    deliver: impl FnMut(Typed<'_>) -> ControlFlow<()> + Send + 'static,
) -> Option<Console> {
    let saved = Arc::new(Saved::capture()?);
    let closing = Arc::new(AtomicBool::new(false));
    let (ready, started) = mpsc::channel();
    // Before the editor: nothing may read the input when this returns `None`.
    let queue = Arc::new(LogQueue::new(QUEUED_LINES));
    let hand_over = spawn_writer(Arc::clone(&queue))?;
    let stop_editing = Arc::clone(&closing);
    let editing = Arc::new(AtomicBool::new(true));
    let still_editing = Arc::clone(&editing);
    std::thread::Builder::new()
        .name("Server console handler".into())
        .spawn(move || {
            let created = editor().and_then(|mut editor| {
                let printer = editor.create_external_printer()?;
                Ok((editor, printer))
            });
            match created {
                Ok((editor, printer)) => {
                    if ready.send(Some(printer)).is_ok() {
                        edit_lines(editor, deliver, &stop_editing);
                        still_editing.store(false, Ordering::SeqCst);
                    }
                }
                Err(e) => {
                    warn!("This terminal has no line editing: {e}");
                    let _ = ready.send(None);
                }
            }
        })
        .ok()?;
    hand_over.send(started.recv().ok()??).ok()?;
    #[cfg(unix)]
    edit_again_after_a_stop(&saved, &editing, &queue);
    let _ = QUEUE.set(Arc::clone(&queue));
    restore_before_panic_text(&saved);
    Some(Console {
        saved,
        closing,
        queue,
    })
}

/// The thread that writes the queued log lines, once it is handed the editor's printer.
fn spawn_writer<P: ExternalPrinter + Send + 'static>(
    queue: Arc<LogQueue>,
) -> Option<mpsc::Sender<P>> {
    let (hand_over, handed) = mpsc::channel::<P>();
    std::thread::Builder::new()
        .name("Console log writer".into())
        .spawn(move || {
            let Ok(mut printer) = handed.recv() else {
                return;
            };
            queue.write_all_lines(|text| {
                if printer.print(text.clone()).is_err() {
                    write_stdout(text.as_bytes());
                }
            });
        })
        .ok()?;
    Some(hand_over)
}

fn editor() -> rustyline::Result<DefaultEditor> {
    let config = Config::builder()
        .max_history_size(HISTORY_LINES)?
        .color_mode(ColorMode::Disabled)
        // Ctrl+C and Ctrl+Z stay the terminal's signals, with their meaning without a
        // prompt. The library's own handling of Ctrl+Z sets the editing mode again before
        // a process of many threads has stopped.
        .enable_signals(true)
        .build();
    DefaultEditor::with_config(config)
}

/// The editor thread's loop.
///
/// Input that is not UTF-8 ends the library's line with an error, and what it had read with it.
/// The rest of that line can still arrive and would then be a command of its own, so the line
/// entered next is dropped.
fn edit_lines(
    mut editor: DefaultEditor,
    mut deliver: impl FnMut(Typed<'_>) -> ControlFlow<()>,
    closing: &AtomicBool,
) {
    let mut damaged = false;
    while !closing.load(Ordering::SeqCst) {
        match editor.readline(PROMPT) {
            Ok(_) if damaged => {
                damaged = false;
                warn!("Dropped the line entered after input that was not UTF-8");
            }
            // A pasted block arrives as one entry: each of its lines is a command.
            Ok(entry) => {
                for line in entry.split(['\n', '\r']) {
                    if !line.trim().is_empty() {
                        let _ = editor.add_history_entry(line);
                    }
                    if deliver(Typed::Line(line)).is_break() {
                        return;
                    }
                }
            }
            Err(ReadlineError::Interrupted) => {
                let _ = deliver(Typed::Interrupt);
                return;
            }
            Err(ReadlineError::Eof) => return,
            // A new window size.
            Err(ReadlineError::Signal(_)) => {}
            Err(ReadlineError::Io(e)) if e.kind() == ErrorKind::InvalidData => {
                damaged = true;
                warn!("Dropped console input that is not UTF-8, and the line entered next");
            }
            #[cfg(windows)]
            Err(ReadlineError::Decode(_)) => {
                damaged = true;
                warn!("Dropped console input that is not UTF-16, and the line entered next");
            }
            Err(e) => {
                error!("Exception handling console input: {e}");
                return;
            }
        }
    }
}

/// After Ctrl+Z the shell has put its own settings on the terminal, and `fg` leaves them:
/// each time the process goes on, the editing mode is set again and the prompt drawn.
#[cfg(unix)]
fn edit_again_after_a_stop(saved: &Arc<Saved>, editing: &Arc<AtomicBool>, queue: &Arc<LogQueue>) {
    use tokio::signal::unix::{SignalKind, signal};

    let (saved, editing, queue) = (Arc::clone(saved), Arc::clone(editing), Arc::clone(queue));
    let spawned = std::thread::Builder::new()
        .name("Console resume".into())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async {
                let kind = SignalKind::from_raw(rustix::process::Signal::CONT.as_raw());
                let Ok(mut resumed) = signal(kind) else {
                    return;
                };
                while resumed.recv().await.is_some() {
                    if editing.load(Ordering::SeqCst) {
                        saved.edit_mode();
                        // Any line makes the editor draw the prompt below it.
                        queue.push(b"\n");
                    }
                }
            });
        });
    if let Err(e) = spawned {
        warn!("The prompt will not return after Ctrl+Z: {e}");
    }
}

/// A panic's text is printed on the terminal as it was before the editor, at the start of a
/// line. A panic that the server survives leaves the editor as it was.
fn restore_before_panic_text(saved: &Arc<Saved>) {
    let saved = Arc::clone(saved);
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let editing = Saved::now(&saved);
        saved.restore_and_clear_line(String::new());
        print(info);
        if let Some(editing) = editing {
            editing.restore();
        }
    }));
}

fn write_stdout(bytes: &[u8]) {
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(bytes).and_then(|()| stdout.flush());
}

/// The log's way to the console: stdout, or the queue above the prompt.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LogOutput;

/// One write of the log layer.
pub(crate) enum LogWriter {
    Direct(io::Stdout),
    Queued(Arc<LogQueue>),
}

impl<'a> MakeWriter<'a> for LogOutput {
    type Writer = LogWriter;

    fn make_writer(&'a self) -> LogWriter {
        match QUEUE.get() {
            Some(queue) => LogWriter::Queued(Arc::clone(queue)),
            None => LogWriter::Direct(io::stdout()),
        }
    }
}

impl Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self {
            Self::Direct(stdout) => stdout.write(bytes),
            Self::Queued(queue) => {
                queue.push(bytes);
                Ok(bytes.len())
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Direct(stdout) => stdout.flush(),
            Self::Queued(_) => Ok(()),
        }
    }
}

/// The log lines that wait for the terminal.
pub(crate) struct LogQueue {
    state: Mutex<Waiting>,
    changed: Condvar,
    capacity: usize,
}

#[derive(Default)]
struct Waiting {
    lines: VecDeque<String>,
    /// Lines that did not fit since the last one that did.
    dropped: u64,
    /// The lines the writer holds and has not written yet.
    writing: usize,
    /// The writes that are done.
    written: u64,
    /// The console is closing or closed.
    closed: bool,
    /// The queue was written out when it closed: later lines go to stdout directly.
    direct: bool,
}

impl LogQueue {
    fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::default(),
            changed: Condvar::new(),
            capacity,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues one line, or counts it when the queue is full. Never waits for the terminal
    /// while the console runs.
    fn push(&self, line: &[u8]) {
        let mut state = self.lock();
        if state.closed {
            if state.direct {
                drop(state);
                write_stdout(line);
            }
            return;
        }
        if state.lines.len() >= self.capacity {
            state.dropped += 1;
            return;
        }
        if let Some(note) = dropped_note(&mut state) {
            state.lines.push_back(note);
        }
        state
            .lines
            .push_back(String::from_utf8_lossy(line).into_owned());
        self.changed.notify_all();
    }

    /// The next text to write, in the order it was logged; waits for one. `None` once the
    /// queue is closed and empty.
    fn next(&self) -> Option<String> {
        let mut state = self.lock();
        if state.writing > 0 {
            state.writing = 0;
            state.written += 1;
            self.changed.notify_all();
        }
        loop {
            let mut text = String::new();
            let mut lines = 0;
            while text.len() < BATCH_BYTES
                && let Some(line) = state.lines.pop_front()
            {
                text.push_str(&line);
                lines += 1;
            }
            if text.is_empty() {
                text = dropped_note(&mut state).unwrap_or_default();
                lines = 1;
            }
            if !text.is_empty() {
                state.writing = lines;
                return Some(text);
            }
            if state.closed {
                return None;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The writer thread's loop.
    fn write_all_lines(&self, mut write: impl FnMut(String)) {
        while let Some(text) = self.next() {
            write(text);
        }
    }

    /// Waits for everything queued to be written, for as long as the writer goes on: it gives
    /// up once nothing was written for `stall`, or after `total`. Takes no more lines into the
    /// queue and returns how many were not written.
    fn close(&self, stall: Duration, total: Duration) -> u64 {
        let end = Instant::now() + total;
        let mut state = self.lock();
        let mut seen = state.written;
        let mut deadline = Instant::now() + stall;
        while !state.lines.is_empty() || state.dropped > 0 || state.writing > 0 {
            if state.written != seen {
                seen = state.written;
                deadline = Instant::now() + stall;
            }
            let Some(left) = deadline.min(end).checked_duration_since(Instant::now()) else {
                break;
            };
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let held = u64::try_from(state.lines.len() + state.writing).unwrap_or(u64::MAX);
        let missing = held.saturating_add(state.dropped);
        state.closed = true;
        state.direct = missing == 0;
        self.changed.notify_all();
        missing
    }
}

/// The line that says how many lines are missing here, if any are.
fn dropped_note(state: &mut Waiting) -> Option<String> {
    let dropped = std::mem::take(&mut state.dropped);
    (dropped > 0).then(|| {
        format!(
            "[{} WARN]: {dropped} log lines are not shown here: the terminal took no output \
             (logs/latest.log has them)\n",
            crate::logging::clock()
        )
    })
}

/// The terminal's settings at one moment.
#[cfg(unix)]
struct Saved {
    terminal: std::os::fd::OwnedFd,
    settings: rustix::termios::Termios,
}

#[cfg(unix)]
impl Saved {
    fn capture() -> Option<Self> {
        use std::os::fd::AsFd;
        Self::of(io::stdin().as_fd().try_clone_to_owned().ok()?)
    }

    fn of(terminal: std::os::fd::OwnedFd) -> Option<Self> {
        let settings = rustix::termios::tcgetattr(&terminal).ok()?;
        Some(Self { terminal, settings })
    }

    /// The terminal of `saved` as it is now.
    fn now(saved: &Self) -> Option<Self> {
        Self::of(saved.terminal.try_clone().ok()?)
    }

    fn restore(&self) {
        // `Now`: waiting for queued output could hang on a terminal that takes none.
        let _ = rustix::termios::tcsetattr(
            &self.terminal,
            rustix::termios::OptionalActions::Now,
            &self.settings,
        );
    }

    /// Sets what the editor sets: keys arrive one by one and nothing is echoed, and the
    /// signal keys and the output processing stay.
    fn edit_mode(&self) {
        use rustix::termios::{InputModes, LocalModes, SpecialCodeIndex};

        let mut settings = self.settings.clone();
        settings.input_modes -= InputModes::BRKINT
            | InputModes::ICRNL
            | InputModes::INPCK
            | InputModes::ISTRIP
            | InputModes::IXON;
        settings.local_modes -= LocalModes::ECHO | LocalModes::ICANON | LocalModes::IEXTEN;
        settings.special_codes[SpecialCodeIndex::VMIN] = 1;
        settings.special_codes[SpecialCodeIndex::VTIME] = 0;
        let _ = rustix::termios::tcsetattr(
            &self.terminal,
            rustix::termios::OptionalActions::Now,
            &settings,
        );
    }

    /// Empties the line of the prompt and ends the marking of pasted text.
    fn clear() -> String {
        "\r\x1b[K\x1b[?2004l".to_owned()
    }
}

#[cfg(windows)]
struct Saved {
    input: Option<u32>,
    output: Option<u32>,
}

#[cfg(windows)]
impl Saved {
    fn capture() -> Option<Self> {
        use crossterm_winapi::{ConsoleMode, Handle};
        let mode = |handle: io::Result<Handle>| ConsoleMode::from(handle.ok()?).mode().ok();
        let saved = Self {
            input: mode(Handle::current_in_handle()),
            output: mode(Handle::current_out_handle()),
        };
        saved.input.is_some().then_some(saved)
    }

    /// The console as it is now; a process has only the one.
    fn now(_saved: &Self) -> Option<Self> {
        Self::capture()
    }

    fn restore(&self) {
        use crossterm_winapi::{ConsoleMode, Handle};
        let set = |handle: io::Result<Handle>, mode: Option<u32>| {
            if let (Ok(handle), Some(mode)) = (handle, mode) {
                let _ = ConsoleMode::from(handle).set_mode(mode);
            }
        };
        set(Handle::current_in_handle(), self.input);
        set(Handle::current_out_handle(), self.output);
    }

    /// Empties the line of the prompt; a console may not know escape sequences.
    fn clear() -> String {
        use crossterm_winapi::ScreenBuffer;
        // The window's columns less one, so that the spaces do not wrap.
        let width = ScreenBuffer::current()
            .and_then(|buffer| buffer.info())
            .map_or(0, |info| info.terminal_size().width);
        format!("\r{}\r", " ".repeat(usize::try_from(width).unwrap_or(0)))
    }
}

#[cfg(not(any(unix, windows)))]
enum Saved {}

#[cfg(not(any(unix, windows)))]
impl Saved {
    fn capture() -> Option<Self> {
        None
    }

    fn now(_saved: &Self) -> Option<Self> {
        None
    }

    fn restore(&self) {
        match *self {}
    }

    fn clear() -> String {
        String::new()
    }
}

impl Saved {
    /// Puts the terminal back, empties the prompt's line and writes `after` there.
    fn restore_and_clear_line(&self, after: String) {
        self.restore();
        // On a thread of its own: a terminal that takes no output must not hold the exit.
        let (done, written) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("Console reset".into())
            .spawn(move || {
                write_stdout((Self::clear() + &after).as_bytes());
                let _ = done.send(());
            });
        if spawned.is_ok() {
            let _ = written.recv_timeout(Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(queue: &LogQueue) -> String {
        queue.next().expect("text")
    }

    #[test]
    fn queued_lines_are_written_in_order_and_a_gap_is_counted_in_its_place() {
        let queue = LogQueue::new(2);
        for line in ["a\n", "b\n", "c\n", "d\n"] {
            queue.push(line.as_bytes());
        }
        assert_eq!(written(&queue), "a\nb\n");
        queue.push(b"e\n");
        let text = written(&queue);
        let (note, last) = text.split_once('\n').expect("two lines");
        assert!(note.contains(" WARN]: 2 log lines are not shown"), "{note}");
        assert_eq!(last, "e\n");
    }

    #[test]
    fn a_gap_is_said_without_a_later_line() {
        let queue = LogQueue::new(1);
        queue.push(b"a\n");
        queue.push(b"b\n");
        assert_eq!(written(&queue), "a\n");
        assert!(written(&queue).contains(" 1 log lines are not shown"));
    }

    /// A writer that hangs holds neither the threads that log nor, past the limit, the exit.
    #[test]
    fn a_stuck_terminal_holds_nothing() {
        let queue = Arc::new(LogQueue::new(4));
        let written = Arc::clone(&queue);
        let (hung, hanging) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let writer = std::thread::spawn(move || {
            written.write_all_lines(|_| {
                let _ = hung.send(());
                let _ = released.recv();
            });
        });
        queue.push(b"first\n");
        hanging.recv().expect("the writer took the line");
        for _ in 0..10_000 {
            queue.push(b"more\n");
        }
        let limit = Duration::from_millis(50);
        assert!(queue.close(limit, FLUSH_LIMIT) > 0);
        drop(release);
        writer.join().expect("writer");
    }

    /// A pseudo terminal: its controlling end, which keeps it open, and its terminal.
    #[cfg(unix)]
    fn pseudo_terminal() -> (std::os::fd::OwnedFd, std::fs::File) {
        use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("pty");
        grantpt(&master).expect("grant");
        unlockpt(&master).expect("unlock");
        let name = ptsname(&master, Vec::new()).expect("name");
        let slave = std::fs::File::options()
            .read(true)
            .write(true)
            .open(name.to_str().expect("path"))
            .expect("slave");
        (master, slave)
    }

    /// The watchdog ends the process right after the restorer: the lines that say why are
    /// on the terminal by then.
    #[cfg(unix)]
    #[test]
    fn the_restorer_writes_the_queued_lines_before_it_returns() {
        let (_master, slave) = pseudo_terminal();
        let console = Console {
            saved: Arc::new(Saved::of(slave.into()).expect("saved")),
            closing: Arc::default(),
            queue: Arc::new(LogQueue::new(100)),
        };
        console.queue.push(b"why the server ends\n");
        let shown = Arc::new(Mutex::new(String::new()));
        let (written, into) = (Arc::clone(&console.queue), Arc::clone(&shown));
        std::thread::spawn(move || {
            written.write_all_lines(|text| {
                // A writer that has not got to the line when the halt comes.
                std::thread::sleep(Duration::from_millis(200));
                into.lock().expect("shown").push_str(&text);
            });
        });

        console.restorer()();

        assert_eq!(*shown.lock().expect("shown"), "why the server ends\n");
    }

    /// A terminal that takes nothing holds the watchdog's exit for about a second only.
    #[cfg(unix)]
    #[test]
    fn the_restorer_gives_a_stuck_terminal_up_quickly() {
        let (_master, slave) = pseudo_terminal();
        let console = Console {
            saved: Arc::new(Saved::of(slave.into()).expect("saved")),
            closing: Arc::default(),
            queue: Arc::new(LogQueue::new(100)),
        };
        console.queue.push(b"never taken\n");
        let start = Instant::now();

        console.restorer()();

        let took = start.elapsed();
        assert!(took < STALL_LIMIT, "{took:?}");
    }

    /// The panic text is printed on the terminal as it was, and a panic the server survives
    /// leaves the editor's settings.
    #[cfg(unix)]
    #[test]
    fn a_panic_text_is_printed_on_the_restored_terminal() {
        use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};

        let (_master, slave) = pseudo_terminal();
        let settings = |file: &std::fs::File| format!("{:?}", tcgetattr(file).expect("settings"));
        let before = settings(&slave);
        let saved = Saved::of(slave.try_clone().expect("copy").into()).expect("saved");
        let mut raw = tcgetattr(&slave).expect("settings");
        raw.make_raw();
        tcsetattr(&slave, OptionalActions::Now, &raw).expect("raw");
        let editing = settings(&slave);
        assert_ne!(before, editing);

        let seen = Arc::new(Mutex::new(String::new()));
        let (at_print, terminal) = (Arc::clone(&seen), slave.try_clone().expect("copy"));
        let original = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |_| {
            *at_print.lock().expect("seen") =
                format!("{:?}", tcgetattr(&terminal).expect("settings"));
        }));
        restore_before_panic_text(&Arc::new(saved));
        let panicked = std::thread::spawn(|| panic!("on purpose")).join();
        std::panic::set_hook(original);

        assert!(panicked.is_err());
        assert_eq!(*seen.lock().expect("seen"), before);
        assert_eq!(settings(&slave), editing);
    }

    #[test]
    fn closing_waits_for_the_queued_lines() {
        let queue = Arc::new(LogQueue::new(100));
        for _ in 0..50 {
            queue.push(b"line\n");
        }
        let shown = Arc::new(Mutex::new(String::new()));
        let (written, into) = (Arc::clone(&queue), Arc::clone(&shown));
        let writer = std::thread::spawn(move || {
            written.write_all_lines(|text| {
                std::thread::sleep(Duration::from_millis(20));
                into.lock().expect("shown").push_str(&text);
            });
        });
        assert_eq!(queue.close(FLUSH_LIMIT, FLUSH_LIMIT), 0);
        assert_eq!(shown.lock().expect("shown").lines().count(), 50);
        writer.join().expect("writer");
    }

    /// Ten writes of one line each, `each` apart.
    fn slow_writer(each: Duration) -> (Arc<LogQueue>, std::thread::JoinHandle<()>) {
        let queue = Arc::new(LogQueue::new(100));
        for _ in 0..10 {
            queue.push("x".repeat(BATCH_BYTES).as_bytes());
        }
        let written = Arc::clone(&queue);
        let writer = std::thread::spawn(move || {
            written.write_all_lines(|_| std::thread::sleep(each));
        });
        (queue, writer)
    }

    #[test]
    fn closing_goes_on_while_a_slow_terminal_takes_lines() {
        // 1.5 s in all, more than the limit for a stall.
        let (queue, writer) = slow_writer(Duration::from_millis(150));
        assert_eq!(queue.close(Duration::from_secs(1), FLUSH_LIMIT), 0);
        writer.join().expect("writer");
    }

    #[test]
    fn closing_counts_the_lines_that_the_total_limit_leaves() {
        let (queue, writer) = slow_writer(Duration::from_millis(200));
        let missing = queue.close(Duration::from_secs(1), Duration::from_millis(500));
        assert!((1..=10).contains(&missing), "{missing}");
        writer.join().expect("writer");
    }
}
