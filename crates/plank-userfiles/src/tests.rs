//! File-level tests: golden round trips, startup saves, corrupt files, the writer.

use std::sync::Mutex;

use plank_ports::{BanInfo, IpBanEntry, NameAndId, OpEntry, PlayerBanEntry, WhitelistEntry};
use uuid::Uuid;

use super::*;

const OPS: &str = include_str!("../tests/data/ops.json");
const WHITELIST: &str = include_str!("../tests/data/whitelist.json");
const BANNED_PLAYERS: &str = include_str!("../tests/data/banned-players.json");
const BANNED_IPS: &str = include_str!("../tests/data/banned-ips.json");

#[derive(Default)]
struct Recorder(Mutex<Vec<IoCompletion>>);

impl IoCompletionSink for Recorder {
    fn complete(&self, completion: IoCompletion) {
        self.0.lock().unwrap().push(completion);
    }
}

use plank_ports::IoCompletion;

fn store(dir: &Path) -> (UserFiles, Arc<Recorder>) {
    let sink = Arc::new(Recorder::default());
    let files = UserFiles::with_time_zone(dir, sink.clone(), TimeZone::UTC);
    (files, sink)
}

fn write(dir: &Path, name: &str, text: &str) {
    std::fs::write(dir.join(name), text).unwrap();
}

fn read(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).unwrap()
}

fn user(id: &str, name: &str) -> NameAndId {
    NameAndId {
        id: Uuid::parse_str(id).unwrap(),
        name: name.to_owned(),
    }
}

/// `2026-11-15 18:20:00 +0000` plus `seconds`.
fn at(seconds: i64) -> i64 {
    1_794_766_800_000 + seconds * 1000
}

#[test]
fn golden_files_load_as_paper_wrote_them() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "ops.json", OPS);
    write(dir.path(), "whitelist.json", WHITELIST);
    write(dir.path(), "banned-players.json", BANNED_PLAYERS);
    write(dir.path(), "banned-ips.json", BANNED_IPS);
    let (files, sink) = store(dir.path());
    let lists = files.load_all().unwrap();

    assert_eq!(
        lists.ops,
        vec![
            OpEntry {
                user: user("853c80ef-3c37-49fd-aa49-938b674adae6", "jeb_"),
                level: 4,
                bypasses_player_limit: false,
            },
            OpEntry {
                user: user("069a79f4-44e9-4726-a5be-fca90e38aaf5", "Notch"),
                level: 2,
                bypasses_player_limit: true,
            },
        ]
    );
    assert_eq!(
        lists.whitelist,
        vec![WhitelistEntry {
            user: user("5627dd98-e6be-3c21-b8a8-e92344183641", "Alex"),
        }]
    );
    assert_eq!(
        lists.banned_players,
        vec![
            PlayerBanEntry {
                user: user("7a1c8d0e-6f2b-3b5e-9c55-2c1d1b8f3e10", "Griefer"),
                ban: BanInfo {
                    created_ms: at(0),
                    source: "Rcon".to_owned(),
                    expires_ms: None,
                    reason: Some("Griefing <spawn>".to_owned()),
                },
            },
            PlayerBanEntry {
                user: user("0f8f2a4b-1c3d-3e5f-8a7b-9c0d1e2f3a4b", "Temp"),
                ban: BanInfo {
                    created_ms: at(90),
                    source: "Server".to_owned(),
                    expires_ms: Some(4_070_908_800_000),
                    reason: None,
                },
            },
        ]
    );
    assert_eq!(
        lists.banned_ips,
        vec![IpBanEntry {
            ip: "203.0.113.7".to_owned(),
            ban: BanInfo {
                created_ms: at(120),
                source: "Rcon".to_owned(),
                expires_ms: None,
                reason: Some("spam".to_owned()),
            },
        }]
    );

    // The startup saves write the same bytes back.
    files.shutdown();
    assert_eq!(read(dir.path(), "ops.json"), OPS);
    assert_eq!(read(dir.path(), "whitelist.json"), WHITELIST);
    assert_eq!(read(dir.path(), "banned-players.json"), BANNED_PLAYERS);
    assert_eq!(read(dir.path(), "banned-ips.json"), BANNED_IPS);
    assert!(sink.0.lock().unwrap().is_empty());
}

