//! The world's `session.lock` (R50): one server per world folder.
//!
//! Vanilla (`DirectoryLock`) and Paper hold an exclusive lock on `<world>/session.lock` for the
//! whole life of the server, so two servers never write the same world. Plank takes a lock
//! that conflicts with theirs (answer7):
//!
//! * on Unix, a POSIX record lock over the whole file (`fcntl(F_SETLK)`, write lock, start 0,
//!   length 0), which is exactly what Java's `FileChannel.tryLock` takes there. std's
//!   `File::try_lock` uses `flock`, which does not conflict with POSIX locks on Linux, so a
//!   Paper server and Plank would both open the world;
//! * on Windows, `LockFileEx` over the whole file (std's `File::try_lock`), which overlaps the
//!   range Java locks.
//!
//! POSIX locks belong to the *process*: they never conflict within one process, and closing
//! *any* descriptor of the file drops them. A process-wide registry of locked world folders
//! emulates the JDK's `FileLockTable`: a second acquire in the same process fails before the
//! file is opened again, so the held lock is never lost to a stray `close`. The registry is the
//! only global mutable state of the adapter (ADR 0009).
//!
//! The file is opened without truncation, locked, and then stamped with vanilla's content,
//! `E2 98 83` (a UTF-8 snowman), through the locked handle. It is never deleted: vanilla and
//! Paper leave it in place too.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::error::LockError;

/// The lock file's name (vanilla `LevelResource.LOCK_FILE`).
const LOCK_FILE: &str = "session.lock";

/// What vanilla writes at the start of the lock file (`DirectoryLock.SNOWMAN`).
const SNOWMAN: [u8; 3] = [0xE2, 0x98, 0x83];

/// The canonical paths of the world folders this process has locked.
static REGISTRY: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// The registry, recovered if a thread panicked while holding it: the set itself is always
/// consistent (every operation on it is a single insert or remove).
fn registry() -> MutexGuard<'static, BTreeSet<PathBuf>> {
    REGISTRY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A held `session.lock`; dropping it releases the lock.
#[derive(Debug)]
pub struct SessionLock {
    /// The locked file; `None` only while dropping. Closing it releases the OS lock.
    file: Option<File>,
    /// The canonical world folder, the registry key.
    key: PathBuf,
    /// The lock file's absolute path, for messages.
    path: PathBuf,
}

impl SessionLock {
    /// Takes the lock of the world in `world_dir`, which must exist (R50).
    ///
    /// Fails with [`LockError::AlreadyLocked`] when another process, or this one through any
    /// spelling of the same folder, holds it, and with [`LockError::Io`] when the folder or the
    /// file cannot be resolved, opened, locked or written.
    pub fn acquire(world_dir: &Path) -> Result<Self, LockError> {
        let path = std::path::absolute(world_dir)
            .unwrap_or_else(|_| world_dir.to_path_buf())
            .join(LOCK_FILE);
        let key = fs::canonicalize(world_dir).map_err(|source| LockError::Io {
            path: path.clone(),
            source,
        })?;
        // Registering before opening matters on Unix: opening and closing the file of a lock
        // this process already holds would release that lock.
        if !registry().insert(key.clone()) {
            return Err(LockError::AlreadyLocked(path));
        }
        match lock_file(&key.join(LOCK_FILE), &path) {
            Ok(file) => Ok(Self {
                file: Some(file),
                key,
                path,
            }),
            Err(error) => {
                registry().remove(&key);
                Err(error)
            }
        }
    }

    /// The lock file's absolute path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SessionLock {
    fn drop(&mut self) {
        // Close first, so the OS lock is gone before another acquire in this process can pass
        // the registry.
        drop(self.file.take());
        registry().remove(&self.key);
    }
}

/// Opens (creating it if needed, never truncating), locks and stamps the lock file at
/// `file_path`; `path` names it in errors.
fn lock_file(file_path: &Path, path: &Path) -> Result<File, LockError> {
    let io_error = |source| LockError::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(file_path)
        .map_err(io_error)?;
    // Lock before writing: on Windows a locked range cannot be written through another handle,
    // and a world held by another server must not have its lock file rewritten.
    match try_lock(&file) {
        Ok(true) => {}
        Ok(false) => return Err(LockError::AlreadyLocked(path.to_path_buf())),
        Err(source) => return Err(io_error(source)),
    }
    // The handle was just opened, so it writes at offset 0, as vanilla does.
    file.write_all(&SNOWMAN)
        .and_then(|()| file.sync_all())
        .map_err(io_error)?;
    Ok(file)
}

