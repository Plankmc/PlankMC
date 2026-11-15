//! The world lock across processes (R50), on every platform: a lock held by this process
//! refuses another process, and the other way round.
//!
//! The other process is this test binary run again with `PLANK_LOCK_CHILD=<world folder>`, so
//! it takes the lock with exactly the code under test. Its entry point is the
//! [`lock_child`] "test", which does nothing in a normal run. The child reports through files
//! in a separate folder: `probe` mode tries the lock once and records the outcome; `hold` mode
//! takes the lock, records `held`, and keeps it until its stdin is closed.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use plank_anvil::{LockError, SessionLock};

/// The world folder the child locks; set only in the child.
const CHILD_ENV: &str = "PLANK_LOCK_CHILD";
/// `probe` or `hold`.
const MODE_ENV: &str = "PLANK_LOCK_CHILD_MODE";
/// The file the child writes its outcome to.
const RESULT_ENV: &str = "PLANK_LOCK_CHILD_RESULT";

/// How long a child may take to start and report (process start-up can be slow on CI).
const CHILD_TIMEOUT: Duration = Duration::from_secs(120);

/// Not a test of its own: the child process's entry point (see the module docs).
#[test]
fn lock_child() {
    let Ok(world) = std::env::var(CHILD_ENV) else {
        return;
    };
    let mode = std::env::var(MODE_ENV).unwrap();
    let result = PathBuf::from(std::env::var(RESULT_ENV).unwrap());
    let outcome = SessionLock::acquire(Path::new(&world));
    let text = match &outcome {
        Ok(_) if mode == "hold" => "held".to_owned(),
        Ok(_) => "acquired".to_owned(),
        Err(LockError::AlreadyLocked(_)) => "already-locked".to_owned(),
        Err(error) => format!("error: {error}"),
    };
    report(&result, &text);
    if mode == "hold" && outcome.is_ok() {
        // Keep the lock until the parent closes our stdin.
        let mut sink = Vec::new();
        let _ = std::io::stdin().read_to_end(&mut sink);
    }
    drop(outcome);
}

/// Writes the outcome atomically, so the parent never reads a partial file.
fn report(result: &Path, text: &str) {
    let temp = result.with_extension("tmp");
    fs::write(&temp, text).unwrap();
    fs::rename(&temp, result).unwrap();
}

/// Starts this binary as a lock child for `world` in `mode`, reporting to `result`.
fn spawn_child(world: &Path, mode: &str, result: &Path) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["lock_child", "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD_ENV, world)
        .env(MODE_ENV, mode)
        .env(RESULT_ENV, result)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap()
}

/// Waits for the child's report.
fn wait_for_report(result: &Path, child: &mut Child) -> String {
    let start = Instant::now();
    loop {
        if let Ok(text) = fs::read_to_string(result) {
            return text;
        }
        if let Some(status) = child.try_wait().unwrap() {
            // It may have reported just before exiting.
            if let Ok(text) = fs::read_to_string(result) {
                return text;
            }
            panic!("the lock child exited ({status}) without reporting");
        }
        assert!(
            start.elapsed() < CHILD_TIMEOUT,
            "the lock child did not report within {CHILD_TIMEOUT:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Runs a probe child to completion and returns its report.
fn probe(world: &Path, reports: &Path, name: &str) -> String {
    let result = reports.join(name);
    let mut child = spawn_child(world, "probe", &result);
    let text = wait_for_report(&result, &mut child);
    drop(child.stdin.take());
    let status = child.wait().unwrap();
    assert!(status.success(), "probe child failed: {status}");
    text
}

#[test]
fn a_lock_held_here_refuses_another_process() {
    let world = tempfile::tempdir().unwrap();
    let reports = tempfile::tempdir().unwrap();

    let lock = SessionLock::acquire(world.path()).unwrap();
    assert_eq!(probe(world.path(), reports.path(), "1"), "already-locked");
    drop(lock);
    assert_eq!(probe(world.path(), reports.path(), "2"), "acquired");
    // The file stays, stamped with the snowman (read after every lock is gone).
    assert_eq!(
        fs::read(world.path().join("session.lock")).unwrap(),
        [0xE2, 0x98, 0x83]
    );
}

#[test]
fn a_lock_held_by_another_process_refuses_this_one() {
    let world = tempfile::tempdir().unwrap();
    let reports = tempfile::tempdir().unwrap();
    let result = reports.path().join("held");

    let mut holder = spawn_child(world.path(), "hold", &result);
    assert_eq!(wait_for_report(&result, &mut holder), "held");

    let error = SessionLock::acquire(world.path()).unwrap_err();
    assert!(matches!(error, LockError::AlreadyLocked(_)), "{error:?}");
    assert!(
        error
            .to_string()
            .ends_with("session.lock: already locked (possibly by other Minecraft instance?)"),
        "{error}"
    );

    // Closing the holder's stdin releases the lock; then this process can take it.
    drop(holder.stdin.take());
    let status = holder.wait().unwrap();
    assert!(status.success(), "holder child failed: {status}");
    let lock = SessionLock::acquire(world.path()).unwrap();
    drop(lock);
}

#[test]
fn in_process_spellings_and_reacquire() {
    let world = tempfile::tempdir().unwrap();
    let lock = SessionLock::acquire(world.path()).unwrap();
    let error = SessionLock::acquire(&world.path().join(".")).unwrap_err();
    assert!(matches!(error, LockError::AlreadyLocked(_)), "{error:?}");
    drop(lock);
    let again = SessionLock::acquire(&world.path().join(".")).unwrap();
    assert!(again.path().ends_with("session.lock"));
}
