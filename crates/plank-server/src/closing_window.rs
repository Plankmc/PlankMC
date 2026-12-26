//! On Windows a double click gives the program a console window of its own, which closes
//! the moment the program ends. After an error, or a EULA that was not accepted, the program
//! waits for Enter first, so that the text can be read.
//!
//! A service wrapper or a task scheduler can give a program a console of its own that nobody
//! sees: there is no wait in the services' session, and no wait is longer than [`LIMIT`].
//!
//! [`Closing::hold`] is the last thing `main` does: the world is saved, its lock released,
//! the log file closed and the terminal put back by then. The watchdog's halt and a panic
//! of the main thread end the process without it.

use std::io::{self, BufRead, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// What the user is asked.
const PROMPT: &str = "Press Enter to close this window (it closes by itself in 5 minutes)";

/// The longest wait after the question.
const LIMIT: Duration = Duration::from_mins(5);

/// Lines that arrive within this time of each other were typed before the question.
const QUIET: Duration = Duration::from_millis(300);

/// Input that never pauses does not put the question off for longer than this.
const DRAIN_LIMIT: Duration = Duration::from_secs(5);

/// What the decision to wait rests on.
#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)] // independent facts, each one its own yes or no
struct Facts {
    /// The program ends with an error.
    error: bool,
    /// The program ends without an error, with a text that must be read.
    unread: bool,
    /// Windows, and the session of the services, where nobody sees a window, or a session
    /// that cannot be told.
    service: bool,
    /// Windows, and no other process shares the console.
    alone: bool,
    input_terminal: bool,
    output_terminal: bool,
    /// The program was asked to stop: Ctrl+C, Ctrl+Break, a closing window or a shutdown.
    interrupted: bool,
}

/// Whether the program waits for Enter before it ends.
fn waits(facts: Facts) -> bool {
    (facts.error || facts.unread)
        && facts.alone
        && !facts.service
        && facts.input_terminal
        && facts.output_terminal
        && !facts.interrupted
}

/// What ends or moves on the wait.
#[derive(Debug)]
enum Key {
    /// A line was entered.
    Line,
    /// The program was asked to stop.
    Stop,
    /// A console reader ended.
    Gone,
    /// The input ended.
    End,
}

/// How the run went, and the way to the console's lines. Clones share it.
#[derive(Clone)]
pub struct Closing {
    shared: Arc<Shared>,
}

struct Shared {
    failed: AtomicBool,
    kept_open: AtomicBool,
    interrupted: AtomicBool,
    waiting: AtomicBool,
    /// The threads that read the console.
    readers: AtomicUsize,
    keys: Sender<Key>,
    received: Mutex<Receiver<Key>>,
}

/// Held by a thread that reads the console, for as long as it does.
pub struct Reader {
    closing: Closing,
}

impl Drop for Reader {
    fn drop(&mut self) {
        let shared = &self.closing.shared;
        shared.readers.fetch_sub(1, Ordering::SeqCst);
        let _ = shared.keys.send(Key::Gone);
    }
}

impl Closing {
    pub fn new() -> Self {
        let (keys, received) = channel();
        Self {
            shared: Arc::new(Shared {
                failed: AtomicBool::new(false),
                kept_open: AtomicBool::new(false),
                interrupted: AtomicBool::new(false),
                waiting: AtomicBool::new(false),
                readers: AtomicUsize::new(0),
                keys,
                received: Mutex::new(received),
            }),
        }
    }

    /// The program will end with an error.
    pub fn failed(&self) {
        self.shared.failed.store(true, Ordering::SeqCst);
    }

    /// The program ends without an error, and its text must be read all the same.
    pub fn keep_open(&self) {
        self.shared.kept_open.store(true, Ordering::SeqCst);
    }

    /// The program was asked to stop: it does not wait, and a wait ends.
    pub fn interrupted(&self) {
        self.shared.interrupted.store(true, Ordering::SeqCst);
        let _ = self.shared.keys.send(Key::Stop);
    }

    /// Registers a thread that reads the console.
    pub fn reader(&self) -> Reader {
        self.shared.readers.fetch_add(1, Ordering::SeqCst);
        Reader {
            closing: self.clone(),
        }
    }

    /// A console reader has a line. Returns whether the program is waiting to close, and
    /// the line is then no command.
    pub fn line(&self) -> bool {
        let waiting = self.shared.waiting.load(Ordering::SeqCst);
        if waiting {
            let _ = self.shared.keys.send(Key::Line);
        }
        waiting
    }

    /// Waits for Enter where the window would otherwise take a text with it.
    pub fn hold(&self) {
        let facts = Facts {
            error: self.shared.failed.load(Ordering::SeqCst),
            unread: self.shared.kept_open.load(Ordering::SeqCst),
            service: in_service_session(),
            alone: alone_in_console(),
            input_terminal: io::stdin().is_terminal(),
            output_terminal: io::stdout().is_terminal() && io::stderr().is_terminal(),
            interrupted: self.shared.interrupted.load(Ordering::SeqCst),
        };
        if waits(facts) {
            self.wait(&mut io::stdout(), LIMIT, || {
                let mut line = Vec::new();
                matches!(io::stdin().lock().read_until(b'\n', &mut line), Ok(1..))
            });
        }
    }

    /// Asks and returns at the next line, or after `limit`. `read_line` waits for a line and
    /// says whether there was one; it is used only while no console reader is left.
    fn wait(
        &self,
        output: &mut dyn Write,
        limit: Duration,
        read_line: impl Fn() -> bool + Clone + Send + 'static,
    ) {
        let shared = &self.shared;
        let received = shared
            .received
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        shared.waiting.store(true, Ordering::SeqCst);
        let mut reading = false;
        let mut read_when_nobody_does = || {
            if reading || shared.readers.load(Ordering::SeqCst) > 0 {
                return;
            }
            let (keys, read_line) = (shared.keys.clone(), read_line.clone());
            reading = std::thread::Builder::new()
                .name("Closing window reader".into())
                .spawn(move || {
                    while read_line() {
                        if keys.send(Key::Line).is_err() {
                            return;
                        }
                    }
                    let _ = keys.send(Key::End);
                })
                .is_ok();
            if !reading {
                let _ = shared.keys.send(Key::End);
            }
        };
        read_when_nobody_does();
        // What was typed before the question does not answer it.
        let started = Instant::now();
        loop {
            match received.recv_timeout(QUIET) {
                Ok(Key::Line) if started.elapsed() < DRAIN_LIMIT => {}
                Ok(Key::Line) | Err(RecvTimeoutError::Timeout) => break,
                Ok(Key::Gone) => read_when_nobody_does(),
                Ok(Key::Stop | Key::End) | Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if writeln!(output, "{PROMPT}")
            .and_then(|()| output.flush())
            .is_err()
        {
            return;
        }
        let asked = Instant::now();
        while let Ok(Key::Gone) = received.recv_timeout(limit.saturating_sub(asked.elapsed())) {
            read_when_nobody_does();
        }
    }
}

/// Whether this process is the only one on its console, as after a double click.
#[cfg(windows)]
#[allow(unsafe_code)] // one read-only system call that no dependency wraps
fn alone_in_console() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleProcessList(process_list: *mut u32, process_count: u32) -> u32;
    }
    let mut ids = [0_u32; 2];
    // SAFETY: the call writes at most `process_count` ids into the array, which holds that
    // many; with more processes it writes none and returns their number.
    let processes = unsafe { GetConsoleProcessList(ids.as_mut_ptr(), 2) };
    processes == 1
}

#[cfg(not(windows))]
fn alone_in_console() -> bool {
    false
}

/// Whether this process runs in session 0, the services' own. A session that cannot be told
/// counts as that one. A console there is one that nobody sees.
#[cfg(windows)]
#[allow(unsafe_code)] // one read-only system call that no dependency wraps
pub fn in_service_session() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ProcessIdToSessionId(process_id: u32, session_id: *mut u32) -> i32;
    }
    let mut session = 0_u32;
    // SAFETY: the call writes one id through the pointer, which is valid for that write.
    let found = unsafe { ProcessIdToSessionId(std::process::id(), &raw mut session) };
    found == 0 || session == 0
}

