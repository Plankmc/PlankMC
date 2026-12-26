//! Runtime updates of `server.properties` (vanilla's `DedicatedServerSettings.update`, used by
//! `/whitelist on|off`): [`set_property`] rewrites the file with one key changed, and
//! [`PropertiesWriter`] is the [`ServerPropertiesStore`] adapter that does it off the game
//! thread.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;

use plank_ports::ServerPropertiesStore;
use tracing::warn;

use crate::{ConfigError, Properties};

/// Sets `key` to `value` in the properties file at `path`, keeping every other key (the file
/// is created when it does not exist). Written through a temporary file and a rename.
pub fn set_property(path: &Path, key: &str, value: &str) -> Result<(), ConfigError> {
    let io_err = |source| ConfigError::Io {
        path: path.display().to_string(),
        source,
    };
    let mut props = match fs::read_to_string(path) {
        Ok(text) => Properties::parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Properties::default(),
        Err(e) => return Err(io_err(e)),
    };
    props.set(key, value);
    replace_file(path, &props.to_file_string()).map_err(io_err)
}

/// Replaces the file at `path` (creating it when it does not exist) through a temporary file
/// and a rename, so that a full disk or a crash leaves the old text or the new one. A symbolic
/// link stays, and its target is replaced; the target's permissions stay too. Where the folder
/// allows no replacement (see [`writes_in_place`]), the file itself is written.
pub(crate) fn replace_file(path: &Path, text: &str) -> io::Result<()> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut temp = target.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = PathBuf::from(temp);
    let Err(e) = write_and_rename(&temp, &target, text) else {
        return Ok(());
    };
    // Nothing to remove when it was never created.
    let _ = fs::remove_file(&temp);
    if !writes_in_place(e.kind()) {
        return Err(e);
    }
    warn!(
        "Cannot replace {} ({e}), writing it in place",
        target.display()
    );
    fs::write(&target, text)
}

fn write_and_rename(temp: &Path, target: &Path, text: &str) -> io::Result<()> {
    let existing = fs::metadata(target).ok().map(|m| m.permissions());
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if existing.is_some() {
        // Nobody else may open it before it has the target's permissions.
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    let mut file = options.open(temp)?;
    if let Some(permissions) = existing {
        file.set_permissions(permissions)?;
    }
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(temp, target)
}

/// Whether a replacement that failed this way is written in place instead: a file mounted on
/// its own (a rename over it is busy or crosses devices), and a folder that takes no new file
/// beside a writable one. Anything else, a full disk included, must leave the old text.
fn writes_in_place(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::ResourceBusy
            | io::ErrorKind::CrossesDevices
            | io::ErrorKind::PermissionDenied
            | io::ErrorKind::ReadOnlyFilesystem
    )
}

/// Writes `server.properties` updates on a dedicated thread, in submission order. Dropping
/// the writer finishes the queued updates first.
#[derive(Debug)]
pub struct PropertiesWriter {
    queue: Option<mpsc::Sender<(String, String)>>,
    thread: Option<JoinHandle<()>>,
}

impl PropertiesWriter {
    /// A writer for the file at `path`.
    pub fn new(path: PathBuf) -> Self {
        let (queue, updates) = mpsc::channel::<(String, String)>();
        let thread = std::thread::Builder::new()
            .name("Properties writer".to_owned())
            .spawn(move || {
                for (key, value) in updates {
                    if let Err(e) = set_property(&path, &key, &value) {
                        warn!("Failed to save {}: {e}", path.display());
                    }
                }
            })
            .map_err(|e| warn!("cannot start the properties writer: {e}"))
            .ok();
        Self {
            queue: thread.is_some().then_some(queue),
            thread,
        }
    }
}

impl ServerPropertiesStore for PropertiesWriter {
    fn set(&self, key: &str, value: &str) {
        if let Some(queue) = &self.queue {
            let _ = queue.send((key.to_owned(), value.to_owned()));
        }
    }
}

impl Drop for PropertiesWriter {
    fn drop(&mut self) {
        // Closing the queue ends the thread once the updates already queued are written.
        self.queue = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_refused_replacement_is_written_in_place() {
        use io::ErrorKind as Kind;
        for kind in [
            Kind::ResourceBusy,
            Kind::CrossesDevices,
            Kind::PermissionDenied,
            Kind::ReadOnlyFilesystem,
        ] {
            assert!(writes_in_place(kind), "{kind:?}");
        }
        for kind in [
            Kind::StorageFull,
            Kind::QuotaExceeded,
            Kind::IsADirectory,
            Kind::NotFound,
            Kind::Other,
        ] {
            assert!(!writes_in_place(kind), "{kind:?}");
        }
    }

    /// The file holds the RCON password: a rewrite must not open it to others.
    #[cfg(unix)]
    #[test]
    fn a_replaced_file_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("plank-mode-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("folder");
        let path = dir.join("server.properties");
        fs::write(&path, "rcon.password=secret\n").expect("file");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
        replace_file(&path, "rcon.password=other\n").expect("replaced");
        let mode = fs::metadata(&path).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(
            fs::read_to_string(&path).expect("text"),
            "rcon.password=other\n"
        );
        fs::remove_dir_all(&dir).expect("removed");
    }
}
