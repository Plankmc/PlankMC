//! Admin lists: operators, whitelist, player and IP bans (M6 design D11, D12).
//!
//! [`AdminState`] lives on the game thread and owns the lists. Every change is handed to the
//! [`AdminListStore`] (the whole list, written off-thread) and published as a new
//! [`AdminSnapshot`] in [`SharedState`], where [`Frontend::login`](crate::Frontend) reads it to
//! refuse logins before the player reaches the game. [`ServerState::join`] checks again with
//! the authoritative lists (vanilla's re-check when configuration finishes).
//!
//! The mutation methods are what the admin commands (`/op`, `/deop`, `/whitelist`, `/ban`,
//! `/ban-ip`, `/pardon`, `/pardon-ip`) need: each says whether anything changed and which
//! online players must be kicked ([`Outcome`]); the caller kicks them, sends feedback and, for
//! `/op` and `/deop` of an online player, the new permission level ([`AdminState::op_level`]).
//!
//! Expired bans are not bans (Paper): checks ignore them, `/ban` and `/pardon` treat them as
//! absent, and they are pruned from the lists whenever a ban list is saved.
//!
//! [`ServerState::join`]: crate::game

mod snapshot;
pub mod texts;

use std::net::IpAddr;
use std::sync::{Arc, PoisonError};

pub use jiff::tz::TimeZone;
use plank_ports::{
    AdminListEntries, AdminListKind, AdminListStore, AdminLists, BanInfo, IpBanEntry, NameAndId,
    NullAdminListStore, NullServerPropertiesStore, OfflineProfileResolver, OpEntry, PlayerBanEntry,
    ProfileResolver, ServerPropertiesStore, StorageError, WhitelistEntry,
};
use plank_types::{GameProfile, TextComponent};
use uuid::Uuid;

pub use snapshot::AdminSnapshot;

use crate::{ServerSettings, SharedState};

/// What the composition root hands the application: the lists loaded at startup, the store
/// that saves them, the time zone of dates shown to players, the name resolver of the admin
/// commands and the `server.properties` updater of `/whitelist on|off`.
pub struct AdminSetup {
    /// The lists as loaded ([`AdminListStore::load_all`]).
    pub lists: AdminLists,
    /// Saves changed lists.
    pub store: Arc<dyn AdminListStore>,
    /// The zone of ban expiry dates in refusals (vanilla uses the JVM's default zone).
    pub zone: TimeZone,
    /// Resolves typed names of players who are not online (`/op`, `/ban`, ...).
    pub profiles: Arc<dyn ProfileResolver>,
    /// Persists `white-list` when `/whitelist on|off` changes it.
    pub properties: Arc<dyn ServerPropertiesStore>,
}

impl Default for AdminSetup {
    /// Empty lists that are never written, dates in UTC, offline name resolution and a
    /// `server.properties` that is never written.
    fn default() -> Self {
        Self {
            lists: AdminLists::default(),
            store: Arc::new(NullAdminListStore::new()),
            zone: TimeZone::UTC,
            profiles: Arc::new(OfflineProfileResolver),
            properties: Arc::new(NullServerPropertiesStore),
        }
    }
}

impl std::fmt::Debug for AdminSetup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminSetup")
            .field("lists", &self.lists)
            .finish_non_exhaustive()
    }
}

/// The `server.properties` key `/whitelist on|off` rewrites.
pub const WHITE_LIST_KEY: &str = "white-list";

/// An online player, as the admin checks need them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OnlinePlayer {
    /// The player's UUID.
    pub id: Uuid,
    /// The player's address (`None` for in-memory clients).
    pub address: Option<IpAddr>,
}

/// An online player to disconnect, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kick {
    /// The player.
    pub player: Uuid,
    /// The disconnect reason.
    pub reason: TextComponent,
}

/// The result of a change to the lists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Whether the lists (or the whitelist switch) changed. `false` is the command's
    /// "nothing changed" failure (`commands.ban.failed`, `commands.whitelist.alreadyOn`, ...).
    pub changed: bool,
    /// Online players to disconnect, in the order of the online list given.
    pub kicks: Vec<Kick>,
}

impl Outcome {
    fn unchanged() -> Self {
        Self::default()
    }

