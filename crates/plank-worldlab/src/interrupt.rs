//! Cleanup when the process is interrupted.
//!
//! On Windows, Ctrl+C, Ctrl+Break and closing the console end a process without unwinding,
//! so `Drop` never runs; on Unix the same holds for SIGINT, SIGTERM and SIGHUP. The `worldlab`
//! binary calls [`install`] first: a helper thread waits for those signals, then removes every
//! container still registered here and exits with status 130.
//!
//! What this cannot catch (a forced kill, e.g. `TerminateProcess` or SIGKILL) is handled by
//! the owner labels of the containers: the next [`crate::paper::PaperContainer::start`] removes
//! containers whose owner process is gone, `worldlab paper-cleanup` removes the rest, and an
//! orphaned server stops itself after two hours without players (itzg autostop).
//!
//! Registration is cheap and process-wide; library users that do not call [`install`] simply
//! keep the default behaviour.

use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::{Context, Result};

/// Exit status after an interrupt (128 + SIGINT, as shells report it).
pub const EXIT_INTERRUPTED: i32 = 130;

/// What must be undone if the process is interrupted.
struct Resources {
    /// Running containers: `(id, name)`.
    containers: Vec<(String, String)>,
}

static RESOURCES: Mutex<Resources> = Mutex::new(Resources {
    containers: Vec::new(),
});

fn resources() -> MutexGuard<'static, Resources> {
    RESOURCES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts the helper thread that cleans up and exits on an interrupt (see module docs).
pub fn install() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("creating the interrupt runtime")?;
    // Register the handlers before returning, so an early Ctrl+C is not lost.
    let signals = runtime.block_on(async { Signals::new() })?;
    std::thread::Builder::new()
        .name("worldlab-interrupt".to_owned())
        .spawn(move || {
            runtime.block_on(signals.wait());
            eprintln!("\n[worldlab] interrupted: cleaning up");
            for line in cleanup() {
                eprintln!("[worldlab] {line}");
            }
            std::process::exit(EXIT_INTERRUPTED);
        })
        .context("starting the interrupt thread")?;
    Ok(())
}

/// Undoes everything registered: removes the containers. Returns what was done (for the
/// terminal). Used by the interrupt thread.
pub fn cleanup() -> Vec<String> {
    let containers = std::mem::take(&mut resources().containers);
    undo(containers)
}

/// Removes `containers`.
fn undo(containers: Vec<(String, String)>) -> Vec<String> {
    containers
        .into_iter()
        .map(|(id, name)| match crate::paper::remove_owned(&id) {
            Ok(()) => format!("removed container {name}"),
            Err(e) => format!("removing container {name} failed: {e:#}"),
        })
        .collect()
}

/// A container to remove on an interrupt.
pub(crate) fn register_container(id: &str, name: &str) {
    resources()
        .containers
        .push((id.to_owned(), name.to_owned()));
}

/// The container is gone (or deliberately kept).
pub(crate) fn unregister_container(id: &str) {
    resources().containers.retain(|(known, _)| known != id);
}

/// The registered container ids (tests).
#[cfg(test)]
fn registered() -> Vec<String> {
    resources()
        .containers
        .iter()
        .map(|(id, _)| id.clone())
        .collect()
}

/// The signal listeners.
struct Signals {
    #[cfg(windows)]
    listeners: (
        tokio::signal::windows::CtrlC,
        tokio::signal::windows::CtrlBreak,
        tokio::signal::windows::CtrlClose,
    ),
    #[cfg(unix)]
    listeners: (
        tokio::signal::unix::Signal,
        tokio::signal::unix::Signal,
        tokio::signal::unix::Signal,
    ),
}

impl Signals {
    /// Registers the listeners (inside a runtime).
    #[cfg(windows)]
    fn new() -> Result<Self> {
        use tokio::signal::windows;
        Ok(Self {
            listeners: (
                windows::ctrl_c().context("listening for Ctrl+C")?,
                windows::ctrl_break().context("listening for Ctrl+Break")?,
                windows::ctrl_close().context("listening for the console closing")?,
            ),
        })
    }

    /// Registers the listeners (inside a runtime).
    #[cfg(unix)]
    fn new() -> Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            listeners: (
                signal(SignalKind::interrupt()).context("listening for SIGINT")?,
                signal(SignalKind::terminate()).context("listening for SIGTERM")?,
                signal(SignalKind::hangup()).context("listening for SIGHUP")?,
            ),
        })
    }

    /// Waits for the first signal.
    async fn wait(mut self) {
        let (a, b, c) = &mut self.listeners;
        tokio::select! {
            _ = a.recv() => {}
            _ = b.recv() => {}
            _ = c.recv() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registrations_come_and_go() {
        register_container("worldlab-test-abc123", "plank-worldlab-test-1");
        register_container("worldlab-test-def456", "plank-worldlab-test-2");
        assert!(registered().contains(&"worldlab-test-abc123".to_owned()));
        unregister_container("worldlab-test-abc123");
        let ids = registered();
        assert!(!ids.contains(&"worldlab-test-abc123".to_owned()));
        assert!(ids.contains(&"worldlab-test-def456".to_owned()));
        unregister_container("worldlab-test-def456");
    }

    #[test]
    fn undo_without_containers_does_nothing() {
        assert!(undo(Vec::new()).is_empty());
    }
}
