//! An immutable view of the admin lists, shared with the login path.

use std::net::IpAddr;

use indexmap::IndexMap;
use jiff::tz::TimeZone;
use plank_ports::{AdminLists, IpBanEntry, OpEntry, PlayerBanEntry, WhitelistEntry};
use plank_types::{GameProfile, TextComponent};
use uuid::Uuid;

use super::texts;

/// The admin lists and the `white-list` switch at one moment.
///
/// The game thread owns the current lists ([`AdminState`](super::AdminState)) and publishes a
/// new snapshot after every change, so network tasks deciding logins read a consistent view
/// without touching game state. Players are keyed by UUID (names are informational, as in
/// vanilla); IP bans by the address text as stored. Iteration follows insertion order.
#[derive(Debug, Clone)]
pub struct AdminSnapshot {
    pub(super) white_list: bool,
    pub(super) ops: IndexMap<Uuid, OpEntry>,
    pub(super) whitelist: IndexMap<Uuid, WhitelistEntry>,
    pub(super) banned_players: IndexMap<Uuid, PlayerBanEntry>,
    pub(super) banned_ips: IndexMap<String, IpBanEntry>,
    pub(super) zone: TimeZone,
}

impl Default for AdminSnapshot {
    /// No entries and the whitelist off: what a server without admin lists admits.
    fn default() -> Self {
        Self::new(AdminLists::default(), false, TimeZone::UTC)
    }
}

impl AdminSnapshot {
    /// The snapshot of `lists` (later duplicates replace earlier ones), with dates shown in
    /// `zone`.
    pub fn new(lists: AdminLists, white_list: bool, zone: TimeZone) -> Self {
        Self {
            white_list,
            ops: lists.ops.into_iter().map(|e| (e.user.id, e)).collect(),
            whitelist: lists
                .whitelist
                .into_iter()
                .map(|e| (e.user.id, e))
                .collect(),
            banned_players: lists
                .banned_players
                .into_iter()
                .map(|e| (e.user.id, e))
                .collect(),
            banned_ips: lists
                .banned_ips
                .into_iter()
                .map(|e| (e.ip.clone(), e))
                .collect(),
            zone,
        }
    }

    /// Whether `white-list` is on.
    pub fn white_list(&self) -> bool {
        self.white_list
    }

    /// The time zone of dates shown to players.
    pub fn zone(&self) -> &TimeZone {
        &self.zone
    }

    /// A player's operator entry.
    pub fn op(&self, id: Uuid) -> Option<&OpEntry> {
        self.ops.get(&id)
    }

    /// Whether a player is an operator (of any level, even 0).
    pub fn is_op(&self, id: Uuid) -> bool {
        self.ops.contains_key(&id)
    }

    /// A player's command permission level: their operator level, else 0
    /// (`MinecraftServer.getProfilePermissions`).
    pub fn op_level(&self, id: Uuid) -> u8 {
        self.op(id).map_or(0, |op| op.level)
    }

    /// Whether a player may join a full server (an operator entry with
    /// `bypassesPlayerLimit`).
    pub fn bypasses_player_limit(&self, id: Uuid) -> bool {
        self.op(id).is_some_and(|op| op.bypasses_player_limit)
    }

    /// Whether a player is in `whitelist.json` (operators are not considered: `/whitelist
    /// add|remove` look only at the file).
    pub fn is_whitelisted(&self, id: Uuid) -> bool {
        self.whitelist.contains_key(&id)
    }

    /// Whether a player may pass the whitelist: it is off, or they are an operator or
    /// whitelisted (`PlayerList.isWhiteListed`).
    pub fn passes_whitelist(&self, id: Uuid) -> bool {
        !self.white_list || self.is_op(id) || self.is_whitelisted(id)
    }

    /// A player's ban, unless it has expired at `now_ms`.
    pub fn player_ban(&self, id: Uuid, now_ms: i64) -> Option<&PlayerBanEntry> {
        self.banned_players
            .get(&id)
            .filter(|entry| !entry.ban.is_expired(now_ms))
    }

    /// The ban of the address text `ip` exactly as stored (`/ban-ip`, `/pardon-ip`), unless
    /// it has expired.
    pub fn ip_ban_entry(&self, ip: &str, now_ms: i64) -> Option<&IpBanEntry> {
        self.banned_ips
            .get(ip)
            .filter(|entry| !entry.ban.is_expired(now_ms))
    }

    /// The ban matching a connection's address, unless it has expired.
    ///
    /// The stored text is compared with the address in Java's form ([`texts::ip_text`]), and
    /// entries holding another spelling of the same address (`::1`) match too. Vanilla cuts
    /// the connection's address at the first `:`, so its IPv6 bans never match; Plank matches
    /// the full address (a known difference).
    pub fn ip_ban(&self, address: IpAddr, now_ms: i64) -> Option<&IpBanEntry> {
        let address = address.to_canonical();
        self.ip_ban_entry(&texts::ip_text(address), now_ms)
            .or_else(|| {
                self.banned_ips.values().find(|entry| {
                    entry
                        .ip
                        .parse::<IpAddr>()
                        .is_ok_and(|ip| ip.to_canonical() == address)
                        && !entry.ban.is_expired(now_ms)
                })
            })
    }

    /// Every operator.
    pub fn ops(&self) -> impl Iterator<Item = &OpEntry> {
        self.ops.values()
    }

    /// Every whitelisted player.
    pub fn whitelist(&self) -> impl Iterator<Item = &WhitelistEntry> {
        self.whitelist.values()
    }

    /// The names in `whitelist.json` (`/whitelist list`).
    pub fn whitelist_names(&self) -> Vec<String> {
        self.whitelist().map(|e| e.user.name.clone()).collect()
    }

    /// Every player ban still in force at `now_ms` (`/banlist players`).
    pub fn banned_players(&self, now_ms: i64) -> impl Iterator<Item = &PlayerBanEntry> {
        self.banned_players
            .values()
            .filter(move |e| !e.ban.is_expired(now_ms))
    }

    /// Every IP ban still in force at `now_ms` (`/banlist ips`).
    pub fn banned_ips(&self, now_ms: i64) -> impl Iterator<Item = &IpBanEntry> {
        self.banned_ips
            .values()
            .filter(move |e| !e.ban.is_expired(now_ms))
    }

    /// The login checks in vanilla's order (`PlayerList.canPlayerLogin`) with Paper's texts:
    /// player ban, whitelist, IP ban, full server. Returns the refusal, or `None` to admit.
    ///
    /// `address` is the player's address (`None` skips the IP ban check: in-memory clients);
    /// `online` is the number of players already in the game; operators with
    /// `bypassesPlayerLimit` may exceed `max_players`.
    pub fn check_login(
        &self,
        profile: &GameProfile,
        address: Option<IpAddr>,
        online: usize,
        max_players: u32,
        now_ms: i64,
    ) -> Option<TextComponent> {
        let id = profile.id;
        if let Some(entry) = self.player_ban(id, now_ms) {
            return Some(texts::banned_login(&entry.ban, &self.zone));
        }
        if !self.passes_whitelist(id) {
            return Some(texts::not_whitelisted());
        }
        if let Some(entry) = address.and_then(|address| self.ip_ban(address, now_ms)) {
            return Some(texts::ip_banned_login(&entry.ban, &self.zone));
        }
        let max = usize::try_from(max_players).unwrap_or(usize::MAX);
        if online >= max && !self.bypasses_player_limit(id) {
            return Some(texts::server_full());
        }
        None
    }
}
