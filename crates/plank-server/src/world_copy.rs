//! The startup guard for worlds Plank cannot run as they are (v1.0: data packs).
//!
//! Before the console command reader starts, [`guard_before_start`] inspects the world
//! read-only. When it uses data packs, Plank v1.0 refuses to run it (it would silently change
//! or lose content) and offers to work on a numbered copy instead, keeping the original as
//! the backup. The answer comes from `--world-copy`, then `plank.toml`'s
//! `world-copy-on-incompatible`, then the console.
//!
//! The copy itself is [`plank_anvil::world_copy`]'s work; this module decides, asks, and
//! rewrites `server.properties`' `level-name` before the world opens.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use plank_anvil::world_copy::{self, Incompatibility};
use plank_config::{WorldCopyPolicy, set_property};
use tracing::{info, warn};

use crate::LaunchConfig;

/// The `--world-copy` command-line value, which only accepts an explicit answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum WorldCopyFlag {
    /// Make the copy and start on it.
    Yes,
    /// Stop instead.
    No,
}

impl From<WorldCopyFlag> for WorldCopyPolicy {
    fn from(flag: WorldCopyFlag) -> Self {
        match flag {
            WorldCopyFlag::Yes => Self::Yes,
            WorldCopyFlag::No => Self::No,
        }
    }
}

/// One answer from the console.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptAnswer {
    /// A line was typed (it may be empty).
    Line(String),
    /// No line could be read: end of input, or no interactive console.
    NoInput,
}

/// The console question, injected so tests never read the process's stdin.
pub trait WorldCopyPrompt {
    /// Shows `message` and reads one answer.
    fn ask(&mut self, message: &str) -> PromptAnswer;
}

/// The real console: a terminal waits for the operator, anything else reads one line if it is
/// already there and otherwise acts as "no" instead of blocking forever (Docker without
/// `-it`, systemd).
#[derive(Debug, Default)]
pub struct StdinPrompt;

impl WorldCopyPrompt for StdinPrompt {
    fn ask(&mut self, message: &str) -> PromptAnswer {
        use std::io::{IsTerminal, Write};

        let mut out = std::io::stdout();
        let _ = writeln!(out, "{message}");
        let _ = out.flush();
        if std::io::stdin().is_terminal() {
            return read_line();
        }
        // Not a terminal: do not block forever on a pipe nobody writes to. The reader may
        // stay blocked after the timeout, which is fine because the caller then stops the
        // process.
        let (sender, receiver) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("World copy prompt".to_owned())
            .spawn(move || {
                let _ = sender.send(read_line());
            });
        if spawned.is_err() {
            return PromptAnswer::NoInput;
        }
        receiver
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap_or(PromptAnswer::NoInput)
    }
}

/// Reads one line from stdin.
fn read_line() -> PromptAnswer {
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => PromptAnswer::NoInput,
        Ok(_) => PromptAnswer::Line(line),
    }
}

/// The effective policy: the flag wins over `plank.toml`, which wins over asking.
pub fn policy(flag: Option<WorldCopyFlag>, configured: WorldCopyPolicy) -> WorldCopyPolicy {
    flag.map_or(configured, WorldCopyPolicy::from)
}

