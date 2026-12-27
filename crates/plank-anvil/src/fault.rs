//! Fault injection for tests (hidden from the documentation; `None` in production).
//!
//! The storage workers consult an optional [`FaultHook`] before each chunk load, chunk save
//! and meta job, so tests can make any of them fail with an I/O error or panic, on every
//! platform, without permission tricks. The hook is always compiled rather than behind a
//! cargo feature: feature unification in `--workspace` builds would otherwise change public
//! structs from one build to the next (decision 42).

use std::io;

use plank_ports::ChunkKey;

/// Decides, before each storage job, whether it runs normally or fails.
pub trait FaultHook: Send + Sync + std::fmt::Debug {
    /// Called on a storage worker thread right before the job at `point`.
    fn before(&self, point: FaultPoint) -> FaultAction;

    /// The free bytes a low disk space check is to see, in place of the disk's own.
    fn free_space(&self) -> Option<u64> {
        None
    }
}

/// A place where a fault can be injected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaultPoint {
    /// Reading a chunk from its region file.
    ChunkLoad(ChunkKey),
    /// Writing a chunk to its region file.
    ChunkSave(ChunkKey),
    /// A job of the meta worker (player files, level data, maps).
    Meta,
    /// Writing a chunk's entity record.
    EntitySave(ChunkKey),
    /// Writing a chunk's POI record.
    PoiSave(ChunkKey),
    /// Syncing a written region file at a flush.
    RegionSync,
    /// Putting the older copy of a chunk aside, before anything is copied.
    SetAside(ChunkKey),
    /// Clearing the older copy of a chunk, after it was copied aside.
    ClearSetAside(ChunkKey),
}

/// What the job at a [`FaultPoint`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaultAction {
    /// Run normally.
    Proceed,
    /// Panic, as a bug in the job would.
    Panic,
    /// Fail with an I/O error, as a failing disk would.
    IoError,
    /// At a save of a chunk, its entities or its points of interest: the region refuses the
    /// record as too large to store, as it does past its size limit. At any other point: an
    /// I/O error of kind [`io::ErrorKind::FileTooLarge`].
    TooLarge,
}

impl FaultAction {
    /// Applies the action: `Ok` to proceed, an injected I/O error, or a panic.
    ///
    /// # Panics
    ///
    /// On [`FaultAction::Panic`], by design: it simulates a bug inside the job.
    pub fn apply(self, point: FaultPoint) -> io::Result<()> {
        match self {
            Self::Proceed => Ok(()),
            Self::IoError => Err(io::Error::other(format!(
                "injected I/O error before {point:?}"
            ))),
            Self::TooLarge => Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!("injected too-large record before {point:?}"),
            )),
            Self::Panic => panic!("injected panic before {point:?}"),
        }
    }
}

/// Asks `hook` (if any) about `point` and applies its answer.
pub fn check(hook: Option<&dyn FaultHook>, point: FaultPoint) -> io::Result<()> {
    hook.map_or(FaultAction::Proceed, |hook| hook.before(point))
        .apply(point)
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Mutex;

    use plank_types::ChunkPos;

    use super::*;

    /// Fails saves of one chunk, panics on meta jobs, records every point.
    #[derive(Debug, Default)]
    struct Script {
        seen: Mutex<Vec<FaultPoint>>,
    }

    impl FaultHook for Script {
        fn before(&self, point: FaultPoint) -> FaultAction {
            self.seen.lock().unwrap().push(point);
            match point {
                FaultPoint::ChunkSave(key) if key.pos == ChunkPos::new(1, 1) => {
                    FaultAction::IoError
                }
                FaultPoint::Meta => FaultAction::Panic,
                _ => FaultAction::Proceed,
            }
        }
    }

    #[test]
    fn hooks_decide_per_point() {
        let script = Script::default();
        let hook: Option<&dyn FaultHook> = Some(&script);
        let other = ChunkKey::overworld(ChunkPos::new(0, 0));
        let failing = ChunkKey::overworld(ChunkPos::new(1, 1));

        assert!(check(hook, FaultPoint::ChunkLoad(failing)).is_ok());
        assert!(check(hook, FaultPoint::ChunkSave(other)).is_ok());
        let error = check(hook, FaultPoint::ChunkSave(failing)).unwrap_err();
        assert!(error.to_string().contains("injected I/O error"));
        assert!(catch_unwind(AssertUnwindSafe(|| check(hook, FaultPoint::Meta))).is_err());
        assert_eq!(script.seen.lock().unwrap().len(), 4);

        // Without a hook everything proceeds.
        assert!(check(None, FaultPoint::Meta).is_ok());
    }
}
