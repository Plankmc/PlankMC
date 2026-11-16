//! Runtime updates of `server.properties` (vanilla's `DedicatedServerSettings.update`, used by
//! `/whitelist on|off`): [`set_property`] rewrites the file with one key changed, and
//! [`PropertiesWriter`] is the [`ServerPropertiesStore`] adapter that does it off the game
//! thread.

use std::fs;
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
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = PathBuf::from(temp);
    fs::write(&temp, props.to_file_string()).map_err(io_err)?;
    fs::rename(&temp, path).map_err(io_err)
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
