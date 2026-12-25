use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use plank_ports::testing::MemoryAdminLists;
use plank_ports::{IoCompletion, IoCompletionSink};

use super::*;

const NOW: i64 = 1_794_766_800_000; // 2026-11-15 18:20:00 UTC
const HOUR: i64 = 3_600_000;

struct NoSink;

impl IoCompletionSink for NoSink {
    fn complete(&self, _completion: IoCompletion) {}
}

fn profile(name: &str) -> GameProfile {
    GameProfile::offline(name)
}

fn user(name: &str) -> NameAndId {
    NameAndId::of(&profile(name))
}

fn ban(reason: Option<&str>, expires_ms: Option<i64>) -> BanInfo {
    BanInfo {
        created_ms: NOW - HOUR,
        source: "Server".to_owned(),
        expires_ms,
        reason: reason.map(str::to_owned),
    }
}

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

fn online(name: &str, address: &str) -> OnlinePlayer {
    OnlinePlayer {
        id: profile(name).id,
        address: Some(ip(address)),
    }
}

struct Fixture {
    admin: AdminState,
    store: Arc<MemoryAdminLists>,
    shared: Arc<SharedState>,
}

fn fixture(lists: AdminLists, settings: &ServerSettings) -> Fixture {
    let store = Arc::new(MemoryAdminLists::new(lists.clone(), Arc::new(NoSink)));
    let shared = Arc::new(SharedState::default());
    let admin = AdminState::new(
        settings,
        Arc::clone(&shared),
        AdminSetup {
            lists,
            store: store.clone(),
            zone: TimeZone::UTC,
            ..AdminSetup::default()
        },
    );
    Fixture {
        admin,
        store,
        shared,
    }
}

fn enforcing() -> ServerSettings {
    ServerSettings {
        white_list: true,
        enforce_whitelist: true,
        ..ServerSettings::default()
    }
}

fn published(shared: &SharedState) -> Arc<AdminSnapshot> {
    Arc::clone(&shared.admin.read().unwrap())
}

// ---------------------------------------------------------------------------------------------
// Login checks
// ---------------------------------------------------------------------------------------------

fn check(snapshot: &AdminSnapshot, name: &str, address: &str, online: usize) -> Option<String> {
    snapshot
        .check_login(&profile(name), Some(ip(address)), online, 2, NOW)
        .map(|reason| match &reason.content {
            plank_types::text::Content::Translatable { key, .. } => key.clone(),
            plank_types::text::Content::Text(text) => text.clone(),
            other => panic!("unexpected content {other:?}"),
        })
}

fn lists_for_checks() -> AdminLists {
    AdminLists {
        ops: vec![
            OpEntry {
                user: user("Op"),
                level: 4,
                bypasses_player_limit: false,
            },
            OpEntry {
                user: user("Vip"),
                level: 0,
                bypasses_player_limit: true,
            },
        ],
        whitelist: vec![
            WhitelistEntry {
                user: user("Listed"),
            },
            WhitelistEntry {
                user: user("BannedListed"),
            },
        ],
        banned_players: vec![
            PlayerBanEntry {
                user: user("Banned"),
                ban: ban(Some("Griefing"), None),
            },
            PlayerBanEntry {
                user: user("BannedListed"),
                ban: ban(None, None),
            },
            PlayerBanEntry {
                user: user("Expired"),
                ban: ban(None, Some(NOW - 1)),
            },
        ],
        banned_ips: vec![IpBanEntry {
            ip: "203.0.113.7".to_owned(),
            ban: ban(Some("spam"), Some(NOW + HOUR)),
        }],
    }
}