#[test]
fn saved_lists_match_the_golden_files() {
    let dir = tempfile::tempdir().unwrap();
    let golden = tempfile::tempdir().unwrap();
    write(golden.path(), "ops.json", OPS);
    write(golden.path(), "whitelist.json", WHITELIST);
    write(golden.path(), "banned-players.json", BANNED_PLAYERS);
    write(golden.path(), "banned-ips.json", BANNED_IPS);
    let lists = {
        let (files, _) = store(golden.path());
        files.load_all().unwrap()
    };

    let (files, _) = store(dir.path());
    files.save(AdminListEntries::Ops(lists.ops));
    files.save(AdminListEntries::Whitelist(lists.whitelist));
    files.save(AdminListEntries::BannedPlayers(lists.banned_players));
    files.save(AdminListEntries::BannedIps(lists.banned_ips));
    files.shutdown();
    assert_eq!(read(dir.path(), "ops.json"), OPS);
    assert_eq!(read(dir.path(), "whitelist.json"), WHITELIST);
    assert_eq!(read(dir.path(), "banned-players.json"), BANNED_PLAYERS);
    assert_eq!(read(dir.path(), "banned-ips.json"), BANNED_IPS);
}

#[test]
fn a_fresh_folder_gets_four_empty_files() {
    let dir = tempfile::tempdir().unwrap();
    let (files, _) = store(dir.path());
    assert_eq!(files.load_all().unwrap(), AdminLists::default());
    files.shutdown();
    for kind in KINDS {
        assert_eq!(read(dir.path(), file_name(kind)), "[]", "{kind:?}");
    }
    // No temporary file is left behind.
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names.len(), 4, "{names:?}");
}

#[test]
fn the_whitelist_is_not_rewritten_at_startup() {
    let dir = tempfile::tempdir().unwrap();
    let hand_written = "[{\"uuid\":\"5627dd98-e6be-3c21-b8a8-e92344183641\",\"name\":\"Alex\"}]";
    write(dir.path(), "whitelist.json", hand_written);
    write(dir.path(), "ops.json", "[ ]");
    let (files, _) = store(dir.path());
    assert_eq!(files.load_all().unwrap().whitelist.len(), 1);
    files.shutdown();
    assert_eq!(read(dir.path(), "whitelist.json"), hand_written);
    assert_eq!(read(dir.path(), "ops.json"), "[]");
}

#[test]
fn expired_bans_are_dropped_at_load_and_vanish_from_the_file() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "banned-players.json",
        r#"[{"uuid": "7a1c8d0e-6f2b-3b5e-9c55-2c1d1b8f3e10", "name": "Old",
             "created": "2019-01-01 00:00:00 +0000", "source": "Server",
             "expires": "2020-01-01 00:00:00 +0000"}]"#,
    );
    let (files, _) = store(dir.path());
    assert!(files.load_all().unwrap().banned_players.is_empty());
    files.shutdown();
    assert_eq!(read(dir.path(), "banned-players.json"), "[]");
}

#[test]
fn a_corrupt_file_is_backed_up_and_the_list_starts_empty() {
    let dir = tempfile::tempdir().unwrap();
    let broken = "[{\"uuid\": \"853c80ef-3c37-49fd-aa49-938b674adae6\", \"name\": ";
    write(dir.path(), "ops.json", broken);
    let (files, _) = store(dir.path());
    assert!(files.load_all().unwrap().ops.is_empty());
    files.shutdown();
    assert_eq!(read(dir.path(), "ops.json.backup"), broken);
    assert_eq!(read(dir.path(), "ops.json"), "[]");
}

#[test]
fn entries_before_a_bad_element_survive_the_backup() {
    let dir = tempfile::tempdir().unwrap();
    let text = r#"[{"uuid": "7a1c8d0e-6f2b-3b5e-9c55-2c1d1b8f3e10", "name": "Kept"},
                   {"name": "NoUuid"}]"#;
    write(dir.path(), "banned-players.json", text);
    let (files, _) = store(dir.path());
    let bans = files.load_all().unwrap().banned_players;
    assert_eq!(bans.len(), 1);
    assert_eq!(bans[0].user.name, "Kept");
    files.shutdown();
    assert_eq!(read(dir.path(), "banned-players.json.backup"), text);
    assert!(read(dir.path(), "banned-players.json").contains("\"Kept\""));
}