    fn changed(kicks: Vec<Kick>) -> Self {
        Self {
            changed: true,
            kicks,
        }
    }
}

/// The authoritative admin lists (game thread only).
pub struct AdminState {
    current: Arc<AdminSnapshot>,
    store: Arc<dyn AdminListStore>,
    profiles: Arc<dyn ProfileResolver>,
    properties: Arc<dyn ServerPropertiesStore>,
    shared: Arc<SharedState>,
    /// The level `/op` gives (`op-permission-level`).
    op_permission_level: u8,
    /// `enforce-whitelist`: unlisted players are kicked when the whitelist changes.
    enforce_whitelist: bool,
    /// Bumped by every publish, so a reader can tell when the lists last changed
    /// without comparing snapshots.
    generation: u64,
}

impl std::fmt::Debug for AdminState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminState")
            .field("current", &self.current)
            .finish_non_exhaustive()
    }
}

impl AdminState {
    /// The lists of `setup`, with the switches of `settings`; publishes the first snapshot.
    pub fn new(settings: &ServerSettings, shared: Arc<SharedState>, setup: AdminSetup) -> Self {
        let state = Self {
            current: Arc::new(AdminSnapshot::new(
                setup.lists,
                settings.white_list,
                setup.zone,
            )),
            store: setup.store,
            profiles: setup.profiles,
            properties: setup.properties,
            shared,
            op_permission_level: settings.op_permission_level.min(4),
            enforce_whitelist: settings.enforce_whitelist,
            generation: 0,
        };
        let mut state = state;
        state.publish();
        state
    }

    /// Whether the file of `kind` could not be read; commands then leave the list alone.
    pub fn unreadable(&self, kind: AdminListKind) -> bool {
        self.store.unreadable(kind)
    }

    /// The current lists.
    pub fn snapshot(&self) -> &Arc<AdminSnapshot> {
        &self.current
    }

    /// How often the lists were published: changes whenever they change, so a cached
    /// answer derived from them can tell whether it is still fresh.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// A player's command permission level (their operator level, else 0).
    pub fn op_level(&self, id: Uuid) -> u8 {
        self.current.op_level(id)
    }

    /// Whether `white-list` is on.
    pub fn white_list(&self) -> bool {
        self.current.white_list()
    }

    /// The profile of a typed name by the resolver's synchronous step (the user cache, or
    /// the offline UUID in offline mode). Callers look at online players first, whose
    /// profiles are already known.
    pub fn resolve_profile(&self, name: &str) -> Option<GameProfile> {
        self.profiles.resolve(name)
    }

    /// Whether the resolver's blocking profile-service step may find `name`.
    pub fn profile_needs_network(&self, name: &str) -> bool {
        self.profiles.needs_network(name)
    }

    /// The resolver itself, for the off-thread lookup a pending admin command starts.
    pub fn profile_resolver(&self) -> Arc<dyn ProfileResolver> {
        Arc::clone(&self.profiles)
    }

    /// Whether `enforce-whitelist` is on.
    pub fn enforce_whitelist(&self) -> bool {
        self.enforce_whitelist
    }

    /// The authoritative login check at join ([`AdminSnapshot::check_login`]). An expired ban
    /// found on the way is dropped from memory (Paper's `get`); the file loses it with the
    /// next save of that list.
    pub fn check_login(
        &mut self,
        profile: &GameProfile,
        address: Option<IpAddr>,
        online: usize,
        max_players: u32,
        now_ms: i64,
    ) -> Option<TextComponent> {
        let expired_player = self
            .current
            .banned_players
            .get(&profile.id)
            .is_some_and(|e| e.ban.is_expired(now_ms));
        if expired_player {
            self.edit().banned_players.shift_remove(&profile.id);
            self.publish();
        }
        self.current
            .check_login(profile, address, online, max_players, now_ms)
    }

    /// `/op`: makes a player an operator with `op-permission-level`. `false` when they
    /// already are one (`commands.op.failed`).
    pub fn op(&mut self, user: NameAndId) -> bool {
        if self.current.is_op(user.id) {
            return false;
        }
        let entry = OpEntry {
            user,
            level: self.op_permission_level,
            bypasses_player_limit: false,
        };
        self.edit().ops.insert(entry.user.id, entry);
        self.commit(AdminListKind::Ops, 0);
        true
    }