#[test]
fn checks_run_in_vanilla_order() {
    let snapshot = AdminSnapshot::new(lists_for_checks(), true, TimeZone::UTC);
    let ban_key = "multiplayer.disconnect.banned.reason";
    // A ban comes first, even for a player who is not whitelisted.
    assert_eq!(
        check(&snapshot, "Banned", "10.0.0.1", 0).as_deref(),
        Some(ban_key)
    );
    assert_eq!(
        check(&snapshot, "BannedListed", "10.0.0.1", 0).as_deref(),
        Some(ban_key)
    );
    // The whitelist comes before the IP ban.
    assert_eq!(
        check(&snapshot, "Stranger", "203.0.113.7", 0).as_deref(),
        Some(texts::NOT_WHITELISTED)
    );
    assert_eq!(
        check(&snapshot, "Listed", "203.0.113.7", 0).as_deref(),
        Some("multiplayer.disconnect.banned_ip.reason")
    );
    // Operators pass the whitelist; an expired ban is no ban.
    assert_eq!(check(&snapshot, "Op", "10.0.0.1", 0), None);
    assert_eq!(
        check(&snapshot, "Expired", "10.0.0.1", 0).as_deref(),
        Some(texts::NOT_WHITELISTED)
    );
    // Full: only an operator entry with bypassesPlayerLimit gets in.
    let full = "multiplayer.disconnect.server_full";
    assert_eq!(
        check(&snapshot, "Listed", "10.0.0.1", 2).as_deref(),
        Some(full)
    );
    assert_eq!(check(&snapshot, "Op", "10.0.0.1", 2).as_deref(), Some(full));
    assert_eq!(check(&snapshot, "Vip", "10.0.0.1", 5), None);
    // With the whitelist off, strangers get in.
    let open = AdminSnapshot::new(lists_for_checks(), false, TimeZone::UTC);
    assert_eq!(check(&open, "Stranger", "10.0.0.1", 0), None);
}

#[test]
fn refusal_texts() {
    let snapshot = AdminSnapshot::new(lists_for_checks(), true, TimeZone::UTC);
    assert_eq!(
        snapshot.check_login(&profile("Banned"), None, 0, 20, NOW),
        Some(TextComponent::translatable(
            "multiplayer.disconnect.banned.reason",
            vec![TextComponent::text("Griefing")]
        ))
    );
    assert_eq!(
        snapshot.check_login(&profile("Stranger"), None, 0, 20, NOW),
        Some(TextComponent::text(
            "You are not whitelisted on this server!"
        ))
    );
    assert_eq!(
        snapshot.check_login(&profile("Listed"), Some(ip("203.0.113.7")), 0, 20, NOW),
        Some(
            TextComponent::translatable(
                "multiplayer.disconnect.banned_ip.reason",
                vec![TextComponent::text("spam")]
            )
            .append(TextComponent::translatable(
                "multiplayer.disconnect.banned_ip.expiration",
                vec![TextComponent::text("2026-11-15 at 19:20:00 UTC")]
            ))
        )
    );
}

#[test]
fn ip_bans_match_other_spellings_of_the_address() {
    let mut lists = AdminLists::default();
    for text in ["::1", "10.0.0.9"] {
        lists.banned_ips.push(IpBanEntry {
            ip: text.to_owned(),
            ban: ban(None, None),
        });
    }
    let snapshot = AdminSnapshot::new(lists, false, TimeZone::UTC);
    assert!(snapshot.ip_ban(Ipv6Addr::LOCALHOST.into(), NOW).is_some());
    assert!(
        snapshot
            .ip_ban(Ipv4Addr::new(10, 0, 0, 9).to_ipv6_mapped().into(), NOW)
            .is_some()
    );
    assert!(snapshot.ip_ban(ip("10.0.0.10"), NOW).is_none());
    assert!(snapshot.ip_ban_entry("0:0:0:0:0:0:0:1", NOW).is_none());
}

// ---------------------------------------------------------------------------------------------
// State and mutations
// ---------------------------------------------------------------------------------------------

#[test]
fn the_first_snapshot_is_published() {
    let f = fixture(lists_for_checks(), &enforcing());
    let snapshot = published(&f.shared);
    assert!(snapshot.white_list());
    assert_eq!(snapshot.op_level(profile("Op").id), 4);
    assert_eq!(f.admin.op_level(profile("Nobody").id), 0);
    assert_eq!(snapshot.whitelist_names(), vec!["Listed", "BannedListed"]);
}

