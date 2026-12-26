//! Admin lists (operators, whitelist, player bans, IP bans) and player name resolution.
//!
//! [`AdminListStore`] is a driven port shaped like [`WorldStorage`](crate::WorldStorage):
//! everything is loaded once, synchronously, at startup ([`AdminListStore::load_all`]); every
//! later change hands the **whole** list to [`AdminListStore::save`], which returns at once and
//! writes off-thread in submission order per list. Failed saves come back through the
//! [`IoCompletionSink`](crate::IoCompletionSink) as
//! [`IoCompletion::AdminListSaveFailed`](crate::IoCompletion::AdminListSaveFailed); successful
//! saves complete nothing.
//!
//! The DTOs carry what the application owns, with times as epoch milliseconds. File formats
//! (vanilla's JSON lists, their date format, `forever`, backups of corrupt files) belong to
//! the adapter.
//!
//! [`ProfileResolver`] turns a typed player name into a profile for commands that accept
//! players who are not online (`/op`, `/whitelist add`, `/ban`, ...).
//!
//! [`ServerPropertiesStore`] changes `server.properties` at runtime (`/whitelist on|off`
//! rewrites `white-list`, like vanilla's `DedicatedServerSettings.update`).

use std::sync::atomic::{AtomicBool, Ordering};

use plank_types::GameProfile;
use uuid::Uuid;

use crate::StorageError;

/// A player as stored in the lists: UUID and last known name (vanilla's `NameAndId`). Lists
/// match players by UUID; the name is informational.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NameAndId {
    /// The player's UUID.
    pub id: Uuid,
    /// The player's name when the entry was written.
    pub name: String,
}

impl NameAndId {
    /// The list identity of a profile.
    pub fn of(profile: &GameProfile) -> Self {
        Self {
            id: profile.id,
            name: profile.name.clone(),
        }
    }
}

/// An `ops.json` entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OpEntry {
    /// The operator.
    pub user: NameAndId,
    /// Permission level 0–4 (an entry without a level is an op of level 0, as in vanilla).
    pub level: u8,
    /// Whether the operator may join a full server.
    pub bypasses_player_limit: bool,
}

/// A `whitelist.json` entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WhitelistEntry {
    /// The whitelisted player.
    pub user: NameAndId,
}

/// The fields every ban has (vanilla's `BanListEntry`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BanInfo {
    /// When the ban was created, epoch milliseconds.
    pub created_ms: i64,
    /// Who banned: `Server` (console), `Rcon`, a player name, or a plugin's text.
    pub source: String,
    /// When the ban ends, epoch milliseconds; `None` is `forever`.
    pub expires_ms: Option<i64>,
    /// The reason; `None` shows vanilla's default reason.
    pub reason: Option<String>,
}

impl BanInfo {
    /// Whether the ban has ended at `now_ms`.
    pub fn is_expired(&self, now_ms: i64) -> bool {
        self.expires_ms.is_some_and(|expires| expires < now_ms)
    }
}

/// A `banned-players.json` entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PlayerBanEntry {
    /// The banned player.
    pub user: NameAndId,
    /// Ban details.
    pub ban: BanInfo,
}

/// A `banned-ips.json` entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IpBanEntry {
    /// The address exactly as stored (not normalised: vanilla keys IP bans by the string).
    pub ip: String,
    /// Ban details.
    pub ban: BanInfo,
}

/// Which list a save or a failure concerns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AdminListKind {
    /// `ops.json`.
    Ops,
    /// `whitelist.json`.
    Whitelist,
    /// `banned-players.json`.
    BannedPlayers,
    /// `banned-ips.json`.
    BannedIps,
}

/// The contents of one list, as handed to [`AdminListStore::save`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminListEntries {
    /// Every operator.
    Ops(Vec<OpEntry>),
    /// Every whitelisted player.
    Whitelist(Vec<WhitelistEntry>),
    /// Every player ban.
    BannedPlayers(Vec<PlayerBanEntry>),
    /// Every IP ban.
    BannedIps(Vec<IpBanEntry>),
}

