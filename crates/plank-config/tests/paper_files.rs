//! The files of a Paper server: the proxy settings read from them.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used)]

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use plank_config::{ConfigError, PlankConfig};
use plank_data::game_version::GameVersion;

const BOTH: [GameVersion; 2] = [GameVersion::V26_3, GameVersion::V26_4];
const SECRET: &str = "s3cret-Forwarding-Key";

/// A server folder under the system temp dir, removed on drop.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "plank-paper-files-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn with(files: &[(&str, &str)]) -> Self {
        let folder = Self::new();
        for (name, text) in files {
            folder.write(name, text.as_bytes());
        }
        folder
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn load(&self, version: GameVersion) -> Result<PlankConfig, ConfigError> {
        PlankConfig::load_for(&self.0, Some(version), |_| None)
    }

    fn loaded(&self, version: GameVersion) -> PlankConfig {
        self.load(version).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn velocity_yml(enabled: &str, secret: &str) -> String {
    format!(
        "_version: 31\nproxies:\n  velocity:\n    enabled: {enabled}\n    online-mode: false\n    \
         secret: {secret}\n"
    )
}

/// The `paper-global.yml` text refused at load, with the message.
fn refused(files: &[(&str, &str)], version: GameVersion) -> String {
    let error = Folder::with(files)
        .load(version)
        .err()
        .unwrap_or_else(|| panic!("{files:?} should stop the start"));
    let text = format!("{error} {error:?}");
    assert!(
        !text.contains(SECRET),
        "the error quotes the secret: {text}"
    );
    text
}

#[test]
fn a_folder_without_files_keeps_the_defaults() {
    for version in BOTH {
        let folder = Folder::new();
        let config = folder.loaded(version);
        assert_eq!(config.proxies, PlankConfig::default().proxies);
        assert_eq!(config.world.game_version, version);
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
    }
}

#[test]
fn velocity_is_read_from_paper_global_and_the_file_is_left_alone() {
    for version in BOTH {
        let text = velocity_yml("true", &format!("'{SECRET}'"));
        let folder = Folder::with(&[("config/paper-global.yml", &text)]);
        // A second load is a second start: nothing the first one did may change it.
        for _start in 0..2 {
            let config = folder.loaded(version);
            assert!(config.effective_velocity_enabled());
            assert!(!config.proxies.velocity.online_mode);
            assert_eq!(config.proxies.velocity.secret, SECRET);
        }
        assert_eq!(
            fs::read_to_string(folder.path().join("config/paper-global.yml")).unwrap(),
            text
        );
        assert!(!folder.path().join("plank.toml").exists());
    }
}

#[test]
fn plank_toml_wins_key_by_key() {
    let toml = |enabled: Option<bool>| {
        enabled.map_or_else(String::new, |on| {
            format!("[proxies.velocity]\nenabled = {on}\n")
        })
    };
    for version in BOTH {
        for in_toml in [None, Some(false), Some(true)] {
            for in_paper in [None, Some(false), Some(true)] {
                let folder = Folder::new();
                if let Some(on) = in_paper {
                    let text = velocity_yml(&on.to_string(), SECRET);
                    folder.write("config/paper-global.yml", text.as_bytes());
                }
                if in_toml.is_some() {
                    folder.write("plank.toml", toml(in_toml).as_bytes());
                }
                let config = folder.loaded(version);
                let expected = in_toml.or(in_paper).unwrap_or(false);
                let case = format!("{version:?} toml {in_toml:?} paper {in_paper:?}");
                assert_eq!(config.proxies.velocity.enabled, expected, "{case}");
                // The other keys still come from the Paper file.
                assert_eq!(
                    config.proxies.velocity.secret,
                    if in_paper.is_some() { SECRET } else { "" },
                    "{case}"
                );
            }
        }
    }
}

#[test]
fn an_empty_secret_in_plank_toml_does_not_hide_the_one_of_paper() {
    let folder = Folder::with(&[
        ("config/paper-global.yml", &velocity_yml("true", SECRET)),
        ("plank.toml", "[proxies.velocity]\nsecret = \"\"\n"),
    ]);
    let config = folder.loaded(GameVersion::V26_3);
    assert_eq!(config.proxies.velocity.secret, SECRET);
}

#[test]
fn the_environment_secret_wins_and_an_empty_secret_disables_velocity() {
    for version in BOTH {
        let folder = Folder::with(&[("config/paper-global.yml", &velocity_yml("true", "''"))]);
        let config = folder.loaded(version);
        assert!(config.proxies.velocity.enabled);
        assert!(!config.effective_velocity_enabled());

        let config = PlankConfig::load_for(folder.path(), Some(version), |key| {
            (key == "PAPER_VELOCITY_SECRET").then(|| SECRET.to_owned())
        })
        .unwrap();
        assert!(config.effective_velocity_enabled());
        assert_eq!(config.proxies.velocity.secret, SECRET);
    }
}

#[test]
fn spigot_switches_bungeecord_on_in_26_3() {
    let cases: [(&str, bool); 9] = [
        ("config-version: 12\nsettings:\n  bungeecord: true\n", true),
        ("settings:\n  bungeecord: yes\n", true),
        ("settings.bungeecord: on\n", true),
        ("settings:\n  bungeecord: false\n", false),
        // Bukkit takes only a boolean, so a quoted one is off.
        ("settings:\n  bungeecord: 'true'\n", false),
        ("config-version: 3\nsettings:\n  bungeecord: true\n", false),
        ("settings:\n  debug: false\n", false),
        ("", false),
        ("# nothing\n", false),
    ];
    for (text, on) in cases {
        let folder = Folder::with(&[("spigot.yml", text)]);
        let config = folder.loaded(GameVersion::V26_3);
        assert_eq!(config.effective_bungee_enabled(), on, "{text:?}");
    }
}

#[test]
fn bungeecord_in_26_4_is_read_as_paper_moves_it() {
    let spigot = "config-version: 12\nsettings:\n  bungeecord: true\n";
    let global = |version: u32, extra: &str| {
        format!("_version: {version}\nproxies:\n  bungee-cord:\n    online-mode: false\n{extra}")
    };
    let on = |files: &[(&str, &str)]| {
        Folder::with(files)
            .loaded(GameVersion::V26_4)
            .effective_bungee_enabled()
    };
    // Not moved yet.
    assert!(on(&[("spigot.yml", spigot)]));
    assert!(on(&[
        ("spigot.yml", spigot),
        ("config/paper-global.yml", &global(31, "")),
    ]));
    // A value already in paper-global.yml wins.
    assert!(!on(&[
        ("spigot.yml", spigot),
        (
            "config/paper-global.yml",
            &global(31, "    enabled: false\n")
        ),
    ]));
    // Moved: spigot.yml is no longer read, not even a broken one.
    assert!(!on(&[
        ("spigot.yml", spigot),
        ("config/paper-global.yml", &global(32, "")),
    ]));
    assert!(on(&[
        ("spigot.yml", "settings: [\n"),
        (
            "config/paper-global.yml",
            &global(32, "    enabled: true\n")
        ),
    ]));
    // Paper drops the switch of a file without a current config-version.
    assert!(!on(&[("spigot.yml", "settings:\n  bungeecord: true\n")]));
}

#[test]
fn a_26_4_folder_started_as_26_3_keeps_bungeecord_on() {
    let folder = Folder::with(&[(
        "config/paper-global.yml",
        "_version: 32\nproxies:\n  bungee-cord:\n    enabled: true\n",
    )]);
    assert!(folder.loaded(GameVersion::V26_3).effective_bungee_enabled());
}

#[test]
fn with_both_forwardings_26_4_keeps_only_velocity() {
    let global = format!(
        "_version: 32\nproxies:\n  bungee-cord:\n    enabled: true\n  velocity:\n    \
         enabled: true\n    secret: {SECRET}\n"
    );
    let spigot = "settings:\n  bungeecord: true\n";
    let folder = Folder::with(&[("config/paper-global.yml", &global), ("spigot.yml", spigot)]);
    let new = folder.loaded(GameVersion::V26_4);
    assert!(new.effective_velocity_enabled());
    assert!(!new.effective_bungee_enabled());
    assert!(new.bungee_yields_to_velocity());
    let old = folder.loaded(GameVersion::V26_3);
    assert!(old.effective_velocity_enabled());
    assert!(old.effective_bungee_enabled());
}

#[test]
fn the_old_paper_yml_is_read_like_paper_converts_it() {
    let legacy = format!(
        "settings:\n  velocity-support:\n    enabled: true\n    online-mode: false\n    \
         secret: {SECRET}\n  bungee-online-mode: false\n  proxy-protocol: true\n"
    );
    for version in BOTH {
        let config = Folder::with(&[("paper.yml", &legacy)]).loaded(version);
        assert!(config.effective_velocity_enabled());
        assert!(!config.proxies.velocity.online_mode);
        assert!(!config.proxies.bungee_cord.online_mode);
        assert!(config.proxies.proxy_protocol);
    }
    // Next to a paper-global.yml, 26.3 would overwrite it and 26.4 leaves paper.yml alone.
    let other = velocity_yml("false", "''");
    let files: [(&str, &str); 2] = [("paper.yml", &legacy), ("config/paper-global.yml", &other)];
    refused(&files, GameVersion::V26_3);
    let config = Folder::with(&files).loaded(GameVersion::V26_4);
    assert!(!config.proxies.velocity.enabled);
}

#[test]
fn hand_edited_files_are_understood() {
    let cases: [String; 6] = [
        format!("proxies:\r\n  velocity:\r\n    enabled: YES\r\n    secret: \"{SECRET}\"\r\n"),
        format!("\u{feff}# proxy\nproxies: {{velocity: {{enabled: 'true', secret: {SECRET}}}}}\n"),
        format!("key: &k {SECRET}\nproxies:\n  velocity:\n    enabled:\ttrue\n    secret: *k\n"),
        format!(
            "base: &base\n  enabled: true\n  secret: wrong\nproxies:\n  velocity:\n    \
             <<: *base\n    secret: {SECRET}\n"
        ),
        format!("---\nproxies:\n  velocity:\n    enabled: [true]\n    secret: {SECRET} # x\n"),
        format!(
            "proxies:\n  velocity:\n    enabled: false\n    secret: {SECRET}\n    enabled: 1\n"
        ),
    ];
    for text in cases {
        let config = Folder::with(&[("config/paper-global.yml", &text)]).loaded(GameVersion::V26_3);
        assert!(config.effective_velocity_enabled(), "{text:?}");
        assert_eq!(config.proxies.velocity.secret, SECRET, "{text:?}");
    }
}

#[test]
fn a_file_that_cannot_be_understood_stops_the_start() {
    let secret_line = format!("    secret: {SECRET}\n");
    let broken: [String; 12] = [
        format!("proxies:\n  velocity:\n{secret_line}  - nonsense: [\n"),
        format!("proxies:\n  velocity:\n    enabled: maybe\n{secret_line}"),
        format!("proxies:\n  velocity: true\n  other: {SECRET}\n"),
        format!("proxies: {SECRET}\n"),
        format!("proxies:\n  velocity:\n    secret: [{SECRET}, b]\n"),
        "proxies:\n  velocity:\n    secret: 0012\n".to_owned(),
        "proxies:\n  velocity:\n    secret: 2024-01-31\n".to_owned(),
        format!("a: 1\n---\nsecret: {SECRET}\n"),
        format!("a: !!java/object {SECRET}\n"),
        "a: &a [*a]\n".to_owned(),
        format!("- {SECRET}\n"),
        format!("a: {}{}\n", "[".repeat(100), "]".repeat(100)),
    ];
    for text in &broken {
        for version in BOTH {
            refused(&[("config/paper-global.yml", text)], version);
        }
    }
    refused(&[("spigot.yml", "settings: [\n")], GameVersion::V26_3);
    refused(&[("spigot.yml", "settings: 5\n")], GameVersion::V26_3);
    refused(&[("spigot.yml", "settings: [\n")], GameVersion::V26_4);
    refused(&[("paper.yml", "settings: [\n")], GameVersion::V26_3);
    // Positive control: a broken file Paper does not read for proxies is not fatal.
    assert!(
        Folder::with(&[("bukkit.yml", "settings: [\n")])
            .load(GameVersion::V26_3)
            .is_ok()
    );
}

#[test]
fn a_file_too_large_or_expanding_too_far_stops_the_start() {
    let large = format!("a: {}\n", "x".repeat(2 << 20));
    assert!(refused(&[("config/paper-global.yml", &large)], GameVersion::V26_3).contains("MiB"));
    let mut bomb = "a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n".to_owned();
    for level in 1..9 {
        let before = level - 1;
        let aliases = vec![format!("*a{before}"); 10].join(", ");
        writeln!(bomb, "a{level}: &a{level} [{aliases}]").unwrap();
    }
    refused(&[("config/paper-global.yml", &bomb)], GameVersion::V26_3);
}

#[test]
fn something_that_is_not_a_readable_file_stops_the_start() {
    let folder = Folder::new();
    fs::create_dir_all(folder.path().join("config/paper-global.yml")).unwrap();
    assert!(folder.load(GameVersion::V26_3).is_err());

    let folder = Folder::new();
    folder.write("config/paper-global.yml", &[0xff, 0xfe, 0x00]);
    assert!(folder.load(GameVersion::V26_3).is_err());
}

#[cfg(unix)]
#[test]
fn a_dangling_link_stops_the_start() {
    let folder = Folder::new();
    std::os::unix::fs::symlink("/nowhere/spigot.yml", folder.path().join("spigot.yml")).unwrap();
    assert!(folder.load(GameVersion::V26_3).is_err());
}
