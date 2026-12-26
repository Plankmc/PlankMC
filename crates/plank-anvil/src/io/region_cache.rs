//! The open region files of one chunk worker: a small LRU plus a negative cache (§3.4).
//!
//! * Regions are opened read-only for loads and reopened read-write only when a save needs
//!   them, so a region Plank only read is never created, padded or synced (R5): worlds that
//!   are only looked at stay byte-identical.
//! * At most `capacity` regions stay open; the least recently used one is closed (R5: padded
//!   and synced if it was written) when another must be opened, which bounds file handles.
//! * Regions that do not exist are remembered (up to [`MISSING_CAPACITY`]), so walking through
//!   ungenerated terrain does not retry an `open` per chunk. Only "not found" is remembered:
//!   any other error is retried on the next access. A region is forgotten as missing as soon
//!   as it is written.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use tracing::error;

use crate::error::RegionError;
use crate::region::{OpenMode, RegionFile};

/// How many missing regions a worker remembers before it starts over.
pub(crate) const MISSING_CAPACITY: usize = 4096;

/// One open region.
#[derive(Debug)]
struct Open {
    path: PathBuf,
    region: RegionFile,
    mode: OpenMode,
    /// The access counter value of the last use (the LRU order).
    used: u64,
}

/// The region files one worker has open.
#[derive(Debug)]
pub(crate) struct RegionCache {
    capacity: usize,
    open: Vec<Open>,
    clock: u64,
    missing: HashSet<PathBuf>,
    /// Regions that failed to close when they left the cache, since the last
    /// [`Self::sync_written`].
    close_failures: usize,
}

impl RegionCache {
    /// A cache keeping at most `capacity` (at least 1) regions open.
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            open: Vec::new(),
            clock: 0,
            missing: HashSet::new(),
            close_failures: 0,
        }
    }

    /// The region at `path` for reading: `Ok(None)` when it does not exist (remembered), an
    /// error when it exists but cannot be opened. Never creates a file.
    pub(crate) fn for_read(&mut self, path: &Path) -> Result<Option<&mut RegionFile>, RegionError> {
        if let Some(index) = self.position(path) {
            return Ok(Some(self.touch(index)));
        }
        if self.missing.contains(path) {
            return Ok(None);
        }
        match RegionFile::open(path, OpenMode::ReadOnly)? {
            None => {
                if self.missing.len() >= MISSING_CAPACITY {
                    self.missing.clear();
                }
                self.missing.insert(path.to_path_buf());
                Ok(None)
            }
            Some(region) => Ok(Some(self.insert(path, region, OpenMode::ReadOnly))),
        }
    }

    /// The region at `path` for writing, created (with its folder) if needed. A region that
    /// is open read-only is reopened read-write; it was never written, so dropping the
    /// read-only handle changes nothing on disk.
    pub(crate) fn for_write(&mut self, path: &Path) -> Result<&mut RegionFile, RegionError> {
        if let Some(index) = self.position(path) {
            if self.open[index].mode == OpenMode::ReadWrite {
                return Ok(self.touch(index));
            }
            self.open.swap_remove(index);
        }
        let region = RegionFile::open(path, OpenMode::ReadWrite)?.ok_or_else(|| {
            RegionError::Io(io::Error::other(format!(
                "{} could not be created",
                path.display()
            )))
        })?;
        self.missing.remove(path);
        Ok(self.insert(path, region, OpenMode::ReadWrite))
    }

    /// Whether `path` is remembered as missing.
    #[cfg(test)]
    pub(crate) fn is_missing(&self, path: &Path) -> bool {
        self.missing.contains(path)
    }

    /// How many regions are open.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.open.len()
    }

    /// Drops the region at `path` without padding or syncing it, as after a panic in the
    /// middle of a write: its in-memory state can no longer be trusted, and the file on disk
    /// is valid at every step of a write (G5).
    pub(crate) fn discard(&mut self, path: &Path) {
        if let Some(index) = self.position(path) {
            self.open.swap_remove(index);
        }
    }

    /// Syncs every region that was written (flush barriers, R5); `inject` can fail a sync in
    /// tests. The number of regions whose data may not be on disk: those that could not be
    /// synced now, or closed since the last call.
    pub(crate) fn sync_written(&mut self, inject: impl Fn() -> io::Result<()>) -> usize {
        let mut failed = std::mem::take(&mut self.close_failures);
        for open in &mut self.open {
            let synced = inject()
                .map_err(RegionError::Io)
                .and_then(|()| open.region.sync());
            if let Err(e) = synced {
                error!("Failed to sync region file {}: {e}", open.path.display());
                failed += 1;
            }
        }
        failed
    }

    /// Closes every region (shutdown, R5): written ones are padded and synced.
    pub(crate) fn close_all(&mut self) {
        for open in self.open.drain(..) {
            // Nothing asks after a shutdown: the log line is the report.
            close(open);
        }
    }

    fn position(&self, path: &Path) -> Option<usize> {
        self.open.iter().position(|open| open.path == path)
    }

    fn touch(&mut self, index: usize) -> &mut RegionFile {
        self.clock += 1;
        let open = &mut self.open[index];
        open.used = self.clock;
        &mut open.region
    }

    fn insert(&mut self, path: &Path, region: RegionFile, mode: OpenMode) -> &mut RegionFile {
        if self.open.len() >= self.capacity
            && let Some(oldest) = self
                .open
                .iter()
                .enumerate()
                .min_by_key(|(_, open)| open.used)
                .map(|(index, _)| index)
        {
            if !close(self.open.swap_remove(oldest)) {
                self.close_failures += 1;
            }
        }
        self.clock += 1;
        self.open.push(Open {
            path: path.to_path_buf(),
            region,
            mode,
            used: self.clock,
        });
        let last = self.open.len() - 1;
        &mut self.open[last].region
    }
}