#[cfg(not(windows))]
pub fn in_service_session() -> bool {
    false
}

#[cfg(test)]
pub mod tests {
    use std::sync::mpsc::{SyncSender, sync_channel};

    use super::*;

    const DOUBLE_CLICK_ERROR: Facts = Facts {
        error: true,
        unread: false,
        service: false,
        alone: true,
        input_terminal: true,
        output_terminal: true,
        interrupted: false,
    };

    /// How long a test waits for what should happen.
    const PATIENCE: Duration = Duration::from_secs(10);

    #[test]
    fn an_error_in_a_window_of_its_own_waits() {
        assert!(waits(DOUBLE_CLICK_ERROR));
    }

    #[test]
    fn a_text_that_must_be_read_waits_without_an_error() {
        assert!(waits(Facts {
            error: false,
            unread: true,
            ..DOUBLE_CLICK_ERROR
        }));
    }

    #[test]
    fn nothing_else_waits() {
        let ok = DOUBLE_CLICK_ERROR;
        for (case, facts) in [
            ("a normal stop", Facts { error: false, ..ok }),
            ("a shared console", Facts { alone: false, ..ok }),
            (
                "a service",
                Facts {
                    service: true,
                    ..ok
                },
            ),
            (
                "a service with a text to read",
                Facts {
                    error: false,
                    unread: true,
                    service: true,
                    ..ok
                },
            ),
            (
                "redirected input",
                Facts {
                    input_terminal: false,
                    ..ok
                },
            ),
            (
                "redirected output",
                Facts {
                    output_terminal: false,
                    ..ok
                },
            ),
            (
                "after Ctrl+C",
                Facts {
                    interrupted: true,
                    ..ok
                },
            ),
        ] {
            assert!(!waits(facts), "{case}");
        }
    }