#[test]
fn reload_reads_after_pending_saves() {
    let dir = tempfile::tempdir().unwrap();
    let (files, _) = store(dir.path());
    files.load_all().unwrap();
    let entries = vec![WhitelistEntry {
        user: user("5627dd98-e6be-3c21-b8a8-e92344183641", "Alex"),
    }];
    files.save(AdminListEntries::Whitelist(entries.clone()));
    assert_eq!(
        files.load(AdminListKind::Whitelist).unwrap(),
        AdminListEntries::Whitelist(entries)
    );
}

#[test]
fn the_last_save_wins_and_saves_after_shutdown_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let (files, _) = store(dir.path());
    for level in 0..=4 {
        files.save(AdminListEntries::Ops(vec![OpEntry {
            user: user("853c80ef-3c37-49fd-aa49-938b674adae6", "jeb_"),
            level,
            bypasses_player_limit: false,
        }]));
    }
    files.shutdown();
    assert!(read(dir.path(), "ops.json").contains("\"level\": 4"));
    files.save(AdminListEntries::Ops(Vec::new()));
    files.shutdown();
    assert!(read(dir.path(), "ops.json").contains("\"level\": 4"));
}

#[test]
fn failed_saves_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("does-not-exist");
    let (files, sink) = store(&missing);
    files.save(AdminListEntries::BannedIps(Vec::new()));
    files.shutdown();
    let completions = sink.0.lock().unwrap();
    assert!(
        matches!(
            completions.as_slice(),
            [IoCompletion::AdminListSaveFailed {
                kind: AdminListKind::BannedIps,
                ..
            }]
        ),
        "{completions:?}"
    );
}

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Runs `body` and returns the lines it logged.
fn logged(body: impl FnOnce()) -> Vec<String> {
    let logs = Logs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .finish();
    tracing::subscriber::with_default(subscriber, body);
    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    text.lines().map(|line| line.trim().to_owned()).collect()
}

/// A folder under a list's name cannot be read as a file, by any user.
#[test]
fn a_ban_or_white_list_that_cannot_be_read_stops_the_load() {
    for name in ["banned-players.json", "banned-ips.json", "whitelist.json"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(name)).unwrap();
        let (files, sink) = store(dir.path());
        let error = files.load_all().unwrap_err().to_string();
        assert!(error.contains(name), "{error}");
        assert!(error.contains("Plank does not start without it"), "{error}");
        files.shutdown();
        assert!(sink.0.lock().unwrap().is_empty());
        assert!(!dir.path().join("ops.json").exists());
    }
}

#[test]
fn an_operator_list_that_cannot_be_read_is_never_written() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("ops.json")).unwrap();
    let lines = logged(|| {
        let (files, sink) = store(dir.path());
        assert!(files.load_all().unwrap().ops.is_empty());
        assert!(files.unreadable(AdminListKind::Ops));
        assert!(!files.unreadable(AdminListKind::BannedPlayers));
        files.save(AdminListEntries::Ops(Vec::new()));
        files.shutdown();
        assert!(sink.0.lock().unwrap().is_empty(), "a save was tried");
    });
    let errors: Vec<_> = lines.iter().filter(|line| line.contains("ERROR")).collect();
    assert_eq!(errors.len(), 1, "{lines:?}");
    assert!(
        errors[0].contains("Failed to load operators list") && errors[0].contains("ops.json"),
        "{lines:?}"
    );
    assert!(!dir.path().join("ops.json.tmp").exists());
}

/// A file without read access, in a folder that may be written: replacing it would work.
/// The system lets the administrator read it anyway, so there the test has nothing to show.
#[cfg(unix)]
#[test]
fn an_operator_file_without_read_access_keeps_its_entries() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "ops.json", OPS);
    let path = dir.path().join("ops.json");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&path).is_ok() {
        return;
    }
    let (files, _) = store(dir.path());
    files.load_all().unwrap();
    files.save(AdminListEntries::Ops(Vec::new()));
    files.shutdown();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(read(dir.path(), "ops.json"), OPS);
}

#[test]
fn a_reload_that_cannot_read_blocks_saves_until_one_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("whitelist.json");
    let (files, sink) = store(dir.path());
    files.load_all().unwrap();
    files.load(AdminListKind::Whitelist).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(files.load(AdminListKind::Whitelist).is_err());
    assert!(files.unreadable(AdminListKind::Whitelist));
    std::fs::remove_dir(&path).unwrap();
    write(dir.path(), "whitelist.json", WHITELIST);
    files.save(AdminListEntries::Whitelist(Vec::new()));
    files.load(AdminListKind::Whitelist).unwrap();
    assert!(!files.unreadable(AdminListKind::Whitelist));
    assert_eq!(read(dir.path(), "whitelist.json"), WHITELIST);
    files.save(AdminListEntries::Whitelist(Vec::new()));
    files.shutdown();
    assert_eq!(read(dir.path(), "whitelist.json"), "[]");
    assert!(sink.0.lock().unwrap().is_empty());
}

