//! The advancements installed from the official server jar: the start-up
//! validation and the build of the manager at first use.
//!
//! The installed form is one compact block per version (see
//! `plank_data::advancements`). Starting the server only validates it
//! ([`AdvancementManager::validate_installed`]): every entry is streamed out,
//! decoded on its own and dropped, so an idle server carries no decoded
//! advancements. The first [`AdvancementManager::try_of`] takes the block out and
//! builds the manager; once it stands, every lookup is a lock-free read.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use serde_json::Value;

use super::{AdvancementManager, decode_advancement};

/// The manager cache slot of `version`.
pub(super) fn manager_slot(
    version: plank_data::GameVersion,
) -> &'static OnceLock<AdvancementManager> {
    static MANAGERS: [OnceLock<AdvancementManager>; 2] = [OnceLock::new(), OnceLock::new()];
    match version {
        plank_data::GameVersion::V26_3 => &MANAGERS[0],
        plank_data::GameVersion::V26_4 => &MANAGERS[1],
    }
}

/// The lock that serializes the first build of `version`: threads that arrive while
/// the first one is building wait here, so none of them can find the hand-over slot
/// already emptied by a build it cannot see yet. Taken only on the way into the
/// build and by the start-up validation; once the manager stands, the lock-free
/// read serves every lookup.
pub(super) fn build_lock(version: plank_data::GameVersion) -> &'static Mutex<()> {
    static LOCKS: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];
    match version {
        plank_data::GameVersion::V26_3 => &LOCKS[0],
        plank_data::GameVersion::V26_4 => &LOCKS[1],
    }
}

/// Why the build of `version` failed, once it has: the block is gone then, and every later
/// caller is told the first cause.
fn build_failure(version: plank_data::GameVersion) -> &'static OnceLock<String> {
    static FAILURES: [OnceLock<String>; 2] = [OnceLock::new(), OnceLock::new()];
    match version {
        plank_data::GameVersion::V26_3 => &FAILURES[0],
        plank_data::GameVersion::V26_4 => &FAILURES[1],
    }
}

/// The message of a manager asked for before its advancements were handed over.
fn not_installed(version: plank_data::GameVersion) -> String {
    format!(
        "the advancements of {} were read before they were installed: server start-up loads \
         them from the official server jar; tests call plank_mojang::testing::install_advancements()",
        version.family()
    )
}

/// Parses one streamed entry, naming it in a failure.
fn parse_entry(entry: Result<(String, String), String>) -> Result<(String, Value), String> {
    let (id, text) = entry?;
    let value = serde_json::from_str(&text).map_err(|e| format!("{id}: invalid JSON: {e}"))?;
    Ok((id, value))
}

