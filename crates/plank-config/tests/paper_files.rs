//! The files of a Paper server: the proxy settings read from them and the report of the
//! settings that are not applied.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used)]

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use plank_config::{ConfigError, EffectiveSettings, IgnoredReport, PlankConfig, ignored_settings};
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

// The report of settings that are not applied.

fn report(folder: &Folder, version: GameVersion) -> IgnoredReport {
    let config = folder.loaded(version);
    ignored_settings(
        folder.path(),
        &folder.path().join("world"),
        &config,
        &EffectiveSettings {
            allow_nether: true,
            allow_end: true,
            view_distance: 10,
            simulation_distance: 10,
            max_tick_time_ms: 60_000,
        },
    )
}

fn listed(report: &IgnoredReport) -> Vec<(String, String)> {
    report
        .settings
        .iter()
        .map(|setting| (setting.file.replace('\\', "/"), setting.key.clone()))
        .collect()
}

const DEFAULT_WORLD: &str = "_version: 31
anticheat:
  anti-xray:
    enabled: false
entities:
  spawning:
    per-player-mob-spawns: true
    spawn-limits:
      monster: -1
      creature: 10
    ticks-per-spawn:
      monster: -1
    despawn-ranges:
      monster:
        hard: default
        soft: default
environment:
  nether-ceiling-void-damage-height: disabled
feature-seeds:
  features: {}
  generate-random-seeds-for-all: false
chunks:
  view-distance: default
";

const DEFAULT_SPIGOT: &str = "config-version: 12
settings:
  moved-wrongly-threshold: 0.0625
world-settings:
  default:
    view-distance: default
    simulation-distance: default
    seed-village: 10387312
    seed-stronghold: default
    mob-spawn-range: 8
";

const DEFAULT_BUKKIT: &str = "settings:
  allow-end: true
  connection-throttle: 4000
spawn-limits:
  monsters: 70
  animals: 10
ticks-per:
  animal-spawns: 400
  autosave: 6000
";

#[test]
fn default_files_report_nothing() {
    for version in BOTH {
        let folder = Folder::with(&[
            (
                "config/paper-global.yml",
                "_version: 31\nmisc:\n  enable-nether: true\n",
            ),
            ("config/paper-world-defaults.yml", DEFAULT_WORLD),
            (
                "world/dimensions/minecraft/overworld/paper-world.yml",
                "_version: 31\n",
            ),
            ("spigot.yml", DEFAULT_SPIGOT),
            ("bukkit.yml", DEFAULT_BUKKIT),
            ("permissions.yml", ""),
        ]);
        let report = report(&folder, version);
        assert_eq!(listed(&report), [], "{version:?}");
        assert!(report.unread.is_empty(), "{:?}", report.unread);
        assert!(!report.new_terrain_differs);
    }
}

#[test]
fn every_changed_setting_is_listed_with_its_file() {
    let folder = Folder::with(&[
        (
            "config/paper-global.yml",
            "_version: 31\nmisc:\n  enable-nether: false\n",
        ),
        (
            "config/paper-world-defaults.yml",
            "anticheat:\n  anti-xray:\n    enabled: true\nentities:\n  spawning:\n    \
             spawn-limits:\n      monster: 20\n    despawn-ranges:\n      monster:\n        \
             hard: 72\n",
        ),
        (
            "world/dimensions/minecraft/the_nether/paper-world.yml",
            "feature-seeds:\n  generate-random-seeds-for-all: true\n",
        ),
        (
            "world_the_end/paper-world.yml",
            "chunks:\n  view-distance: 4\n",
        ),
        (
            "spigot.yml",
            "config-version: 12\nworld-settings:\n  default:\n    seed-village: 5\n  \
             world_nether:\n    simulation-distance: 4\n",
        ),
        (
            "bukkit.yml",
            "settings:\n  allow-end: false\nspawn-limits:\n  monsters: 30\nticks-per:\n  \
             monster-spawns: 4\n",
        ),
        ("permissions.yml", "some.node:\n  default: op\n"),
    ]);
    let report = report(&folder, GameVersion::V26_3);
    let expected = [
        ("config/paper-global.yml", "misc.enable-nether"),
        (
            "config/paper-world-defaults.yml",
            "anticheat.anti-xray.enabled",
        ),
        (
            "config/paper-world-defaults.yml",
            "entities.spawning.spawn-limits.monster",
        ),
        (
            "config/paper-world-defaults.yml",
            "entities.spawning.despawn-ranges.monster.hard",
        ),
        ("world_the_end/paper-world.yml", "chunks.view-distance"),
        (
            "world/dimensions/minecraft/the_nether/paper-world.yml",
            "feature-seeds.generate-random-seeds-for-all",
        ),
        ("spigot.yml", "world-settings.default.seed-village"),
        (
            "spigot.yml",
            "world-settings.world_nether.simulation-distance",
        ),
        ("bukkit.yml", "settings.allow-end"),
        ("bukkit.yml", "spawn-limits.monsters"),
        ("bukkit.yml", "ticks-per.monster-spawns"),
        ("permissions.yml", "(every entry)"),
    ];
    let expected: Vec<(String, String)> = expected
        .iter()
        .map(|(file, key)| ((*file).to_owned(), (*key).to_owned()))
        .collect();
    assert_eq!(listed(&report), expected);
    assert!(report.new_terrain_differs);
    let text = report.to_string();
    assert!(text.contains("anti-xray is NOT active"), "{text}");
    assert!(text.contains("New terrain will differ"), "{text}");
}