/// Takes a POSIX write lock over the whole file without waiting: `Ok(false)` when another
/// process holds a conflicting lock (`EAGAIN` or `EACCES`, as the JDK maps them).
#[cfg(unix)]
fn try_lock(file: &File) -> io::Result<bool> {
    use rustix::fs::{FlockOperation, fcntl_lock};
    use rustix::io::Errno;

    match fcntl_lock(file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        Err(error) if error == Errno::AGAIN || error == Errno::ACCESS => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Takes an exclusive lock over the whole file without waiting (`LockFileEx` on Windows):
/// `Ok(false)` when another handle holds it.
#[cfg(not(unix))]
fn try_lock(file: &File) -> io::Result<bool> {
    /// `ERROR_LOCK_VIOLATION`, which std maps to `WouldBlock`; matched as well in case a future
    /// std reports it raw.
    const ERROR_LOCK_VIOLATION: i32 = 33;

    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(fs::TryLockError::WouldBlock) => Ok(false),
        Err(fs::TryLockError::Error(error))
            if cfg!(windows) && error.raw_os_error() == Some(ERROR_LOCK_VIOLATION) =>
        {
            Ok(false)
        }
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registered(dir: &Path) -> bool {
        let key = fs::canonicalize(dir).unwrap();
        registry().contains(&key)
    }

    #[test]
    fn a_second_acquire_in_the_same_process_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let lock = SessionLock::acquire(dir.path()).unwrap();
        assert!(registered(dir.path()));
        assert_eq!(
            lock.path(),
            std::path::absolute(dir.path())
                .unwrap()
                .join("session.lock")
        );

        let error = SessionLock::acquire(dir.path()).unwrap_err();
        assert!(matches!(error, LockError::AlreadyLocked(_)), "{error:?}");
        assert_eq!(
            error.to_string(),
            format!(
                "{}: already locked (possibly by other Minecraft instance?)",
                lock.path().display()
            )
        );
        // The failed attempt did not unregister the holder.
        assert!(registered(dir.path()));
        drop(lock);
        assert!(!registered(dir.path()));
    }

    #[test]
    fn other_spellings_of_the_folder_are_the_same_world() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        let _lock = SessionLock::acquire(dir.path()).unwrap();
        for spelling in [
            dir.path().join("."),
            dir.path().join("sub").join(".."),
            dir.path().join("sub").join("..").join("."),
        ] {
            let error = SessionLock::acquire(&spelling).unwrap_err();
            assert!(
                matches!(error, LockError::AlreadyLocked(_)),
                "{}: {error:?}",
                spelling.display()
            );
        }
    }

    #[test]
    fn the_lock_can_be_taken_again_after_it_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..3 {
            let lock = SessionLock::acquire(dir.path()).unwrap();
            drop(lock);
        }
        assert!(!registered(dir.path()));
    }

    #[test]
    fn the_file_is_stamped_without_truncation_and_never_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("session.lock");

        // A new file holds exactly the snowman.
        drop(SessionLock::acquire(dir.path()).unwrap());
        assert_eq!(fs::read(&file).unwrap(), SNOWMAN);

        // An existing longer file keeps its tail (vanilla opens without TRUNCATE_EXISTING). The
        // bytes are read only after the lock is dropped: on Windows a locked range cannot be
        // read through another handle, and on Unix closing another descriptor would drop the
        // lock.
        fs::write(&file, b"XXXXXXXX").unwrap();
        let lock = SessionLock::acquire(dir.path()).unwrap();
        drop(lock);
        assert_eq!(fs::read(&file).unwrap(), b"\xE2\x98\x83XXXXX");
    }

    #[test]
    fn a_missing_folder_is_an_io_error_and_registers_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let error = SessionLock::acquire(&missing).unwrap_err();
        match &error {
            LockError::Io { path, source } => {
                assert_eq!(source.kind(), io::ErrorKind::NotFound);
                assert!(path.ends_with(Path::new("missing").join("session.lock")));
            }
            other @ LockError::AlreadyLocked(_) => panic!("unexpected {other:?}"),
        }
        assert!(!missing.exists());
    }

    #[test]
    fn a_folder_at_the_lock_path_is_an_io_error_and_unregisters() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("session.lock")).unwrap();
        let error = SessionLock::acquire(dir.path()).unwrap_err();
        assert!(matches!(error, LockError::Io { .. }), "{error:?}");
        assert!(!registered(dir.path()));
        // The folder is left alone.
        assert!(dir.path().join("session.lock").is_dir());
    }

    #[test]
    fn a_poisoned_registry_is_recovered() {
        let dir = tempfile::tempdir().unwrap();
        let poisoner = std::thread::spawn(|| {
            let _guard = REGISTRY.lock();
            panic!("poison the registry");
        });
        assert!(poisoner.join().is_err());
        let lock = SessionLock::acquire(dir.path()).unwrap();
        assert!(registered(dir.path()));
        drop(lock);
        assert!(!registered(dir.path()));
    }
}