/// Runs the guard before the world opens and before the console reader starts.
///
/// A world that does not use data packs (including a world that does not exist yet) is left
/// alone. Otherwise the policy decides: `yes` copies the world and points the configuration
/// at the copy, `no` stops with an error, and `ask` puts the question to `prompt` (no input
/// counts as `no`). Nothing in the original world is ever written.
pub fn guard_before_start(
    config: &mut LaunchConfig,
    flag: Option<WorldCopyFlag>,
    prompt: &mut dyn WorldCopyPrompt,
) -> Result<()> {
    // A copy whose upgrade did not finish carries a marker: it is incomplete and must never
    // be opened as if it were.
    if let Some(marker) = plank_anvil::upgrade::interrupted(&config.world.dir) {
        return Err(anyhow!(
            "refusing to open the world \"{}\": {} is present, so an upgrade was interrupted \
             and this copy may be incomplete. Delete the copy and copy the original again.\n\
             {marker}",
            config.world.level_name,
            plank_anvil::upgrade::MARKER
        ));
    }
    let Some(reason) =
        world_copy::inspect_version(&config.world.dir, config.plank.world.game_version)
            .with_context(|| format!("checking {} for an upgrade", config.world.dir.display()))?
    else {
        return Ok(());
    };
    // A level name given on the command line points every start at the same original world,
    // so a copy made for it earlier would be made again and its progress abandoned. Refuse
    // and name the copy instead; the copy's marker records which world it came from.
    if config.level_name_from_cli {
        match existing_copy(&config.world.dir) {
            ExistingCopy::None => {}
            ExistingCopy::Found(copy) => {
                let copy_name = copy
                    .file_name()
                    .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
                return Err(anyhow!(
                    "stopping the server: the world \"{}\" was already copied to \"{}\"; start \
                     that copy with --world {} (or remove the copy to copy again). The original \
                     was not modified",
                    config.world.level_name,
                    copy.display(),
                    renamed_level_name(&config.world.level_name, &copy_name)
                ));
            }
            ExistingCopy::Unreadable(folder) => {
                return Err(anyhow!(
                    "stopping the server: the copy marker in \"{}\" cannot be read, so Plank \
                     cannot tell whether \"{}\" was copied already; repair or remove the marker \
                     to start. The original was not modified",
                    folder.display(),
                    config.world.level_name
                ));
            }
        }
    }
    if let Incompatibility::GameVersion(version) = &reason {
        return guard_game_version(config, flag, prompt, *version);
    }
    let packs = reason.packs().unwrap_or_default().join(", ");
    warn!(
        "The world \"{}\" uses data packs: {packs}",
        config.world.level_name
    );
    warn!(
        "Plank v1.0 does not support data packs; running this world would silently change or \
         lose its content"
    );

    let (target, copy_name) = copy_target(&config.world.dir);
    let new_level_name = renamed_level_name(&config.world.level_name, &copy_name);
    let accepted = match policy(flag, config.plank.world_copy_on_incompatible) {
        WorldCopyPolicy::Yes => true,
        WorldCopyPolicy::No => false,
        WorldCopyPolicy::Ask => match prompt.ask(&proposal(&copy_name)) {
            PromptAnswer::Line(answer) if is_yes(&answer) => true,
            PromptAnswer::Line(_) => false,
            PromptAnswer::NoInput => return Err(stopping(&reason, config, true)),
        },
    };
    if !accepted {
        return Err(stopping(&reason, config, false));
    }

    world_copy::copy_world(&config.world.dir, &target, &reason)
        .with_context(|| format!("copying the world to {}", target.display()))?;
    info!(
        "Starting on the copy \"{copy_name}\" without data packs; the original world \"{}\" is \
         untouched",
        config.world.level_name
    );
    adopt_copy(config, target, new_level_name)
}