#[test]
fn a_setting_the_server_already_follows_is_not_listed() {
    let folder = Folder::with(&[
        (
            "plank.toml",
            "[network]\nconnection-throttle = 100\n[portals]\n\
             enable-zombie-pigmen-portal-spawns = false\n",
        ),
        (
            "spigot.yml",
            "world-settings:\n  default:\n    view-distance: 10\n    \
             enable-zombie-pigmen-portal-spawns: false\n",
        ),
        ("bukkit.yml", "settings:\n  connection-throttle: 100\n"),
    ]);
    assert_eq!(listed(&report(&folder, GameVersion::V26_3)), []);
}

/// Not yet in the 26.4 format, `paper-global.yml` does not name the folder of the worlds.
#[test]
fn a_world_container_of_an_unmerged_paper_global_is_reported_in_26_4() {
    let folder = Folder::with(&[(
        "config/paper-global.yml",
        "_version: 31\nmisc:\n  world-container: worlds\n",
    )]);
    let report = report(&folder, GameVersion::V26_4);
    assert_eq!(
        listed(&report),
        [(
            "config/paper-global.yml".to_owned(),
            "misc.world-container".to_owned()
        )]
    );
}

#[test]
fn a_26_4_folder_is_checked_where_26_4_keeps_the_settings() {
    let folder = Folder::with(&[
        (
            "config/paper-global.yml",
            "_version: 32\nmisc:\n  enable-end: false\n  world-container: worlds\n",
        ),
        (
            "config/paper-world-defaults.yml",
            "structure-seeds:\n  structure-sets:\n    minecraft:villages: 5\n    \
             minecraft:igloos: 14357618\n",
        ),
        // Already moved into the files above, so no longer read.
        ("bukkit.yml", "spawn-limits:\n  monsters: 30\n"),
    ]);
    let report = report(&folder, GameVersion::V26_4);
    assert_eq!(
        listed(&report),
        [
            (
                "config/paper-global.yml".to_owned(),
                "misc.enable-end".to_owned()
            ),
            (
                "config/paper-world-defaults.yml".to_owned(),
                "structure-seeds.structure-sets.minecraft:villages".to_owned()
            ),
        ]
    );
}

#[test]
fn a_file_the_report_cannot_read_is_named() {
    let folder = Folder::with(&[("bukkit.yml", "settings: [\n")]);
    let report = report(&folder, GameVersion::V26_3);
    assert_eq!(report.unread.len(), 1, "{:?}", report.unread);
    assert!(report.unread[0].starts_with("bukkit.yml: line "));
}

/// Block YAML of dotted keys and their values; keys of one section stand together.
fn yaml_of(header: &str, settings: &[(&str, &str)]) -> String {
    let mut text = header.to_owned();
    let mut open: Vec<&str> = Vec::new();
    for (key, value) in settings {
        let parts: Vec<&str> = key.split('.').collect();
        let (name, sections) = parts.split_last().unwrap();
        let kept = open
            .iter()
            .zip(sections)
            .take_while(|(a, b)| a == b)
            .count();
        open.truncate(kept);
        for section in &sections[kept..] {
            writeln!(text, "{}{section}:", "  ".repeat(open.len())).unwrap();
            open.push(section);
        }
        writeln!(text, "{}{name}: {value}", "  ".repeat(open.len())).unwrap();
    }
    text
}