impl AdminListEntries {
    /// The list these entries belong to.
    pub fn kind(&self) -> AdminListKind {
        match self {
            Self::Ops(_) => AdminListKind::Ops,
            Self::Whitelist(_) => AdminListKind::Whitelist,
            Self::BannedPlayers(_) => AdminListKind::BannedPlayers,
            Self::BannedIps(_) => AdminListKind::BannedIps,
        }
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        match self {
            Self::Ops(entries) => entries.len(),
            Self::Whitelist(entries) => entries.len(),
            Self::BannedPlayers(entries) => entries.len(),
            Self::BannedIps(entries) => entries.len(),
        }
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// All four lists, as loaded at startup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdminLists {
    /// `ops.json`.
    pub ops: Vec<OpEntry>,
    /// `whitelist.json`.
    pub whitelist: Vec<WhitelistEntry>,
    /// `banned-players.json` (bans already expired at load are dropped, as in Paper).
    pub banned_players: Vec<PlayerBanEntry>,
    /// `banned-ips.json` (bans already expired at load are dropped, as in Paper).
    pub banned_ips: Vec<IpBanEntry>,
}

/// Stores the admin lists (a driven port).
///
/// # Contract
///
/// * `load_all` is synchronous and called once at startup, before the network binds. A list
///   whose file is missing loads empty; a corrupt file is the adapter's to recover (Paper
///   backs it up and starts empty) and is reported as an error only when the server must not
///   start. A list whose file cannot be read is never written over.
/// * `save` is a non-blocking hand-off of a list's complete contents. Saves of one list are
///   written in submission order; a later save replaces an earlier one still waiting. Only
///   failures complete, with [`IoCompletion::AdminListSaveFailed`](crate::IoCompletion).
/// * `shutdown` blocks until every accepted save is written (or failed); later calls are
///   ignored.
pub trait AdminListStore: Send + Sync {
    /// Loads every list.
    fn load_all(&self) -> Result<AdminLists, StorageError>;

    /// Saves one list (all its entries).
    fn save(&self, entries: AdminListEntries);

    /// Reads one list again (`/whitelist reload`), after every save of it accepted so far has
    /// been written. Synchronous, like vanilla's reload on the main thread. The default reads
    /// every list with [`AdminListStore::load_all`] and keeps the one asked for.
    fn load(&self, kind: AdminListKind) -> Result<AdminListEntries, StorageError> {
        let lists = self.load_all()?;
        Ok(match kind {
            AdminListKind::Ops => AdminListEntries::Ops(lists.ops),
            AdminListKind::Whitelist => AdminListEntries::Whitelist(lists.whitelist),
            AdminListKind::BannedPlayers => AdminListEntries::BannedPlayers(lists.banned_players),
            AdminListKind::BannedIps => AdminListEntries::BannedIps(lists.banned_ips),
        })
    }

    /// Whether the file of `kind` could not be read, so that saves of it are dropped and a
    /// command changing it is refused.
    fn unreadable(&self, _kind: AdminListKind) -> bool {
        false
    }

    /// Drains pending saves. Idempotent.
    fn shutdown(&self);
}

/// Lists that are always empty and never written (servers and tests without admin files).
#[derive(Debug, Default)]
pub struct NullAdminListStore {
    shut_down: AtomicBool,
}

impl NullAdminListStore {
    /// A store with nothing in it.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether [`AdminListStore::shutdown`] was called.
    pub fn is_shut_down(&self) -> bool {
        self.shut_down.load(Ordering::Acquire)
    }
}

impl AdminListStore for NullAdminListStore {
    fn load_all(&self) -> Result<AdminLists, StorageError> {
        Ok(AdminLists::default())
    }

    fn save(&self, _entries: AdminListEntries) {}

