//! The world's `session.lock` (R50): one server per world folder.
//!
//! Stub: the signature is final; the lock arrives with the level work (M3). Until then
//! acquiring always fails, so no world can be opened by accident without it.

use std::convert::Infallible;
use std::io;
use std::path::Path;

use crate::error::LockError;

/// A held `session.lock`; dropping it releases the lock.
#[derive(Debug)]
pub struct SessionLock {
    _never: Infallible,
}

impl SessionLock {
    /// Takes the lock of the world in `world_dir` (which must exist).
    pub fn acquire(world_dir: &Path) -> Result<Self, LockError> {
        Err(LockError::Io {
            path: world_dir.join("session.lock"),
            source: io::Error::new(
                io::ErrorKind::Unsupported,
                "the session lock is not implemented yet",
            ),
        })
    }
}