    /// `/deop`: removes an operator, then kicks unlisted players when the whitelist is
    /// enforced ([`AdminState::kick_unlisted`]). Unchanged when they were not an operator
    /// (`commands.deop.failed`).
    pub fn deop(&mut self, id: Uuid, online: &[OnlinePlayer]) -> Outcome {
        if !self.current.is_op(id) {
            return Outcome::unchanged();
        }
        self.edit().ops.shift_remove(&id);
        self.commit(AdminListKind::Ops, 0);
        Outcome::changed(self.kick_unlisted(online))
    }

    /// `/whitelist add`: `false` when the player is already in `whitelist.json`
    /// (`commands.whitelist.add.failed`; operators are not considered).
    pub fn whitelist_add(&mut self, user: NameAndId) -> bool {
        if self.current.is_whitelisted(user.id) {
            return false;
        }
        self.edit()
            .whitelist
            .insert(user.id, WhitelistEntry { user });
        self.commit(AdminListKind::Whitelist, 0);
        true
    }

    /// `/whitelist remove`: removes a player, then kicks unlisted players when the whitelist
    /// is enforced. Unchanged when they were not listed (`commands.whitelist.remove.failed`).
    pub fn whitelist_remove(&mut self, id: Uuid, online: &[OnlinePlayer]) -> Outcome {
        if !self.current.is_whitelisted(id) {
            return Outcome::unchanged();
        }
        self.edit().whitelist.shift_remove(&id);
        self.commit(AdminListKind::Whitelist, 0);
        Outcome::changed(self.kick_unlisted(online))
    }

    /// Rewrites one `server.properties` key off the game thread, as
    /// `/whitelist on|off` and `/setidletimeout` do.
    pub fn set_property(&self, key: &str, value: &str) {
        self.properties.set(key, value);
    }

    /// `/whitelist on|off`. Turning it on kicks unlisted players when the whitelist is
    /// enforced; turning it off kicks nobody. Unchanged when it already was in that state
    /// (`commands.whitelist.alreadyOn|alreadyOff`).
    ///
    /// A change is persisted as `white-list` in `server.properties` (vanilla rewrites the
    /// file), off the game thread.
    pub fn set_white_list(&mut self, enabled: bool, online: &[OnlinePlayer]) -> Outcome {
        if self.current.white_list == enabled {
            return Outcome::unchanged();
        }
        self.edit().white_list = enabled;
        self.publish();
        self.properties
            .set(WHITE_LIST_KEY, if enabled { "true" } else { "false" });
        let kicks = if enabled {
            self.kick_unlisted(online)
        } else {
            Vec::new()
        };
        Outcome::changed(kicks)
    }

    /// `/whitelist reload`: reads `whitelist.json` again, then kicks unlisted players when the
    /// whitelist is enforced. On a read error the current list is kept.
    pub fn reload_whitelist(&mut self, online: &[OnlinePlayer]) -> Result<Vec<Kick>, StorageError> {
        let AdminListEntries::Whitelist(entries) = self.store.load(AdminListKind::Whitelist)?
        else {
            return Ok(Vec::new());
        };
        self.edit().whitelist = entries.into_iter().map(|e| (e.user.id, e)).collect();
        self.publish();
        Ok(self.kick_unlisted(online))
    }

    /// `/ban`: bans a player and kicks them if they are online (with
    /// `multiplayer.disconnect.banned`, not the reason). Unchanged when a ban in force exists
    /// (`commands.ban.failed`).
    ///
    /// `ban.source` is the command source's name (`Server`, `Rcon` or the player's name) and
    /// `ban.created_ms` the current time; vanilla's `/ban` never sets an expiry.
    pub fn ban(
        &mut self,
        user: NameAndId,
        ban: BanInfo,
        online: &[OnlinePlayer],
        now_ms: i64,
    ) -> Outcome {
        if self.current.player_ban(user.id, now_ms).is_some() {
            return Outcome::unchanged();
        }
        let id = user.id;
        self.edit()
            .banned_players
            .insert(id, PlayerBanEntry { user, ban });
        self.commit(AdminListKind::BannedPlayers, now_ms);
        let kicks = online
            .iter()
            .filter(|player| player.id == id)
            .map(|player| Kick {
                player: player.id,
                reason: texts::banned_kick(),
            })
            .collect();
        Outcome::changed(kicks)
    }