impl AdvancementManager {
    /// The vanilla advancements of `version`, built on first use from the installed
    /// compact block, with the failure returned instead of panicking. The build takes
    /// the block out of its hand-over slot, streams the entries out of it, and frees
    /// the block once the manager stands; callers that arrive while the first build
    /// is still running wait for it under a lock taken only here and then find the
    /// manager standing.
    pub fn try_of(version: plank_data::GameVersion) -> Result<&'static Self, String> {
        let slot = manager_slot(version);
        if let Some(manager) = slot.get() {
            return Ok(manager);
        }
        Self::build_installed(version, slot)
    }

    /// Builds the manager of `version` under its build lock and publishes it before
    /// the lock is released (and the block dropped), so every waiting thread finds it
    /// cached. The build runs under `version`'s selection: the names the conditions
    /// mention (items) resolve in the release they were written for. A failure is kept
    /// and returned to this and every later caller; the block is not put back.
    fn build_installed(
        version: plank_data::GameVersion,
        slot: &'static OnceLock<Self>,
    ) -> Result<&'static Self, String> {
        let _guard = build_lock(version)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(manager) = slot.get() {
            return Ok(manager);
        }
        if let Some(error) = build_failure(version).get() {
            return Err(error.clone());
        }
        #[cfg(test)]
        plank_mojang::testing::install_advancements_of(version).expect("official server jar");
        let block = plank_data::advancements::take_advancements(version)
            .ok_or_else(|| not_installed(version))?;
        let built = plank_data::game_data::with_version(version, || Self::from_block(&block))
            .map_err(|error| build_failure(version).get_or_init(|| error).clone())?;
        Ok(slot.get_or_init(|| built))
    }

    /// Builds a manager from one compact block of installed advancements.
    pub(super) fn from_block(block: &[u8]) -> Result<Self, String> {
        // The capacity hint costs one more inflate pass and keeps the entry and
        // index tables exactly as large as a manager built from a document.
        let len = plank_data::packed::unpack_entries(block).count();
        Self::from_values(
            len,
            plank_data::packed::unpack_entries(block).map(parse_entry),
        )
    }

    /// Validates the installed advancements of `version` without building or keeping
    /// a manager: streams every entry out of the compact block in its hand-over slot,
    /// decodes it on its own and drops it, then checks over the ids and parents alone
    /// that every parent exists and no parent chain loops. The server start proves
    /// every advancement decodes (before the world opens) while an idle server carries
    /// no decoded advancements. What the first [`Self::try_of`] later reads is exactly
    /// this block. Returns the naming error of the first entry that does not unpack
    /// or decode, whose parent is unknown, or that sits on a parent cycle.
    pub fn validate_installed(version: plank_data::GameVersion) -> Result<(), String> {
        // Under the build lock, so a first build running for another server of this
        // process is waited for: between taking the block and publishing the manager
        // neither of the two could be found here.
        let _guard = build_lock(version)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if manager_slot(version).get().is_some() {
            return Ok(());
        }
        if let Some(error) = build_failure(version).get() {
            return Err(error.clone());
        }
        #[cfg(test)]
        plank_mojang::testing::install_advancements_of(version).expect("official server jar");
        plank_data::game_data::with_version(version, || {
            let validated = plank_data::advancements::with_advancement_block(version, |block| {
                let mut links: Vec<(String, Option<String>)> = Vec::new();
                for entry in plank_data::packed::unpack_entries(block) {
                    let (id, value) = parse_entry(entry)?;
                    let (_, parent) = decode_advancement(&id, &value)?;
                    links.push((id, parent));
                }
                check_links(&links)
            });
            match validated {
                Some(result) => result,
                None => Err(not_installed(version)),
            }
        })
    }
}

/// Checks the ids and parents alone: no id twice, every parent exists, and following
/// parents from any entry reaches a root.
pub(super) fn check_links(links: &[(String, Option<String>)]) -> Result<(), String> {
    let mut index: HashMap<&str, usize> = HashMap::with_capacity(links.len());
    for (i, (id, _)) in links.iter().enumerate() {
        if index.insert(id.as_str(), i).is_some() {
            return Err(format!("{id}: appears twice"));
        }
    }
    let mut parents: Vec<Option<usize>> = Vec::with_capacity(links.len());
    for (id, parent) in links {
        parents.push(match parent {
            Some(parent) => Some(
                *index
                    .get(parent.as_str())
                    .ok_or_else(|| format!("{id}: unknown parent {parent}"))?,
            ),
            None => None,
        });
    }
    // A chain longer than the number of entries must loop: the walk from each entry is
    // bounded, and finished entries are remembered so the whole check stays linear.
    let mut reaches_root: HashSet<usize> = HashSet::new();
    for start in 0..links.len() {
        let mut chain = vec![start];
        let mut node = start;
        while let Some(parent) = parents[node] {
            if reaches_root.contains(&parent) {
                break;
            }
            if chain.len() > links.len() {
                return Err(format!("{}: parent cycle", links[start].0));
            }
            chain.push(parent);
            node = parent;
        }
        reaches_root.extend(chain);
    }
    Ok(())
}