    /// The output of a wait, which tells when the question was shown.
    struct Shown(SyncSender<String>);

    impl Write for Shown {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let _ = self.0.try_send(String::from_utf8_lossy(bytes).into_owned());
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Runs the wait of `closing` on a thread of its own. Returns what it shows and a
    /// channel that gets a message when it returns.
    pub fn waiting(
        closing: &Closing,
        read_line: impl Fn() -> bool + Clone + Send + 'static,
    ) -> (Receiver<String>, Receiver<()>) {
        waiting_for(closing, LIMIT, read_line)
    }

    fn waiting_for(
        closing: &Closing,
        limit: Duration,
        read_line: impl Fn() -> bool + Clone + Send + 'static,
    ) -> (Receiver<String>, Receiver<()>) {
        let (shown_in, shown) = sync_channel(16);
        let (done_in, done) = channel();
        let closing = closing.clone();
        std::thread::spawn(move || {
            closing.wait(&mut Shown(shown_in), limit, read_line);
            let _ = done_in.send(());
        });
        (shown, done)
    }

    /// Console input fed by a test; it ends when the sender is dropped.
    fn typed() -> (Sender<()>, impl Fn() -> bool + Clone + Send + 'static) {
        let (input, lines) = channel::<()>();
        let lines = Arc::new(Mutex::new(lines));
        (input, move || lines.lock().is_ok_and(|l| l.recv().is_ok()))
    }

    #[test]
    fn a_window_nobody_answers_closes_after_the_limit() {
        let closing = Closing::new();
        let _reader = closing.reader();
        let limit = QUIET * 2;
        let (shown, done) = waiting_for(&closing, limit, || false);
        let question = shown.recv_timeout(PATIENCE).expect("asked");
        assert!(question.contains("in 5 minutes"), "{question}");
        let asked = Instant::now();
        done.recv_timeout(PATIENCE).expect("closes");
        assert!(asked.elapsed() >= limit / 2, "closed at once");
    }

    #[test]
    fn a_line_typed_before_the_question_does_not_answer_it() {
        let (input, read_line) = typed();
        input.send(()).expect("typed ahead");
        let (shown, done) = waiting(&Closing::new(), read_line);
        let question = shown.recv_timeout(PATIENCE).expect("asked");
        assert!(question.contains(PROMPT), "{question}");
        assert!(done.recv_timeout(QUIET * 2).is_err(), "answered already");
        input.send(()).expect("Enter");
        done.recv_timeout(PATIENCE).expect("closes");
    }

    #[test]
    fn the_console_reader_s_line_closes_and_is_no_command() {
        let closing = Closing::new();
        let reader = closing.reader();
        assert!(!closing.line(), "a command while the server runs");
        let (shown, done) = waiting(&closing, || panic!("a reader is there"));
        shown.recv_timeout(PATIENCE).expect("asked");
        assert!(closing.line());
        done.recv_timeout(PATIENCE).expect("closes");
        drop(reader);
    }

    #[test]
    fn a_reader_that_ends_during_the_wait_is_replaced() {
        let closing = Closing::new();
        let reader = closing.reader();
        let (input, read_line) = typed();
        let (shown, done) = waiting(&closing, read_line);
        shown.recv_timeout(PATIENCE).expect("asked");
        drop(reader);
        input.send(()).expect("Enter");
        done.recv_timeout(PATIENCE).expect("closes");
    }

    #[test]
    fn a_stop_signal_and_the_end_of_the_input_end_the_wait() {
        let closing = Closing::new();
        let _reader = closing.reader();
        let (shown, done) = waiting(&closing, || false);
        shown.recv_timeout(PATIENCE).expect("asked");
        closing.interrupted();
        done.recv_timeout(PATIENCE).expect("closes at a signal");

        let (_shown, done) = waiting(&Closing::new(), || false);
        done.recv_timeout(PATIENCE).expect("closes without input");
    }
}