    /// `/pardon`: lifts a player's ban. `false` when there is no ban in force
    /// (`commands.pardon.failed`).
    pub fn pardon(&mut self, id: Uuid, now_ms: i64) -> bool {
        if self.current.player_ban(id, now_ms).is_none() {
            return false;
        }
        self.edit().banned_players.shift_remove(&id);
        self.commit(AdminListKind::BannedPlayers, now_ms);
        true
    }

    /// `/ban-ip`: bans the address text `ip` (an IP literal, or [`texts::ip_text`] of an
    /// online player's address) and kicks every online player connected from it with
    /// `multiplayer.disconnect.ip_banned`. Unchanged when a ban in force exists for that text
    /// (`commands.banip.failed`).
    pub fn ban_ip(
        &mut self,
        ip: String,
        ban: BanInfo,
        online: &[OnlinePlayer],
        now_ms: i64,
    ) -> Outcome {
        if self.current.ip_ban_entry(&ip, now_ms).is_some() {
            return Outcome::unchanged();
        }
        self.edit()
            .banned_ips
            .insert(ip.clone(), IpBanEntry { ip, ban });
        self.commit(AdminListKind::BannedIps, now_ms);
        let current = Arc::clone(&self.current);
        let kicks = online
            .iter()
            .filter(|player| {
                player
                    .address
                    .is_some_and(|address| current.ip_ban(address, now_ms).is_some())
            })
            .map(|player| Kick {
                player: player.id,
                reason: texts::ip_banned_kick(),
            })
            .collect();
        Outcome::changed(kicks)
    }

    /// `/pardon-ip`: lifts the ban of the address text `ip`. `false` when there is no ban in
    /// force (`commands.pardonip.failed`).
    pub fn pardon_ip(&mut self, ip: &str, now_ms: i64) -> bool {
        if self.current.ip_ban_entry(ip, now_ms).is_none() {
            return false;
        }
        self.edit().banned_ips.shift_remove(ip);
        self.commit(AdminListKind::BannedIps, now_ms);
        true
    }

    /// Vanilla's `kickUnlistedPlayers` with Paper's rules: only when `enforce-whitelist` and
    /// `white-list` are both on, every online player who is neither in `whitelist.json` nor
    /// an operator (Paper does not kick operators) is kicked with Paper's whitelist text.
    pub fn kick_unlisted(&self, online: &[OnlinePlayer]) -> Vec<Kick> {
        if !(self.enforce_whitelist && self.current.white_list) {
            return Vec::new();
        }
        online
            .iter()
            .filter(|player| {
                !self.current.is_whitelisted(player.id) && !self.current.is_op(player.id)
            })
            .map(|player| Kick {
                player: player.id,
                reason: texts::not_whitelisted(),
            })
            .collect()
    }

    /// The current lists, made editable (copied first if a published snapshot shares them).
    fn edit(&mut self) -> &mut AdminSnapshot {
        Arc::make_mut(&mut self.current)
    }

    /// Saves list `kind` (ban lists pruned of bans expired at `now_ms`) and publishes.
    fn commit(&mut self, kind: AdminListKind, now_ms: i64) {
        let entries = match kind {
            AdminListKind::Ops => {
                AdminListEntries::Ops(self.current.ops.values().cloned().collect())
            }
            AdminListKind::Whitelist => {
                AdminListEntries::Whitelist(self.current.whitelist.values().cloned().collect())
            }
            AdminListKind::BannedPlayers => {
                self.edit()
                    .banned_players
                    .retain(|_, e| !e.ban.is_expired(now_ms));
                AdminListEntries::BannedPlayers(
                    self.current.banned_players.values().cloned().collect(),
                )
            }
            AdminListKind::BannedIps => {
                self.edit()
                    .banned_ips
                    .retain(|_, e| !e.ban.is_expired(now_ms));
                AdminListEntries::BannedIps(self.current.banned_ips.values().cloned().collect())
            }
        };
        self.store.save(entries);
        self.publish();
    }

    /// Makes the current lists the ones logins are checked against.
    fn publish(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        let mut slot = self
            .shared
            .admin
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = Arc::clone(&self.current);
    }
}

#[cfg(test)]
mod tests;
