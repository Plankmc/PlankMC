//! The user-name cache skeleton.
//!
//! W0-5 provides the in-memory map and the `open` entry point; W1-A adds the JSON load and the
//! atomic save that make the cache survive restarts. Recording a name is what lets the server
//! later report "you last joined as ..." after a rename.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use plank_ports::UserCache;
use uuid::Uuid;

/// A name cache backed by a map; W1-A persists it under the server directory.
pub struct UserCacheFile {
    names: Mutex<HashMap<Uuid, String>>,
}

impl UserCacheFile {
    /// Opens (or creates) the cache in `dir`.
    ///
    /// W0 ignores `dir` and returns an empty in-memory cache; W1-A adds disk persistence.
    pub fn open(_dir: &Path) -> Arc<dyn UserCache> {
        Self::in_memory()
    }

    /// Creates an empty in-memory cache.
    pub fn in_memory() -> Arc<dyn UserCache> {
        Arc::new(Self {
            names: Mutex::new(HashMap::new()),
        })
    }

    fn names(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, String>> {
        match self.names.lock() {
            Ok(names) => names,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

impl UserCache for UserCacheFile {
    fn previous_name(&self, uuid: Uuid) -> Option<String> {
        self.names().get(&uuid).cloned()
    }

    fn record(&self, name: &str, uuid: Uuid) {
        self.names().insert(uuid, name.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_returns_the_last_known_name() {
        let cache = UserCacheFile::in_memory();
        let uuid = Uuid::from_u128(7);
        assert_eq!(cache.previous_name(uuid), None);

        cache.record("Alex", uuid);
        assert_eq!(cache.previous_name(uuid), Some("Alex".to_owned()));

        cache.record("Alexandra", uuid);
        assert_eq!(cache.previous_name(uuid), Some("Alexandra".to_owned()));
        assert_eq!(cache.previous_name(Uuid::from_u128(8)), None);
    }

    #[test]
    fn open_returns_an_empty_cache_stub() {
        let cache = UserCacheFile::open(Path::new("unused-test-directory"));
        assert_eq!(cache.previous_name(Uuid::from_u128(9)), None);
    }
}