/// Handles a world stored by another Minecraft version: refuse a downgrade or a non-adjacent
/// jump, and upgrade an adjacent older world only on a numbered copy.
fn guard_game_version(
    config: &mut LaunchConfig,
    flag: Option<WorldCopyFlag>,
    prompt: &mut dyn WorldCopyPrompt,
    version: world_copy::GameVersion,
) -> Result<()> {
    use plank_data::GameVersion;

    let stored = plank_anvil::upgrade::source_version(version.stored);
    let supported = plank_anvil::upgrade::source_version(version.supported);
    let stored_release = plank_anvil::upgrade::stored_release(version.stored);
    match (stored, supported) {
        // Only the 26.4 mode upgrades: a 26.3 world, a 26.4 world or a 26.4.1 pre-release.
        (Some(_), Some(to))
            if to == GameVersion::V26_4 && plank_anvil::upgrade::is_upgradable(version.stored) => {}
        (Some(from), Some(to)) if from > to => {
            return Err(anyhow!(
                "refusing to open the world \"{}\": it was saved by Minecraft {} (DataVersion \
                 {}) but this server runs Minecraft {}; Plank never downgrades, and the world \
                 was not modified",
                config.world.level_name,
                stored_release.unwrap_or("a newer version"),
                version.stored,
                to.release_name()
            ));
        }
        _ => {
            return Err(anyhow!(
                "refusing to open the world \"{}\": it is stored at DataVersion {}, and this \
                 server runs DataVersion {}; Plank upgrades only a 26.3 or 26.4 world to 26.4.1, \
                 and the world was not modified. Open it once in the vanilla or Paper server of \
                 the target version first",
                config.world.level_name,
                version.stored,
                version.supported
            ));
        }
    }
    let stored_release = stored_release.unwrap_or("an older version");
    let target_release = GameVersion::V26_4.release_name();
    warn!(
        "The world \"{}\" was saved by Minecraft {stored_release}; this server runs {target_release}",
        config.world.level_name
    );
    // Count what stays behind before asking: the operator must know it before accepting.
    info!(
        "Counting the region records of \"{}\" before the upgrade...",
        config.world.level_name
    );
    let survey = plank_anvil::upgrade::survey_world(&config.world.dir)
        .with_context(|| format!("counting the records of {}", config.world.dir.display()))?;
    info!(
        "Read {} region files: {} chunks, {} entity records and {} POI records can be \
         upgraded",
        survey.region_files,
        survey.chunks.upgradable,
        survey.entity_records.upgradable,
        survey.poi_records.upgradable
    );
    if survey.has_newer() {
        return Err(anyhow!(
            "refusing to open the world \"{}\": it holds region records newer than the world's \
             own version that are not 26.4.1 (chunks {}, entity records {}, POI records {}); \
             Plank upgrades only a 26.3 or 26.4 world to 26.4.1, and the world was not modified",
            config.world.level_name,
            survey.chunks.newer,
            survey.entity_records.newer,
            survey.poi_records.newer
        ));
    }
    if !survey.is_clean() {
        let (older_chunks, older_entities, older_poi) = survey.stays_behind();
        warn!(
            "The world \"{}\" has records that stay behind: chunks {}, entity records {}, \
             POI records {} (older than 26.3 or without a DataVersion). They stay on disk but \
             are not shown in 26.4 until the Minecraft version that wrote them upgrades them",
            config.world.level_name, older_chunks, older_entities, older_poi
        );
    }
    let (target, copy_name) = copy_target(&config.world.dir);
    let new_level_name = renamed_level_name(&config.world.level_name, &copy_name);
    let accepted = match policy(flag, config.plank.world_copy_on_incompatible) {
        WorldCopyPolicy::Yes => true,
        WorldCopyPolicy::No => false,
        WorldCopyPolicy::Ask => {
            match prompt.ask(&upgrade_proposal(&copy_name, &survey, stored_release)) {
                PromptAnswer::Line(answer) if is_yes(&answer) => true,
                PromptAnswer::Line(_) => false,
                PromptAnswer::NoInput => {
                    return Err(upgrade_stopping(config, stored_release, true));
                }
            }
        }
    };
    if !accepted {
        return Err(upgrade_stopping(config, stored_release, false));
    }
    world_copy::copy_world(
        &config.world.dir,
        &target,
        &Incompatibility::GameVersion(version),
    )
    .with_context(|| format!("copying and upgrading the world to {}", target.display()))?;
    info!(
        "Starting on the upgraded copy \"{copy_name}\"; the original world \"{}\" is untouched",
        config.world.level_name
    );
    adopt_copy(config, target, new_level_name)
}

/// Records the finished copy, points `server.properties` and the configuration at it, and
/// names the argument a later start must use when the level name came from the command line
/// (the copy's marker then finds it instead of copying the original again).
fn adopt_copy(config: &mut LaunchConfig, target: PathBuf, new_level_name: String) -> Result<()> {
    record_copy(&target, &config.world.dir)?;
    // A level name from the command line is not server.properties' world: writing the copy
    // there would silently change the default world of later starts without the argument.
    if !config.level_name_from_cli
        && let Some(server_dir) = server_dir(config)
    {
        let properties = server_dir.join("server.properties");
        set_property(&properties, "level-name", &new_level_name)
            .with_context(|| format!("updating {}", properties.display()))?;
    }
    if config.level_name_from_cli {
        info!(
            "The next start must use --world {new_level_name}: it is the copy of \"{}\"",
            config.world.level_name
        );
    }
    config.world.level_name = new_level_name;
    config.world.dir = target;
    Ok(())
}

/// The upgrade question the operator answers, naming what stays behind.
fn upgrade_proposal(
    copy_name: &str,
    survey: &plank_anvil::upgrade::Survey,
    stored_release: &str,
) -> String {
    let mut text = format!(
        "Create a copy named {copy_name}, upgrade it from Minecraft {stored_release} to {} and \
         start it? The original world is left untouched.",
        plank_data::GameVersion::V26_4.release_name()
    );
    if !survey.is_clean() {
        use std::fmt::Write as _;

        let (chunks, entities, poi) = survey.stays_behind();
        let _ = write!(
            text,
            " Records that stay behind: chunks {chunks}, entity records {entities}, POI \
             records {poi} (older than 26.3, damaged or without a DataVersion). They stay on \
             disk but are not shown in 26.4 until the Minecraft version that wrote them \
             upgrades them."
        );
    }
    let documents =
        survey.older_documents + survey.damaged_documents + survey.unversioned_documents;
    if documents > 0 {
        use std::fmt::Write as _;

        let _ = write!(
            text,
            " Player or saved-data files copied unchanged: {documents} (older than 26.3, \
             damaged or without a DataVersion)."
        );
    }
    text.push_str(" [Y/N]");
    text
}