impl Drop for RegionCache {
    fn drop(&mut self) {
        self.close_all();
    }
}

/// Closes one region, logging a failure (its data may not be on disk yet).
fn close(open: Open) -> bool {
    let closed = open.region.close();
    if let Err(e) = &closed {
        error!("Failed to close region file {}: {e}", open.path.display());
    }
    closed.is_ok()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use plank_types::ChunkPos;

    use super::*;
    use crate::compression::RegionCompression;
    use crate::region::SECTOR_BYTES;

    #[test]
    fn reads_never_create_and_missing_regions_are_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("region").join("r.0.0.mca");
        let mut cache = RegionCache::new(2);
        assert!(cache.for_read(&path).unwrap().is_none());
        assert!(cache.is_missing(&path));
        assert!(!dir.path().join("region").exists());

        // Writing forgets it and creates the file.
        let region = cache.for_write(&path).unwrap();
        region
            .write(ChunkPos::new(0, 0), RegionCompression::None, b"abc", 1)
            .unwrap();
        assert!(!cache.is_missing(&path));
        assert!(path.is_file());
        assert!(cache.for_read(&path).unwrap().is_some());
    }

    #[test]
    fn eviction_closes_the_least_recently_used_region() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = (0..3)
            .map(|i| dir.path().join(format!("r.{i}.0.mca")))
            .collect();
        let mut cache = RegionCache::new(2);
        for (i, path) in paths.iter().enumerate() {
            let x = i32::try_from(i).unwrap() * 32;
            cache
                .for_write(path)
                .unwrap()
                .write(ChunkPos::new(x, 0), RegionCompression::None, b"abc", 1)
                .unwrap();
            assert!(cache.len() <= 2);
        }
        // The first region was evicted, hence closed: padded to whole sectors.
        let len = fs::metadata(&paths[0]).unwrap().len();
        assert_eq!(len % SECTOR_BYTES, 0);
        // The newest one is still open and unpadded.
        let len = fs::metadata(&paths[2]).unwrap().len();
        assert_ne!(len % SECTOR_BYTES, 0);
        cache.close_all();
        let len = fs::metadata(&paths[2]).unwrap().len();
        assert_eq!(len % SECTOR_BYTES, 0);
    }

    #[test]
    fn discarded_regions_are_not_padded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.0.0.mca");
        let mut cache = RegionCache::new(4);
        cache
            .for_write(&path)
            .unwrap()
            .write(ChunkPos::new(0, 0), RegionCompression::None, b"abc", 1)
            .unwrap();
        cache.discard(&path);
        drop(cache);
        assert_ne!(fs::metadata(&path).unwrap().len() % SECTOR_BYTES, 0);
    }

    #[test]
    fn a_directory_at_the_region_path_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.0.0.mca");
        fs::create_dir(&path).unwrap();
        let mut cache = RegionCache::new(1);
        assert!(matches!(cache.for_read(&path), Err(RegionError::Io(_))));
        assert!(!cache.is_missing(&path));
        assert!(matches!(cache.for_write(&path), Err(RegionError::Io(_))));
    }
}
