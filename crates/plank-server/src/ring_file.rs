//! The file of the stored stronghold ring positions, `ring_positions.bin` in the cache folder
//! next to the server jar copies. The format and the keys are
//! [`plank_worldgen::structure::ring_cache`]'s; nothing here can fail a start.

use std::fs;
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use plank_worldgen::structure::ring_cache::RingStore;
use tracing::debug;

/// The file's name in the cache folder.
const FILE_NAME: &str = "ring_positions.bin";

/// The [`RingStore`] over one file.
#[derive(Debug)]
pub(crate) struct RingFile {
    path: PathBuf,
    /// Whether this run has already said that the file cannot be used.
    reported: AtomicBool,
}

impl RingFile {
    /// The ring file of the cache folder `cache_dir`.
    pub(crate) fn in_cache(cache_dir: &Path) -> Self {
        Self {
            path: cache_dir.join(FILE_NAME),
            reported: AtomicBool::new(false),
        }
    }

    /// Logs the first reason this run had not to use the file, and no other.
    fn report(&self, why: &str) {
        if !self.reported.swap(true, Ordering::Relaxed) {
            debug!("{}: {why}", self.path.display());
        }
    }
}

impl RingStore for RingFile {
    fn read(&self, max_len: usize) -> Option<Vec<u8>> {
        let limit = u64::try_from(max_len).unwrap_or(u64::MAX).saturating_add(1);
        let read = fs::File::open(&self.path).and_then(|file| {
            let mut bytes = Vec::new();
            file.take(limit).read_to_end(&mut bytes)?;
            Ok(bytes)
        });
        match read {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                if error.kind() != ErrorKind::NotFound {
                    self.report(&format!("not readable, searching again: {error}"));
                }
                None
            }
        }
    }

    fn write(&self, bytes: &[u8]) {
        if let Err(error) = plank_mojang::cache::write_atomic(&self.path, bytes) {
            self.report(&format!("not written: {error:#}"));
        }
    }

    fn damaged(&self) {
        self.report("not a ring position file of this format, searching again");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn writes_replace_the_file_and_leave_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let file = RingFile::in_cache(dir.path());
        assert_eq!(file.read(16), None);
        file.write(b"first");
        file.write(b"second");
        assert_eq!(file.read(16).as_deref(), Some(b"second".as_slice()));
        assert_eq!(names(dir.path()), [FILE_NAME]);
        assert_eq!(file.read(2).as_deref(), Some(b"sec".as_slice()), "bounded");
        assert!(!file.reported.load(Ordering::Relaxed));
    }

    /// A write replaces the file as a whole and never writes into the one that is there: a
    /// second name of the old file still reads the old bytes, as a reader of it would.
    #[test]
    fn a_write_does_not_touch_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = RingFile::in_cache(dir.path());
        file.write(b"first");
        let old = dir.path().join("old");
        fs::hard_link(dir.path().join(FILE_NAME), &old).unwrap();
        file.write(b"second, longer");
        assert_eq!(fs::read(&old).unwrap(), b"first");
        assert_eq!(file.read(32).as_deref(), Some(b"second, longer".as_slice()));
    }

    /// A cache folder that cannot be written or read (here: a file stands where the folder
    /// should be, which no permission overrides) is only reported.
    #[test]
    fn an_unusable_folder_fails_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("cache");
        fs::write(&blocked, b"").unwrap();
        let file = RingFile::in_cache(&blocked);
        file.write(b"bytes");
        assert_eq!(file.read(16), None);
        assert!(file.reported.load(Ordering::Relaxed));
        assert_eq!(names(dir.path()), ["cache"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_folder_fails_nothing() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let file = RingFile::in_cache(dir.path());
        file.write(b"kept");
        let mode =
            |mode| fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode)).unwrap();
        mode(0o555);
        file.write(b"next");
        let read = file.read(16);
        mode(0o755);
        // A privileged test user writes anyway; either way the file is whole.
        assert!(matches!(read.as_deref(), Some(b"kept" | b"next")));
        assert_eq!(names(dir.path()), [FILE_NAME]);
    }
}