/// Each key of `cases` is `(key, Paper's default, another value)`. With the defaults nothing is
/// listed; with the other values exactly the keys that changed are, in the order of the file.
fn assert_changes_are_listed(
    version: GameVersion,
    file: &str,
    header: &str,
    cases: &[(&str, &str, &str)],
) {
    let defaults: Vec<(&str, &str)> = cases.iter().map(|case| (case.0, case.1)).collect();
    let folder = Folder::with(&[(file, &yaml_of(header, &defaults))]);
    let unchanged = report(&folder, version);
    assert_eq!(listed(&unchanged), [], "{version:?} {file}");

    let others: Vec<(&str, &str)> = cases.iter().map(|case| (case.0, case.2)).collect();
    let folder = Folder::with(&[(file, &yaml_of(header, &others))]);
    let changed = report(&folder, version);
    let expected: Vec<(String, String)> = cases
        .iter()
        .filter(|case| case.1 != case.2)
        .map(|case| (file.to_owned(), case.0.to_owned()))
        .collect();
    assert_eq!(listed(&changed), expected, "{version:?} {file}");
    assert!(changed.unread.is_empty(), "{:?}", changed.unread);
}

#[test]
fn settings_that_change_play_are_listed_in_the_26_3_files() {
    let version = GameVersion::V26_3;
    assert_changes_are_listed(
        version,
        "config/paper-global.yml",
        "_version: 31\n",
        &[
            ("collisions.enable-player-collisions", "true", "false"),
            ("packet-limiter.all-packets.action", "KICK", "DROP"),
            ("spam-limiter.recipe-spam-limit", "20", "2000"),
            (
                "unsupported-settings.perform-username-validation",
                "true",
                "false",
            ),
            (
                "unsupported-settings.skip-tripwire-hook-placement-validation",
                "false",
                "true",
            ),
        ],
    );
    assert_changes_are_listed(
        version,
        "config/paper-world-defaults.yml",
        "_version: 31\n",
        &[
            ("entities.behavior.disable-player-crits", "false", "true"),
            (
                "entities.spawning.despawn-range-shape",
                "ELLIPSOID",
                "CYLINDER",
            ),
            (
                "entities.spawning.despawn-ranges.monster.hard.horizontal",
                "default",
                "96",
            ),
            (
                "entities.spawning.despawn-ranges.monster.hard.vertical",
                "default",
                "default",
            ),
            (
                "entities.spawning.non-player-arrow-despawn-rate",
                "default",
                "100",
            ),
            ("environment.portal-search-radius", "128", "64"),
            ("hopper.ignore-occluding-blocks", "false", "true"),
            ("lootables.auto-replenish", "false", "true"),
            (
                "misc.redstone-implementation",
                "VANILLA",
                "ALTERNATE_CURRENT",
            ),
        ],
    );
    assert_changes_are_listed(
        version,
        "spigot.yml",
        "config-version: 12\n",
        &[
            ("settings.attribute.maxHealth.max", "1024.0", "4096.0"),
            (
                "world-settings.default.entity-activation-range.animals",
                "32",
                "16",
            ),
            ("world-settings.default.merge-radius.item", "0.5", "4.0"),
            ("world-settings.default.item-despawn-rate", "6000", "24000"),
            ("world-settings.default.arrow-despawn-rate", "1200", "300"),
            ("world-settings.default.nerf-spawner-mobs", "false", "true"),
            ("world-settings.default.ticks-per.hopper-transfer", "8", "1"),
            ("world-settings.default.hopper-amount", "1", "5"),
            ("world-settings.default.max-tnt-per-tick", "100", "5"),
        ],
    );
}

#[test]
fn settings_that_change_play_are_listed_in_the_26_4_files() {
    let version = GameVersion::V26_4;
    assert_changes_are_listed(
        version,
        "config/paper-global.yml",
        "_version: 32\n",
        &[
            ("anticheat.moved-wrongly-threshold", "0.0625", "1.0"),
            ("collisions.enable-player-collisions", "true", "false"),
            (
                "unsupported-settings.skip-tripwire-hook-placement-validation",
                "false",
                "true",
            ),
        ],
    );
    assert_changes_are_listed(
        version,
        "config/paper-world-defaults.yml",
        "_version: 33\n",
        &[
            ("entities.activation-range.animals", "32", "16"),
            ("entities.behavior.merge-radius.item", "0.5", "4.0"),
            ("entities.spawning.arrow-despawn-rate", "1200", "300"),
            ("entities.spawning.item-despawn-rate", "6000", "24000"),
            ("entities.spawning.spawner-mobs.nerf", "false", "true"),
            ("fixes.max-tnt-per-tick", "100", "5"),
            ("growth-modifiers.wheat", "100", "200"),
            ("hopper.amount", "1", "5"),
            ("tick-rates.hopper-transfer", "8", "1"),
        ],
    );
}