/// The error that stops the server when an upgrade is declined.
fn upgrade_stopping(config: &LaunchConfig, stored_release: &str, no_input: bool) -> anyhow::Error {
    let mut text = format!(
        "stopping the server: the world \"{}\" was saved by Minecraft {stored_release} and this \
         server runs Minecraft {}, so it is upgraded only on a copy; the world was not modified",
        config.world.level_name,
        plank_data::GameVersion::V26_4.release_name()
    );
    if no_input {
        text.push_str(
            " There was no answer to read. Accept without a terminal with --world-copy=yes, or \
             set world-copy-on-incompatible = \"yes\" in plank.toml",
        );
    }
    anyhow!(text)
}

/// The question the operator answers.
fn proposal(copy_name: &str) -> String {
    format!(
        "Create a copy named {copy_name} without data packs and start it? The original world is \
         left untouched. [Y/N]"
    )
}

/// Whether an answer means yes (`y` or `yes`, any case).
fn is_yes(answer: &str) -> bool {
    let answer = answer.trim();
    answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

/// The error that stops the server, saying why and whether the non-interactive ways apply.
fn stopping(reason: &Incompatibility, config: &LaunchConfig, no_input: bool) -> anyhow::Error {
    let packs = reason.packs().unwrap_or_default().join(", ");
    let mut text = format!(
        "stopping the server: the world \"{}\" uses data packs ({packs}), which Plank v1.0 does \
         not support; the world was not modified",
        config.world.level_name
    );
    if no_input {
        text.push_str(
            " There was no answer to read. Accept without a terminal with --world-copy=yes, or \
             set world-copy-on-incompatible = \"yes\" in plank.toml",
        );
    }
    anyhow!(text)
}

/// The folder holding `server.properties`: the configured admin folder, else the world's
/// parent.
fn server_dir(config: &LaunchConfig) -> Option<PathBuf> {
    config
        .admin_dir
        .clone()
        .or_else(|| config.world.dir.parent().map(Path::to_path_buf))
}

/// The marker file a copied world carries: the name of the world folder it was copied from.
/// A copy is always a sibling of its original, so the name inside the same parent identifies
/// it however the path was spelled or wherever the server folder moved.
const COPY_MARKER: &str = ".plank-copy";

/// What a scan of a world folder's parent found.
#[derive(Debug, PartialEq, Eq)]
enum ExistingCopy {
    /// No copy of the world is on disk.
    None,
    /// A completed copy at this folder.
    Found(PathBuf),
    /// A folder whose copy marker exists but cannot be read: whether it is a copy of the
    /// world is unknown, so a new copy must not be made silently.
    Unreadable(PathBuf),
}

/// Records in `target` which world it was copied from: the folder name, not a path (the
/// parent folder is the same for both, and a path may be relative or the folder may move).
fn record_copy(target: &Path, from: &Path) -> Result<()> {
    let name = from
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    std::fs::write(target.join(COPY_MARKER), format!("from={name}\n"))
        .with_context(|| format!("recording the copy in {}", target.display()))
}

/// The completed copy of `world_dir` already on disk, if any: a sibling folder whose copy
/// marker names the world folder. An unreadable or malformed marker is reported instead of
/// being skipped, so it can never lead to a silent new copy.
fn existing_copy(world_dir: &Path) -> ExistingCopy {
    let Some(parent) = world_dir.parent() else {
        return ExistingCopy::None;
    };
    let Some(wanted_name) = world_dir.file_name() else {
        return ExistingCopy::None;
    };
    let wanted_name = wanted_name.to_string_lossy();
    let wanted_path = std::fs::canonicalize(world_dir).ok();
    let Ok(entries) = std::fs::read_dir(parent) else {
        return ExistingCopy::None;
    };
    let mut found: Vec<PathBuf> = Vec::new();
    let mut unreadable: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        // The world itself is never its own copy.
        if wanted_path
            .as_ref()
            .is_some_and(|wanted| std::fs::canonicalize(&path).is_ok_and(|path| &path == wanted))
        {
            continue;
        }
        match std::fs::read_to_string(path.join(COPY_MARKER)) {
            Ok(marker) => match marker.lines().find_map(|line| line.strip_prefix("from=")) {
                Some(from) if !from.is_empty() => {
                    if wanted_name.as_ref() == from {
                        found.push(path);
                    }
                }
                _ => unreadable.push(path),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => unreadable.push(path),
        }
    }
    found.sort();
    if let Some(copy) = found.into_iter().next() {
        return ExistingCopy::Found(copy);
    }
    unreadable.sort();
    unreadable
        .into_iter()
        .next()
        .map_or(ExistingCopy::None, ExistingCopy::Unreadable)
}

/// The free copy name and path for the world: the level folder's name, numbered from v2, and
/// no name taken by a legacy sibling dimension folder either.
fn copy_target(world_dir: &Path) -> (PathBuf, String) {
    let parent = world_dir.parent().unwrap_or_else(|| Path::new("."));
    let base = world_dir.file_name().map_or_else(
        || "world".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let exists = |name: &str| {
        parent.join(name).exists()
            || parent.join(format!("{name}_nether")).exists()
            || parent.join(format!("{name}_the_end")).exists()
    };
    let name = world_copy::next_copy_name(&base, exists);
    (parent.join(&name), name)
}

/// The `level-name` that points at the copy, keeping a folder prefix.
fn renamed_level_name(level_name: &str, copy_name: &str) -> String {
    let path = Path::new(level_name);
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            parent.join(copy_name).to_string_lossy().into_owned()
        }
        _ => copy_name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use plank_anvil::{AnvilOptions, NewWorldOptions, WorldPreset, open_world};
    use plank_config::Properties;
    use plank_ports::FlatSettings;
    use plank_types::{Difficulty, GameMode};

    use super::*;

    struct FakePrompt {
        answers: Vec<PromptAnswer>,
        asked: Vec<String>,
    }

    impl FakePrompt {
        fn new(answers: Vec<PromptAnswer>) -> Self {
            Self {
                answers,
                asked: Vec::new(),
            }
        }
    }

    impl WorldCopyPrompt for FakePrompt {
        fn ask(&mut self, message: &str) -> PromptAnswer {
            self.asked.push(message.to_owned());
            if self.answers.is_empty() {
                PromptAnswer::NoInput
            } else {
                self.answers.remove(0)
            }
        }
    }

    fn config(dir: &Path) -> LaunchConfig {
        let mut config = LaunchConfig::from_properties(
            &plank_config::ServerProperties::from_properties(&Properties::default()).unwrap(),
            None,
            dir,
        )
        .unwrap();
        config.world.dir = dir.join("world");
        config.world.level_name = "world".to_owned();
        config.admin_dir = Some(dir.to_path_buf());
        config
    }

    fn write_world(dir: &Path) {
        fs::create_dir_all(dir.join("world/datapacks")).unwrap();
        fs::write(dir.join("world/datapacks/pack.zip"), b"pack").unwrap();
        fs::write(dir.join("world/region.mca"), b"region").unwrap();
        fs::write(
            dir.join("server.properties"),
            "level-name=world\nmotd=Hello\n",
        )
        .unwrap();
    }

    fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            let mut entries: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            entries.sort();
            for path in entries {
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.push((path.clone(), fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, &mut out);
        out
    }

    #[test]
    fn the_flag_wins_over_the_config_then_ask() {
        for configured in [
            WorldCopyPolicy::Ask,
            WorldCopyPolicy::Yes,
            WorldCopyPolicy::No,
        ] {
            assert_eq!(
                policy(Some(WorldCopyFlag::Yes), configured),
                WorldCopyPolicy::Yes
            );
            assert_eq!(
                policy(Some(WorldCopyFlag::No), configured),
                WorldCopyPolicy::No
            );
            assert_eq!(policy(None, configured), configured);
        }
    }

    #[test]
    fn a_fresh_world_is_not_asked_about() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(dir.path());
        let mut prompt = FakePrompt::new(vec![]);
        guard_before_start(&mut config, None, &mut prompt).unwrap();
        assert!(prompt.asked.is_empty());
        assert!(!dir.path().join("world").exists());
    }

    #[test]
    fn yes_copies_the_world_and_points_at_it() {
        let dir = tempfile::tempdir().unwrap();
        write_world(dir.path());
        let original = snapshot(&dir.path().join("world"));
        let mut config = config(dir.path());
        let mut prompt = FakePrompt::new(vec![]);
        guard_before_start(&mut config, Some(WorldCopyFlag::Yes), &mut prompt).unwrap();
        assert!(prompt.asked.is_empty());
        // The original is untouched and the copy has no data packs.
        assert_eq!(snapshot(&dir.path().join("world")), original);
        assert_eq!(
            fs::read_dir(dir.path().join("world_v2/datapacks"))
                .unwrap()
                .count(),
            0
        );
        // The configuration and server.properties point at the copy.
        assert_eq!(config.world.dir, dir.path().join("world_v2"));
        assert_eq!(config.world.level_name, "world_v2");
        let props =
            Properties::parse(&fs::read_to_string(dir.path().join("server.properties")).unwrap());
        assert_eq!(props.get("level-name"), Some("world_v2"));
        assert_eq!(props.get("motd"), Some("Hello"));
    }

    #[test]
    fn a_yes_answer_copies_and_no_other_answer_stops() {
        for answer in ["y", "Y", "yes", " YES "] {
            let dir = tempfile::tempdir().unwrap();
            write_world(dir.path());
            let mut config = config(dir.path());
            let mut prompt = FakePrompt::new(vec![PromptAnswer::Line(answer.to_owned())]);
            guard_before_start(&mut config, None, &mut prompt).unwrap();
            assert!(dir.path().join("world_v2").is_dir(), "{answer}");
        }
        for answer in ["n", "no", "", "maybe"] {
            let dir = tempfile::tempdir().unwrap();
            write_world(dir.path());
            let before = snapshot(dir.path());
            let mut config = config(dir.path());
            let mut prompt = FakePrompt::new(vec![PromptAnswer::Line(answer.to_owned())]);
            let error = guard_before_start(&mut config, None, &mut prompt).unwrap_err();
            assert!(error.to_string().contains("does not support"), "{error}");
            assert_eq!(snapshot(dir.path()), before, "{answer:?}");
        }
    }

    #[test]
    fn no_input_stops_with_the_non_interactive_ways() {
        let dir = tempfile::tempdir().unwrap();
        write_world(dir.path());
        let before = snapshot(dir.path());
        let mut config = config(dir.path());
        let mut prompt = FakePrompt::new(vec![]);
        let error = guard_before_start(&mut config, None, &mut prompt).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("--world-copy=yes"), "{text}");
        assert!(text.contains("world-copy-on-incompatible"), "{text}");
        assert_eq!(snapshot(dir.path()), before);
        // The question was shown once, and it proposes the numbered copy.
        assert_eq!(prompt.asked.len(), 1);
        assert!(prompt.asked[0].contains("world_v2"), "{:?}", prompt.asked);
        assert!(prompt.asked[0].contains("[Y/N]"), "{:?}", prompt.asked);
    }

    #[test]
    fn the_config_answers_when_the_flag_does_not() {
        let dir = tempfile::tempdir().unwrap();
        write_world(dir.path());
        let mut config = config(dir.path());
        config.plank.world_copy_on_incompatible = WorldCopyPolicy::No;
        let mut prompt = FakePrompt::new(vec![PromptAnswer::Line("y".to_owned())]);
        assert!(guard_before_start(&mut config, None, &mut prompt).is_err());
        // The flag overrides the config.
        guard_before_start(&mut config, Some(WorldCopyFlag::Yes), &mut prompt).unwrap();
        assert!(dir.path().join("world_v2").is_dir());
    }

    /// `--world` names the same original on every start: a copy made for it once is found by
    /// its marker, so a second start refuses and names the copy instead of copying again
    /// (which would abandon the progress made on it).
    #[test]
    fn a_world_argument_copies_a_packed_world_once() {
        let dir = tempfile::tempdir().unwrap();
        write_world(dir.path());
        let mut first = config(dir.path());
        first.set_world_location(None, Some("world".to_owned()));
        let mut prompt = FakePrompt::new(vec![]);
        guard_before_start(&mut first, Some(WorldCopyFlag::Yes), &mut prompt).unwrap();
        assert_eq!(first.world.dir, dir.path().join("world_v2"));
        fs::write(dir.path().join("world_v2/progress.dat"), b"played").unwrap();

        let mut second = config(dir.path());
        second.set_world_location(None, Some("world".to_owned()));
        let error =
            guard_before_start(&mut second, Some(WorldCopyFlag::Yes), &mut prompt).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("world_v2"), "{text}");
        assert!(text.contains("--world world_v2"), "{text}");
        assert_eq!(second.world.dir, dir.path().join("world"), "not switched");
        assert!(!dir.path().join("world_v3").exists(), "no second copy");
        assert_eq!(
            fs::read(dir.path().join("world_v2/progress.dat")).unwrap(),
            b"played",
            "the copy's progress stays"
        );

        // Without --world the old behaviour stays: the guard does not look for copies.
        let mut third = config(dir.path());
        guard_before_start(&mut third, Some(WorldCopyFlag::Yes), &mut prompt).unwrap();
        assert_eq!(third.world.dir, dir.path().join("world_v3"));
    }

    /// The same rule for the 26.3 to 26.4 upgrade copy.
    #[test]
    fn a_world_argument_does_not_upgrade_the_same_original_twice() {
        let dir = tempfile::tempdir().unwrap();
        plank_mojang::testing::install_registries().expect("official server jar");
        let options = AnvilOptions::new(
            dir.path().join("world"),
            "world".to_owned(),
            NewWorldOptions {
                seed: 1,
                game_mode: GameMode::Survival,
                difficulty: Difficulty::Normal,
                hardcore: false,
                preset: WorldPreset::Flat(FlatSettings::classic()),
                generate_structures: false,
                spawn_y: -60,
            },
        );
        drop(open_world(options).unwrap());

        let mut first = config(dir.path());
        first.set_world_location(None, Some("world".to_owned()));
        first.plank.world.game_version = plank_data::GameVersion::V26_4;
        let mut prompt = FakePrompt::new(vec![]);
        guard_before_start(&mut first, Some(WorldCopyFlag::Yes), &mut prompt).unwrap();
        assert_eq!(first.world.dir, dir.path().join("world_v2"));
        fs::write(dir.path().join("world_v2/progress.dat"), b"played").unwrap();

        let mut second = config(dir.path());
        second.set_world_location(None, Some("world".to_owned()));
        second.plank.world.game_version = plank_data::GameVersion::V26_4;
        let error =
            guard_before_start(&mut second, Some(WorldCopyFlag::Yes), &mut prompt).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("world_v2"), "{text}");
        assert!(text.contains("--world world_v2"), "{text}");
        assert!(!dir.path().join("world_v3").exists(), "no second copy");
        assert_eq!(
            fs::read(dir.path().join("world_v2/progress.dat")).unwrap(),
            b"played",
            "the copy's progress stays"
        );
    }

    /// The marker is a folder name inside the original's parent, not a path: a server folder
    /// that was moved or renamed between two starts still finds its copy.
    #[test]
    fn a_renamed_server_folder_still_finds_its_copy() {
        let root = tempfile::tempdir().unwrap();
        let server = root.path().join("server");
        fs::create_dir(&server).unwrap();
        write_world(&server);
        let mut first = config(&server);
        first.set_world_location(None, Some("world".to_owned()));
        let mut prompt = FakePrompt::new(vec![]);
        guard_before_start(&mut first, Some(WorldCopyFlag::Yes), &mut prompt).unwrap();
        fs::write(server.join("world_v2/progress.dat"), b"played").unwrap();

        let renamed = root.path().join("renamed");
        fs::rename(&server, &renamed).unwrap();
        let mut second = config(&renamed);
        second.set_world_location(None, Some("world".to_owned()));
        let error =
            guard_before_start(&mut second, Some(WorldCopyFlag::Yes), &mut prompt).unwrap_err();
        assert!(error.to_string().contains("world_v2"), "{error}");
        assert_eq!(
            fs::read(renamed.join("world_v2/progress.dat")).unwrap(),
            b"played",
            "the copy is still the one that was played"
        );
    }

    /// A marker that cannot be read leaves it unknown whether the folder is a copy, so the
    /// start stops instead of silently copying the original again.
    #[test]
    fn an_unreadable_copy_marker_stops_instead_of_copying_again() {
        let dir = tempfile::tempdir().unwrap();
        write_world(dir.path());
        let copy = dir.path().join("world_v2");
        fs::create_dir(&copy).unwrap();
        fs::write(copy.join(COPY_MARKER), b"\xff\xfe not utf-8").unwrap();

        let mut world = config(dir.path());
        world.set_world_location(None, Some("world".to_owned()));
        let mut prompt = FakePrompt::new(vec![]);
        let error =
            guard_before_start(&mut world, Some(WorldCopyFlag::Yes), &mut prompt).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("world_v2"), "{text}");
        assert!(text.contains("cannot be read"), "{text}");
        assert!(!dir.path().join("world_v3").exists(), "no silent new copy");
    }

    /// `--world` selects the world for this start only: the copy's name must not become the
    /// default world of every later start without the argument.
    #[test]
    fn a_world_argument_leaves_server_properties_alone() {
        let dir = tempfile::tempdir().unwrap();
        write_world(dir.path());
        let mut first = config(dir.path());
        first.set_world_location(None, Some("world".to_owned()));
        let mut prompt = FakePrompt::new(vec![]);
        guard_before_start(&mut first, Some(WorldCopyFlag::Yes), &mut prompt).unwrap();
        assert_eq!(first.world.dir, dir.path().join("world_v2"));
        let props =
            Properties::parse(&fs::read_to_string(dir.path().join("server.properties")).unwrap());
        assert_eq!(
            props.get("level-name"),
            Some("world"),
            "the argument chose the world, not the default"
        );
        assert_eq!(props.get("motd"), Some("Hello"));

        // A world container alone does not change that: the name still came from
        // server.properties, so the copy is recorded as before.
        let mut third = config(dir.path());
        third.set_world_location(Some(dir.path().to_path_buf()), None);
        guard_before_start(&mut third, Some(WorldCopyFlag::Yes), &mut prompt).unwrap();
        assert_eq!(third.world.dir, dir.path().join("world_v3"));
        let props =
            Properties::parse(&fs::read_to_string(dir.path().join("server.properties")).unwrap());
        assert_eq!(props.get("level-name"), Some("world_v3"));
    }

    #[test]
    fn names_keep_counting_and_skip_taken_ones() {
        let dir = tempfile::tempdir().unwrap();
        write_world(dir.path());
        fs::create_dir(dir.path().join("world_v2")).unwrap();
        fs::create_dir(dir.path().join("world_v3")).unwrap();
        let (target, name) = copy_target(&dir.path().join("world"));
        assert_eq!(name, "world_v4");
        assert_eq!(target, dir.path().join("world_v4"));
        // A sibling dimension folder also reserves the name.
        fs::remove_dir(dir.path().join("world_v2")).unwrap();
        fs::create_dir(dir.path().join("world_v2_nether")).unwrap();
        let (_, name) = copy_target(&dir.path().join("world"));
        assert_eq!(name, "world_v4");
    }

    #[test]
    fn level_name_prefixes_are_kept() {
        assert_eq!(renamed_level_name("world", "world_v2"), "world_v2");
        assert_eq!(
            renamed_level_name("saves/world", "world_v2"),
            "saves/world_v2"
        );
        // The original world_v2 counts as v2 and the copy is v3.
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("world_v2")).unwrap();
        assert_eq!(copy_target(&dir.path().join("world_v2")).1, "world_v3");
    }
}