#[test]
fn op_and_deop() {
    let settings = ServerSettings {
        op_permission_level: 3,
        ..enforcing()
    };
    let mut f = fixture(AdminLists::default(), &settings);
    let before = published(&f.shared);
    assert!(f.admin.op(user("Alex")));
    assert!(!f.admin.op(user("Alex")));
    assert_eq!(f.admin.op_level(profile("Alex").id), 3);
    // The published snapshot changed; the old one is untouched.
    assert_eq!(published(&f.shared).op_level(profile("Alex").id), 3);
    assert!(!before.is_op(profile("Alex").id));
    assert_eq!(f.store.lists().ops.len(), 1);

    // Deop with the whitelist enforced: Alex is no longer an op and not listed.
    let players = [online("Alex", "10.0.0.1")];
    let outcome = f.admin.deop(profile("Alex").id, &players);
    assert!(outcome.changed);
    assert_eq!(
        outcome.kicks,
        vec![Kick {
            player: profile("Alex").id,
            reason: texts::not_whitelisted(),
        }]
    );
    assert!(f.store.lists().ops.is_empty());
    assert_eq!(
        f.admin.deop(profile("Alex").id, &players),
        Outcome::default()
    );
}

#[test]
fn whitelist_changes_and_enforcement() {
    let mut f = fixture(
        AdminLists {
            ops: vec![OpEntry {
                user: user("Op"),
                level: 4,
                bypasses_player_limit: false,
            }],
            ..AdminLists::default()
        },
        &ServerSettings {
            white_list: false,
            enforce_whitelist: true,
            ..ServerSettings::default()
        },
    );
    let players = [
        online("Op", "10.0.0.1"),
        online("Listed", "10.0.0.2"),
        online("Stranger", "10.0.0.3"),
    ];
    assert!(f.admin.whitelist_add(user("Listed")));
    assert!(!f.admin.whitelist_add(user("Listed")));
    assert_eq!(f.store.lists().whitelist.len(), 1);
    // Turning the whitelist on kicks the stranger only (Paper keeps operators).
    let on = f.admin.set_white_list(true, &players);
    assert!(on.changed);
    assert_eq!(
        on.kicks.iter().map(|k| k.player).collect::<Vec<_>>(),
        vec![profile("Stranger").id]
    );
    assert!(published(&f.shared).white_list());
    assert_eq!(f.admin.set_white_list(true, &players), Outcome::default());
    // Removing a listed player kicks them; an unlisted one is unchanged.
    let removed = f
        .admin
        .whitelist_remove(profile("Listed").id, &players[..2]);
    assert!(removed.changed);
    assert_eq!(removed.kicks.len(), 1);
    assert_eq!(removed.kicks[0].player, profile("Listed").id);
    assert!(
        !f.admin
            .whitelist_remove(profile("Listed").id, &players)
            .changed
    );
    // Off kicks nobody.
    let off = f.admin.set_white_list(false, &players);
    assert!(off.changed && off.kicks.is_empty());
}

#[test]
fn no_kicks_without_enforcement() {
    let settings = ServerSettings {
        white_list: true,
        ..ServerSettings::default()
    };
    let mut f = fixture(AdminLists::default(), &settings);
    assert!(!f.admin.enforce_whitelist());
    assert!(
        f.admin
            .kick_unlisted(&[online("Stranger", "10.0.0.3")])
            .is_empty()
    );
    assert!(f.admin.set_white_list(false, &[]).changed);
}

#[test]
fn reload_reads_the_store() {
    let mut f = fixture(AdminLists::default(), &enforcing());
    f.store
        .save(AdminListEntries::Whitelist(vec![WhitelistEntry {
            user: user("FromFile"),
        }]));
    let kicks = f
        .admin
        .reload_whitelist(&[online("FromFile", "10.0.0.1"), online("Other", "10.0.0.2")])
        .unwrap();
    assert_eq!(
        kicks.iter().map(|k| k.player).collect::<Vec<_>>(),
        vec![profile("Other").id]
    );
    assert!(published(&f.shared).is_whitelisted(profile("FromFile").id));
}