/// A corrupt ban list beside a list that stops the start: nothing may be recovered then, or
/// the good bans are gone at the next start.
#[test]
fn a_start_that_stops_leaves_a_corrupt_ban_list_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let text = r#"[{"uuid": "7a1c8d0e-6f2b-3b5e-9c55-2c1d1b8f3e10", "name": "Kept"},
                   {"name": "NoUuid"}]"#;
    write(dir.path(), "banned-players.json", text);
    std::fs::create_dir(dir.path().join("banned-ips.json")).unwrap();
    let (files, _) = store(dir.path());
    files.load_all().unwrap_err();
    files.shutdown();
    assert_eq!(read(dir.path(), "banned-players.json"), text);
    assert!(!dir.path().join("banned-players.json.backup").exists());

    std::fs::remove_dir(dir.path().join("banned-ips.json")).unwrap();
    let (files, _) = store(dir.path());
    let bans = files.load_all().unwrap().banned_players;
    files.shutdown();
    assert_eq!(bans.len(), 1);
    assert!(read(dir.path(), "banned-players.json").contains("Kept"));
}

#[cfg(unix)]
#[test]
fn a_link_to_nothing_is_a_list_that_cannot_be_read() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let bans = dir.path().join("banned-players.json");
    symlink(dir.path().join("gone"), &bans).unwrap();
    let (files, _) = store(dir.path());
    let error = files.load_all().unwrap_err().to_string();
    files.shutdown();
    assert!(error.contains("points to nothing"), "{error}");
    assert!(bans.is_symlink());

    std::fs::remove_file(&bans).unwrap();
    let ops = dir.path().join("ops.json");
    symlink(dir.path().join("gone"), &ops).unwrap();
    let (files, _) = store(dir.path());
    assert!(files.load_all().unwrap().ops.is_empty());
    assert!(files.unreadable(AdminListKind::Ops));
    files.shutdown();
    assert!(ops.is_symlink());
}

#[test]
fn a_white_list_that_is_off_does_not_stop_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("whitelist.json");
    std::fs::create_dir(&path).unwrap();
    check_lists(dir.path(), true).unwrap_err();
    check_lists(dir.path(), false).unwrap();
    let lines = logged(|| {
        let (files, sink) = store(dir.path());
        let files = files.white_list(false);
        files.load_all().unwrap();
        assert!(files.unreadable(AdminListKind::Whitelist));
        files.save(AdminListEntries::Whitelist(Vec::new()));
        files.shutdown();
        assert!(sink.0.lock().unwrap().is_empty());
    });
    let errors: Vec<_> = lines.iter().filter(|line| line.contains("ERROR")).collect();
    assert_eq!(errors.len(), 1, "{lines:?}");
    assert!(errors[0].contains("whitelist.json"), "{lines:?}");
}

/// The lists a start was told to go on without are empty, never written, and said so.
#[test]
fn a_list_left_out_loads_empty_and_is_never_written() {
    let dir = tempfile::tempdir().unwrap();
    let names = ["banned-players.json", "banned-ips.json", "whitelist.json"];
    for name in names {
        std::fs::create_dir(dir.path().join(name)).unwrap();
    }
    let unread: Vec<_> = unreadable_lists(dir.path(), true)
        .into_iter()
        .map(|(kind, _)| kind)
        .collect();
    assert_eq!(unread.len(), 3);
    let lines = logged(|| {
        let (files, sink) = store(dir.path());
        let files = files.without(&unread);
        let lists = files.load_all().unwrap();
        assert!(lists.banned_players.is_empty() && lists.whitelist.is_empty());
        for kind in &unread {
            assert!(files.unreadable(*kind));
        }
        files.save(AdminListEntries::BannedPlayers(Vec::new()));
        files.shutdown();
        assert!(sink.0.lock().unwrap().is_empty(), "a save was tried");
    });
    let warned = |text: &str| {
        lines
            .iter()
            .filter(|line| line.contains("WARN") && line.contains(text))
            .count()
    };
    assert_eq!(warned("do not work in this run"), 2, "{lines:?}");
    assert_eq!(warned("only operators can join"), 1, "{lines:?}");
}