#[cfg(test)]
mod upgrade_prompt_tests {
    use super::*;
    use plank_anvil::upgrade::Survey;

    #[test]
    fn upgrade_proposal_names_what_stays() {
        let clean = Survey {
            chunks: plank_anvil::upgrade::RecordSurvey {
                upgradable: 10,
                ..plank_anvil::upgrade::RecordSurvey::default()
            },
            region_files: 1,
            ..Survey::default()
        };
        let text = upgrade_proposal("world_v2", &clean, "26.3");
        assert!(text.contains("world_v2"), "{text}");
        assert!(!text.contains("stay behind"), "{text}");
        assert!(text.ends_with("[Y/N]"), "{text}");

        let mixed = Survey {
            chunks: plank_anvil::upgrade::RecordSurvey {
                upgradable: 10,
                older: 3,
                ..plank_anvil::upgrade::RecordSurvey::default()
            },
            entity_records: plank_anvil::upgrade::RecordSurvey {
                missing_version: 1,
                ..plank_anvil::upgrade::RecordSurvey::default()
            },
            poi_records: plank_anvil::upgrade::RecordSurvey::default(),
            region_files: 2,
            ..Survey::default()
        };
        let text = upgrade_proposal("world_v2", &mixed, "26.3");
        assert!(text.contains("chunks 3"), "{text}");
        assert!(text.contains("entity records 1"), "{text}");
        assert!(text.contains("POI records 0"), "{text}");
    }
}