#[test]
fn ban_and_pardon() {
    let mut f = fixture(AdminLists::default(), &ServerSettings::default());
    let players = [
        online("Target", "10.0.0.1"),
        online("Bystander", "10.0.0.2"),
    ];
    let outcome = f
        .admin
        .ban(user("Target"), ban(Some("Griefing"), None), &players, NOW);
    assert!(outcome.changed);
    assert_eq!(
        outcome.kicks,
        vec![Kick {
            player: profile("Target").id,
            reason: TextComponent::translatable("multiplayer.disconnect.banned", vec![]),
        }]
    );
    assert!(
        !f.admin
            .ban(user("Target"), ban(None, None), &players, NOW)
            .changed
    );
    assert_eq!(f.store.lists().banned_players.len(), 1);
    assert!(
        published(&f.shared)
            .check_login(&profile("Target"), None, 0, 20, NOW)
            .is_some()
    );
    assert!(f.admin.pardon(profile("Target").id, NOW));
    assert!(!f.admin.pardon(profile("Target").id, NOW));
    assert!(f.store.lists().banned_players.is_empty());
}

#[test]
fn expired_bans_are_absent_and_pruned_on_save() {
    let mut f = fixture(
        AdminLists {
            banned_players: vec![PlayerBanEntry {
                user: user("Temp"),
                ban: ban(None, Some(NOW + HOUR)),
            }],
            ..AdminLists::default()
        },
        &ServerSettings::default(),
    );
    let later = NOW + 2 * HOUR;
    assert!(!f.admin.pardon(profile("Temp").id, later));
    // Banning someone else saves the list without the expired ban.
    assert!(
        f.admin
            .ban(user("Other"), ban(None, None), &[], later)
            .changed
    );
    let saved = f.store.lists().banned_players;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].user, user("Other"));
    // A ban that expired can be issued again.
    assert!(
        f.admin
            .ban(user("Temp"), ban(None, None), &[], later)
            .changed
    );
}

#[test]
fn the_join_check_drops_an_expired_ban_from_memory() {
    let mut f = fixture(
        AdminLists {
            banned_players: vec![PlayerBanEntry {
                user: user("Temp"),
                ban: ban(None, Some(NOW + HOUR)),
            }],
            ..AdminLists::default()
        },
        &ServerSettings {
            white_list: false,
            ..ServerSettings::default()
        },
    );
    assert!(
        f.admin
            .check_login(&profile("Temp"), None, 0, 20, NOW)
            .is_some()
    );
    let later = NOW + 2 * HOUR;
    assert_eq!(
        f.admin.check_login(&profile("Temp"), None, 0, 20, later),
        None
    );
    assert_eq!(published(&f.shared).banned_players(0).count(), 0);
}

#[test]
fn ban_ip_kicks_everyone_on_the_address() {
    let mut f = fixture(AdminLists::default(), &ServerSettings::default());
    let players = [
        online("A", "203.0.113.7"),
        online("B", "203.0.113.8"),
        OnlinePlayer {
            id: profile("C").id,
            address: Some(Ipv4Addr::new(203, 0, 113, 7).to_ipv6_mapped().into()),
        },
        OnlinePlayer {
            id: profile("D").id,
            address: None,
        },
    ];
    let outcome = f.admin.ban_ip(
        texts::ip_text(ip("203.0.113.7")),
        ban(Some("spam"), None),
        &players,
        NOW,
    );
    assert!(outcome.changed);
    assert_eq!(
        outcome.kicks.iter().map(|k| k.player).collect::<Vec<_>>(),
        vec![profile("A").id, profile("C").id]
    );
    assert!(
        outcome
            .kicks
            .iter()
            .all(|k| k.reason == texts::ip_banned_kick())
    );
    assert!(
        !f.admin
            .ban_ip("203.0.113.7".to_owned(), ban(None, None), &players, NOW)
            .changed
    );
    assert_eq!(f.store.lists().banned_ips.len(), 1);
    assert!(f.admin.pardon_ip("203.0.113.7", NOW));
    assert!(!f.admin.pardon_ip("203.0.113.7", NOW));
    assert!(f.store.lists().banned_ips.is_empty());
}
