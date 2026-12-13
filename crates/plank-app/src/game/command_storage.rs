//! The server's command storage (`/data ... storage`): vanilla's `CommandStorage`, the
//! `{contents: {path: compound}}` documents under `data/command_storage_<namespace>.dat`.
//!
//! Each namespace is one saved-data document. Reading an absent entry gives an empty
//! compound; writing an empty compound removes the entry. A namespace changed since it was
//! last written is handed to storage on the next save, empty contents included (vanilla saves
//! a dirty container whether or not it still holds anything).

use std::collections::{BTreeMap, BTreeSet};

use plank_nbt::Compound;
use plank_types::Identifier;

/// The command storage, by namespace then path.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct CommandStorage {
    /// Each namespace's `contents` compound (path -> stored compound), as its file keeps it.
    namespaces: BTreeMap<String, Compound>,
    /// The namespaces changed since the last save.
    dirty: BTreeSet<String>,
}

impl CommandStorage {
    /// The storage from the documents read at open (`namespace -> contents`).
    pub(crate) fn from_saved(saved: &[(String, Compound)]) -> Self {
        let namespaces = saved
            .iter()
            .map(|(namespace, contents)| (namespace.clone(), contents.clone()))
            .collect();
        Self {
            namespaces,
            dirty: BTreeSet::new(),
        }
    }

    /// The compound of `id` (`CommandStorage.get`): empty when absent.
    pub(crate) fn get(&self, id: &Identifier) -> Compound {
        self.namespaces
            .get(id.namespace())
            .and_then(|contents| contents.compound(id.path()))
            .cloned()
            .unwrap_or_default()
    }

    /// Stores `contents` at `id` (`CommandStorage.set`): an empty compound removes the entry
    /// and the namespace is marked dirty either way.
    pub(crate) fn set(&mut self, id: &Identifier, contents: Compound) {
        let namespace = self
            .namespaces
            .entry(id.namespace().to_owned())
            .or_default();
        if contents.is_empty() {
            namespace.remove(id.path());
        } else {
            namespace.insert(id.path(), contents);
        }
        self.dirty.insert(id.namespace().to_owned());
    }

    /// Every stored id (`CommandStorage.keys`); the storage suggestions will use it.
    #[allow(
        dead_code,
        reason = "the storage argument's suggestions are not wired yet"
    )]
    pub(crate) fn keys(&self) -> Vec<Identifier> {
        self.namespaces
            .iter()
            .flat_map(|(namespace, contents)| {
                contents.iter().filter_map(move |(path, _)| {
                    Identifier::parse(&format!("{namespace}:{path}")).ok()
                })
            })
            .collect()
    }

    /// The changed namespaces' documents (`SavedData.isDirty`), or `None` when nothing changed.
    pub(crate) fn take_changes(&mut self) -> Option<Vec<(String, Compound)>> {
        if self.dirty.is_empty() {
            return None;
        }
        let changed = std::mem::take(&mut self.dirty)
            .into_iter()
            .map(|namespace| {
                let contents = self.namespaces.get(&namespace).cloned().unwrap_or_default();
                (namespace, contents)
            })
            .collect();
        Some(changed)
    }
}

impl crate::game::ServerState {
    /// The command storage.
    pub(crate) fn command_storage(&self) -> &CommandStorage {
        &self.command_storage
    }

    /// The command storage, mutable.
    pub(crate) fn command_storage_mut(&mut self) -> &mut CommandStorage {
        &mut self.command_storage
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> Identifier {
        Identifier::parse(text).unwrap()
    }

    #[test]
    fn stores_by_namespace_and_path() {
        let mut storage = CommandStorage::default();
        assert_eq!(storage.get(&id("minecraft:foo")), Compound::new());
        storage.set(&id("minecraft:foo"), Compound::new().with("a", 1));
        storage.set(&id("minecraft:bar"), Compound::new().with("b", 2));
        storage.set(&id("other:foo"), Compound::new().with("c", 3));
        assert_eq!(storage.get(&id("minecraft:foo")).int("a"), Some(1));
        assert_eq!(storage.get(&id("minecraft:bar")).int("b"), Some(2));
        assert_eq!(storage.get(&id("other:foo")).int("c"), Some(3));
        let mut keys: Vec<String> = storage.keys().iter().map(ToString::to_string).collect();
        keys.sort();
        assert_eq!(keys, ["minecraft:bar", "minecraft:foo", "other:foo"]);
    }

    #[test]
    fn empty_contents_remove_the_entry_but_still_dirty_the_namespace() {
        let mut storage = CommandStorage::default();
        storage.set(&id("minecraft:foo"), Compound::new().with("a", 1));
        storage.take_changes();
        storage.set(&id("minecraft:foo"), Compound::new());
        assert!(storage.keys().is_empty());
        let changes = storage.take_changes().unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].0, "minecraft");
        assert!(changes[0].1.is_empty());
        assert!(storage.take_changes().is_none());
    }

    #[test]
    fn saved_documents_come_back() {
        let saved = [(
            "minecraft".to_owned(),
            Compound::new().with("foo", Compound::new().with("x", 1)),
        )];
        let storage = CommandStorage::from_saved(&saved);
        assert_eq!(storage.get(&id("minecraft:foo")).int("x"), Some(1));
        assert!(storage.dirty.is_empty());
    }
}