#[test]
fn a_value_that_switches_a_protection_off_is_listed() {
    let limiter = "packet-limiter.all-packets";
    let rate = format!("{limiter}.max-packet-rate");
    let interval = format!("{limiter}.interval");
    for off in ["-1", "0"] {
        for (version, file, header, throttle) in [
            (
                GameVersion::V26_3,
                "bukkit.yml",
                "",
                "settings.connection-throttle",
            ),
            (
                GameVersion::V26_4,
                "config/paper-global.yml",
                "_version: 32\n",
                "misc.connection-throttle",
            ),
        ] {
            assert_changes_are_listed(version, file, header, &[(throttle, "4000", off)]);
            assert_changes_are_listed(
                version,
                "config/paper-global.yml",
                "_version: 31\n",
                &[(&interval, "7.0", off), (&rate, "500.0", off)],
            );

            // The throttle the server already has off, or a proxy's, is not a difference.
            let text = yaml_of(header, &[(throttle, off)]);
            let toml = "[network]\nconnection-throttle = 0\n";
            let folder = Folder::with(&[(file, &text), ("plank.toml", toml)]);
            assert_eq!(listed(&report(&folder, version)), []);
            let toml = format!("[proxies.velocity]\nenabled = true\nsecret = \"{SECRET}\"\n");
            let folder = Folder::with(&[(file, &text), ("plank.toml", &toml)]);
            assert_eq!(listed(&report(&folder, version)), []);
        }
    }
}

#[test]
fn a_negative_number_is_the_default_only_where_paper_reads_it_so() {
    let version = GameVersion::V26_3;
    // In bukkit.yml a negative interval is the default, a negative cap stops the spawns.
    assert_changes_are_listed(
        version,
        "bukkit.yml",
        "",
        &[
            ("spawn-limits.monsters", "70", "-1"),
            ("ticks-per.monster-spawns", "1", "1"),
        ],
    );
    let folder = Folder::with(&[
        ("bukkit.yml", "ticks-per:\n  monster-spawns: -1\n"),
        (
            "config/paper-world-defaults.yml",
            "entities:\n  spawning:\n    spawn-limits:\n      monster: -5\n    \
             ticks-per-spawn:\n      monster: -5\n    monster-spawn-max-light-level: -1\n",
        ),
        (
            "spigot.yml",
            "world-settings:\n  default:\n    view-distance: 0\n    growth:\n      \
             wheat-modifier: 0\n",
        ),
    ]);
    assert_eq!(listed(&report(&folder, version)), []);
}

#[test]
fn entries_an_administrator_adds_are_listed() {
    let world = "chunks:\n  entity-per-chunk-save-limit:\n    zombie: -1\n    cow: 5\n\
                 entities:\n  spawning:\n    alt-item-despawn-rate:\n      items:\n        \
                 stick: 100\n    despawn-time:\n      zombie: disabled\n      cow: 100\n";
    let global = "_version: 32\npacket-limiter:\n  overrides:\n    minecraft:interact:\n      \
                  interval: 1.0\n      max-packet-rate: 10.0\nworld-generators:\n  world:\n    \
                  generator: Skyblock\n";
    let folder = Folder::with(&[
        ("config/paper-global.yml", global),
        ("config/paper-world-defaults.yml", world),
        (
            "bukkit.yml",
            "worlds:\n  world:\n    biome-provider: Skyblock\n",
        ),
    ]);
    let report = report(&folder, GameVersion::V26_3);
    let expected = [
        (
            "config/paper-global.yml",
            "packet-limiter.overrides.minecraft:interact",
        ),
        ("config/paper-global.yml", "world-generators.world"),
        (
            "config/paper-world-defaults.yml",
            "chunks.entity-per-chunk-save-limit.cow",
        ),
        (
            "config/paper-world-defaults.yml",
            "entities.spawning.alt-item-despawn-rate.items.stick",
        ),
        (
            "config/paper-world-defaults.yml",
            "entities.spawning.despawn-time.cow",
        ),
        ("bukkit.yml", "worlds.world.biome-provider"),
    ];
    let expected: Vec<(String, String)> = expected
        .iter()
        .map(|(file, key)| ((*file).to_owned(), (*key).to_owned()))
        .collect();
    assert_eq!(listed(&report), expected);
    assert!(report.new_terrain_differs);
}

#[test]
fn a_value_plank_toml_already_holds_is_not_listed() {
    let paper = "environment:\n  portal-search-radius: 64\n  max-block-ticks: 100\n";
    for (toml, expected) in [
        (
            "[portals]\nportal-search-radius = 64\n[ticks]\nmax-block-ticks = 100\n",
            0,
        ),
        ("", 2),
    ] {
        let folder = Folder::with(&[
            ("config/paper-world-defaults.yml", paper),
            ("plank.toml", toml),
        ]);
        let report = report(&folder, GameVersion::V26_3);
        assert_eq!(report.settings.len(), expected, "{toml:?}: {report}");
    }
}