    fn shutdown(&self) {
        self.shut_down.store(true, Ordering::Release);
    }
}

// =============================================================================================
// Name resolution
// =============================================================================================

/// Resolves a typed player name to a profile (vanilla's name-to-id cache lookup, Paper's
/// policy: `CachedUserNameToIdResolver`).
///
/// [`ProfileResolver::resolve`] is synchronous and must not block: implementations answer
/// from what they hold (the user cache) or compute the answer (the offline UUID of the name
/// as typed, in offline mode). When the synchronous step finds nothing but a blocking
/// profile-service lookup might ([`needs_network`](ProfileResolver::needs_network): online
/// or proxy online mode and no cache entry), the caller runs
/// [`lookup_network`](ProfileResolver::lookup_network) off the game thread and finishes the
/// command when its answer arrives, as the official async path does.
pub trait ProfileResolver: Send + Sync {
    /// The profile of `name` by the synchronous step, or `None` when it finds nothing.
    fn resolve(&self, name: &str) -> Option<GameProfile>;

    /// Whether the blocking step may find `name` (the synchronous step found nothing). The
    /// default is never: resolvers without a profile service.
    fn needs_network(&self, _name: &str) -> bool {
        false
    }

    /// The blocking profile-service lookup of `name`. Callers run this off the game thread;
    /// the default repeats the synchronous step.
    fn lookup_network(&self, name: &str) -> Option<GameProfile> {
        self.resolve(name)
    }
}

/// Paper's offline-mode resolution without a cache: every non-blank name resolves to its
/// offline profile, using the name **as typed** (Paper keeps the case; vanilla lower-cases
/// it).
#[derive(Debug, Default, Clone, Copy)]
pub struct OfflineProfileResolver;

impl ProfileResolver for OfflineProfileResolver {
    fn resolve(&self, name: &str) -> Option<GameProfile> {
        (!name.trim().is_empty()).then(|| GameProfile::offline(name))
    }
}

// =============================================================================================
// server.properties updates
// =============================================================================================

/// Changes keys of `server.properties` while the server runs (vanilla's
/// `DedicatedServerSettings.update`, used by `/whitelist on|off`).
///
/// [`ServerPropertiesStore::set`] returns at once; the adapter rewrites the file off-thread,
/// in submission order, keeping every other key. Failures are logged by the adapter (the
/// running server keeps the new value either way, as vanilla does).
pub trait ServerPropertiesStore: Send + Sync {
    /// Sets `key` to `value` (unescaped text) in the file.
    fn set(&self, key: &str, value: &str);
}

/// A `server.properties` that is never written (servers and tests without a server folder).
#[derive(Debug, Default, Clone, Copy)]
pub struct NullServerPropertiesStore;

impl ServerPropertiesStore for NullServerPropertiesStore {
    fn set(&self, _key: &str, _value: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_know_their_list() {
        assert_eq!(AdminListEntries::Ops(vec![]).kind(), AdminListKind::Ops);
        let entries = AdminListEntries::Whitelist(vec![WhitelistEntry {
            user: NameAndId::of(&GameProfile::offline("Steve")),
        }]);
        assert_eq!(entries.kind(), AdminListKind::Whitelist);
        assert_eq!(entries.len(), 1);
        assert!(AdminListEntries::BannedIps(vec![]).is_empty());
    }

    #[test]
    fn ban_expiry() {
        let mut ban = BanInfo {
            created_ms: 0,
            source: "Server".into(),
            expires_ms: None,
            reason: None,
        };
        assert!(!ban.is_expired(i64::MAX));
        ban.expires_ms = Some(10);
        assert!(!ban.is_expired(10));
        assert!(ban.is_expired(11));
    }

    #[test]
    fn null_store_is_empty() {
        let store = NullAdminListStore::new();
        assert_eq!(store.load_all().unwrap(), AdminLists::default());
        store.save(AdminListEntries::Ops(vec![]));
        store.shutdown();
        assert!(store.is_shut_down());
    }

    #[test]
    fn offline_resolution_keeps_the_typed_case() {
        let resolver = OfflineProfileResolver;
        assert_eq!(
            resolver.resolve("Steve").unwrap(),
            GameProfile::offline("Steve")
        );
        assert_ne!(
            resolver.resolve("steve").unwrap().id,
            GameProfile::offline("Steve").id
        );
        assert_eq!(resolver.resolve(" "), None);
    }
}
