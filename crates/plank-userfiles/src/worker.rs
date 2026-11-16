//! The writer thread: saves lists in submission order, coalescing a list's waiting save with
//! a newer one, through a temporary file renamed over the target.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use jiff::tz::TimeZone;
use plank_ports::{
    AdminListEntries, AdminListKind, IoCompletion, IoCompletionSink, StorageError, StorageErrorKind,
};
use tracing::{error, warn};

use crate::{codec, file_name};

/// How often a rename is attempted: on Windows a reader (an editor, an antivirus) can hold
/// the target open for a moment.
const RENAME_ATTEMPTS: u32 = 5;
/// The pause between rename attempts.
const RENAME_PAUSE: Duration = Duration::from_millis(20);

/// What the writer has to do.
#[derive(Default)]
struct Queue {
    /// The newest unwritten save of each list (indexed by [`slot`]).
    pending: [Option<AdminListEntries>; 4],
    /// Lists with a pending save, oldest first.
    order: VecDeque<AdminListKind>,
    /// The list being written right now.
    busy: Option<AdminListKind>,
    /// Set by `shutdown`: no new saves; the thread ends once the queue is empty.
    stopping: bool,
}

struct State {
    queue: Mutex<Queue>,
    changed: Condvar,
}

impl State {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The handle to the writer thread.
pub(crate) struct Writer {
    state: Arc<State>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

fn slot(kind: AdminListKind) -> usize {
    match kind {
        AdminListKind::Ops => 0,
        AdminListKind::Whitelist => 1,
        AdminListKind::BannedPlayers => 2,
        AdminListKind::BannedIps => 3,
    }
}

impl Writer {
    /// Starts the thread writing into `dir`.
    pub(crate) fn start(dir: PathBuf, zone: TimeZone, sink: Arc<dyn IoCompletionSink>) -> Self {
        let state = Arc::new(State {
            queue: Mutex::new(Queue::default()),
            changed: Condvar::new(),
        });
        let thread_state = Arc::clone(&state);
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        let thread = std::thread::Builder::new()
            .name("Plank User Files".into())
            .spawn(move || {
                tracing::dispatcher::with_default(&dispatch, || {
                    run(&thread_state, &dir, &zone, sink.as_ref());
                });
            })
            .map_err(|e| error!("Could not start the user files writer: {e}"))
            .ok();
        Self {
            state,
            thread: Mutex::new(thread),
        }
    }

    /// Queues a save (ignored once shut down).
    pub(crate) fn submit(&self, entries: AdminListEntries) {
        let kind = entries.kind();
        let mut queue = self.state.lock();
        if queue.stopping {
            return;
        }
        if queue.pending[slot(kind)].replace(entries).is_none() {
            queue.order.push_back(kind);
        }
        drop(queue);
        self.state.changed.notify_all();
    }

    /// Blocks until no save of `kind` is waiting or being written.
    pub(crate) fn wait_idle(&self, kind: AdminListKind) {
        if self.is_dead() {
            return;
        }
        let mut queue = self.state.lock();
        while queue.pending[slot(kind)].is_some() || queue.busy == Some(kind) {
            queue = self
                .state
                .changed
                .wait(queue)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Writes everything queued, then stops the thread. Idempotent.
    pub(crate) fn shutdown(&self) {
        self.state.lock().stopping = true;
        self.state.changed.notify_all();
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }

    fn is_dead(&self) -> bool {
        self.thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_none_or(JoinHandle::is_finished)
    }
}

fn run(state: &State, dir: &Path, zone: &TimeZone, sink: &dyn IoCompletionSink) {
    loop {
        let entries = {
            let mut queue = state.lock();
            loop {
                if let Some(kind) = queue.order.pop_front() {
                    queue.busy = Some(kind);
                    break queue.pending[slot(kind)].take();
                }
                if queue.stopping {
                    return;
                }
                queue = state
                    .changed
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        if let Some(entries) = entries {
            let kind = entries.kind();
            let path = dir.join(file_name(kind));
            let outcome = catch_unwind(AssertUnwindSafe(|| write_list(&path, &entries, zone)));
            let failure = match outcome {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(StorageError::new(
                    StorageErrorKind::Io,
                    format!("could not save {}: {e}", path.display()),
                )),
                Err(_) => Some(StorageError::new(
                    StorageErrorKind::Encode,
                    format!("panic while saving {}", path.display()),
                )),
            };
            if let Some(error) = failure {
                warn!("Could not save the list {}: {error}", file_name(kind));
                sink.complete(IoCompletion::AdminListSaveFailed { kind, error });
            }
        }
        state.lock().busy = None;
        state.changed.notify_all();
    }
}

/// Writes one list: a temporary file next to the target, synced, then renamed over it.
fn write_list(path: &Path, entries: &AdminListEntries, zone: &TimeZone) -> io::Result<()> {
    let text = codec::encode(entries, zone);
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = PathBuf::from(temp);
    {
        let mut file = File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    let mut attempt = 1;
    loop {
        match fs::rename(&temp, path) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < RENAME_ATTEMPTS => {
                attempt += 1;
                std::thread::sleep(RENAME_PAUSE);
            }
            Err(e) => {
                let _ = fs::remove_file(&temp);
                return Err(e);
            }
        }
    }
}