/// Paper's four `unsupported-settings` keys that Plank follows.
const TECHNIQUES: [&str; 4] = [
    "allow-piston-duplication",
    "allow-unsafe-end-portal-teleportation",
    "allow-headless-pistons",
    "allow-permanent-block-break-exploits",
];

const PAPER_GLOBAL_DEFAULT: &str = include_str!("../src/defaults/paper-global.yml");

fn in_effect(config: &PlankConfig) -> [bool; 4] {
    let settings = config.unsupported;
    [
        settings.allow_piston_duplication,
        settings.allow_unsafe_end_portal_teleportation,
        settings.allow_headless_pistons,
        settings.allow_permanent_block_break_exploits,
    ]
}

/// A `paper-global.yml` that states `value` for each of `keys`.
fn unsupported_yml(keys: &[&str], value: &str) -> String {
    let mut text = String::from("_version: 31\nunsupported-settings:\n");
    for key in keys {
        writeln!(text, "  {key}: {value}").unwrap();
    }
    text
}

fn one(index: usize) -> [bool; 4] {
    std::array::from_fn(|at| at == index)
}

#[test]
fn no_files_and_paper_s_own_file_open_nothing() {
    for version in BOTH {
        assert_eq!(in_effect(&Folder::new().loaded(version)), [false; 4]);
        let folder = Folder::with(&[("config/paper-global.yml", PAPER_GLOBAL_DEFAULT)]);
        assert_eq!(in_effect(&folder.loaded(version)), [false; 4]);
    }
}

#[test]
fn each_key_of_paper_global_opens_its_own_technique_and_is_not_listed() {
    for version in BOTH {
        for (index, key) in TECHNIQUES.iter().enumerate() {
            let text = unsupported_yml(&[key], "true");
            let folder = Folder::with(&[("config/paper-global.yml", &text)]);
            assert_eq!(in_effect(&folder.loaded(version)), one(index), "{key}");
            assert_eq!(listed(&report(&folder, version)), [], "{key}");
        }
    }
}

#[test]
fn an_unreadable_key_leaves_the_default() {
    for version in BOTH {
        for value in ["perhaps", "[true, true]", "{}"] {
            let text = unsupported_yml(&TECHNIQUES, value);
            let folder = Folder::with(&[("config/paper-global.yml", &text)]);
            assert_eq!(in_effect(&folder.loaded(version)), [false; 4], "{value}");
        }
    }
}

/// `plank.toml` first, then the mode, then the Paper file, then false.
#[test]
fn a_written_key_wins_over_the_mode_and_the_mode_over_the_paper_file() {
    for (index, key) in TECHNIQUES.iter().enumerate() {
        let others: [bool; 4] = std::array::from_fn(|at| at != index);
        let cases = [
            // A written key over the mode, both ways.
            (format!("mode = true\n{key} = false\n"), "false", others),
            (format!("mode = false\n{key} = true\n"), "false", one(index)),
            // A written key over the Paper file.
            (format!("{key} = false\n"), "true", others),
            (format!("{key} = true\n"), "false", one(index)),
            // The mode over the Paper file.
            ("mode = true\n".to_owned(), "false", [true; 4]),
            // No mode: the Paper file.
            ("mode = false\n".to_owned(), "true", [true; 4]),
        ];
        for (toml, paper, expected) in cases {
            let toml = format!("[technical]\n{toml}");
            let paper_yml = unsupported_yml(&TECHNIQUES, paper);
            let folder = Folder::with(&[
                ("plank.toml", &toml),
                ("config/paper-global.yml", &paper_yml),
            ]);
            let config = folder.loaded(GameVersion::V26_3);
            assert_eq!(in_effect(&config), expected, "{toml}paper: {paper}");
        }
    }
}

#[test]
fn a_paper_key_that_plank_toml_overrules_is_listed() {
    let key = "unsupported-settings.allow-headless-pistons";
    let paper = unsupported_yml(&["allow-headless-pistons"], "true");
    let folder = Folder::with(&[
        (
            "plank.toml",
            "[technical]\nallow-headless-pistons = false\n",
        ),
        ("config/paper-global.yml", &paper),
    ]);
    let listed = listed(&report(&folder, GameVersion::V26_3));
    assert_eq!(
        listed,
        [("config/paper-global.yml".to_owned(), key.to_owned())]
    );
}
