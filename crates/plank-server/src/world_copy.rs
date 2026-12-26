//! The startup guard for worlds Plank cannot run as they are: data packs (v1.0), another
//! game version, or 26.3 data left inside a 26.4.1 world.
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
use plank_anvil::upgrade::{self, Survey};
use plank_anvil::world_copy::{self, COPY_MARKER, Incompatibility};
use plank_anvil::{LockError, SessionLock};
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
/// counts as `no`). Nothing in the original world is ever written, apart from what taking its
/// `session.lock` writes; the lock is held while the world is surveyed and copied, and a world
/// another server holds stops the start.
///
/// In 26.4 mode a world already at 26.4.1 is surveyed too, for 26.3 records and player files
/// that a lazy upgrade left behind (see [`upgrade::records_are_current`] for when the survey
/// is skipped).
///
/// Returns the world whose records marker the caller refreshes after a clean stop
/// ([`refresh_records_marker`]).
pub fn guard_before_start(
    config: &mut LaunchConfig,
    flag: Option<WorldCopyFlag>,
    prompt: &mut dyn WorldCopyPrompt,
) -> Result<Option<PathBuf>> {
    // A copy whose upgrade did not finish carries a marker: it is incomplete and must never
    // be opened as if it were.
    if let Some(marker) = upgrade::interrupted(&config.world.dir) {
        return Err(anyhow!(
            "refusing to open the world \"{}\": {} is present, so an upgrade was interrupted \
             and this copy may be incomplete. Delete the copy and copy the original again.\n\
             {marker}",
            config.world.level_name,
            upgrade::MARKER
        ));
    }
    let version = config.plank.world.game_version;
    let reason = world_copy::inspect_version(&config.world.dir, version)
        .with_context(|| format!("checking {} for an upgrade", config.world.dir.display()))?;
    let is_26_4 = version == plank_data::GameVersion::V26_4;
    let stored = if is_26_4 {
        world_copy::stored_data_version(&config.world.dir)?
    } else {
        None
    };
    // `level.dat` says 26.4.1, but only what a server loaded or saved since is.
    let survey_needed =
        stored == Some(version.data_version()) && !upgrade::records_are_current(&config.world.dir);
    if reason.is_none() && !survey_needed {
        // Known good: a world whose survey still stands, or one that does not exist yet.
        let known = stored.is_some() || !config.world.dir.join("dimensions").exists();
        return Ok((is_26_4 && known).then(|| config.world.dir.clone()));
    }
    let _locks = lock_source(config)?;
    let left_behind = if survey_needed {
        info!(
            "Looking for data stored by Minecraft 26.3 in \"{}\" (every region record is read; \
             this is not repeated until another server has used the world)...",
            config.world.level_name
        );
        let survey = survey(config)?;
        survey.has_26_3_data().then_some(survey)
    } else {
        None
    };
    if reason.is_none() && left_behind.is_none() {
        let world = config.world.dir.clone();
        refresh_records_marker(&world);
        return Ok(Some(world));
    }
    refuse_a_second_copy(config)?;
    if let Some(survey) = left_behind {
        // The upgrade converts every record by its own version; the newest 26.3 one stands
        // for what it starts from.
        let version = world_copy::GameVersion {
            stored: LAST_26_3,
            supported: version.data_version(),
        };
        return offer_upgrade(config, flag, prompt, version, &survey, &Found::LeftBehind);
    }
    match reason {
        Some(Incompatibility::GameVersion(version)) => {
            guard_game_version(config, flag, prompt, version)
        }
        Some(reason) => guard_data_packs(config, flag, prompt, &reason),
        None => Ok(None),
    }
}

/// The newest 26.3 data version.
const LAST_26_3: i32 = 5023;

/// Records that `world` holds no 26.3 data, so the next start need not survey it. A failure
/// only costs that survey.
pub fn refresh_records_marker(world: &Path) {
    if let Err(error) = upgrade::mark_records_current(world) {
        warn!(
            "Could not write {} in {}: {error}; the world is surveyed again at the next start",
            upgrade::RECORDS_MARKER,
            world.display()
        );
    }
}

/// Takes the `session.lock` of the world and of its sibling dimension folders.
fn lock_source(config: &LaunchConfig) -> Result<Vec<SessionLock>> {
    let dir = &config.world.dir;
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    ["", "_nether", "_the_end"]
        .iter()
        .map(|suffix| dir.with_file_name(format!("{name}{suffix}")))
        .filter(|folder| folder.is_dir())
        .map(|folder| {
            SessionLock::acquire(&folder).map_err(|error| match error {
                LockError::AlreadyLocked(path) => anyhow!(
                    "stopping the server: the world \"{}\" is in use: {} is locked by another \
                     running server. Stop that server first; nothing was modified",
                    config.world.level_name,
                    path.display()
                ),
                io @ LockError::Io { .. } => anyhow!(io).context("locking the world"),
            })
        })
        .collect()
}

/// Counts what is in the world, saying what was read.
fn survey(config: &LaunchConfig) -> Result<Survey> {
    let survey = upgrade::survey_world(&config.world.dir)
        .with_context(|| format!("counting the records of {}", config.world.dir.display()))?;
    info!(
        "Read {} region files: {} chunks, {} entity records and {} POI records can be \
         upgraded",
        survey.region_files,
        survey.chunks.upgradable,
        survey.entity_records.upgradable,
        survey.poi_records.upgradable
    );
    Ok(survey)
}

/// A level name that points at a world copied before would be copied again, and the progress
/// made on the copy abandoned: refuse and name the copy. The copy's marker records which
/// world it came from.
fn refuse_a_second_copy(config: &LaunchConfig) -> Result<()> {
    match existing_copy(&config.world.dir) {
        ExistingCopy::None => Ok(()),
        ExistingCopy::Found(copy) => {
            let copy_name = copy
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
            Err(anyhow!(
                "stopping the server: the world \"{}\" was already copied to \"{}\"; start \
                 that copy with --world {} or set level-name to it (or move the copy away to \
                 copy again). The original was not modified",
                config.world.level_name,
                copy.display(),
                renamed_level_name(&config.world.level_name, &copy_name)
            ))
        }
        ExistingCopy::Closed(folder) => Err(anyhow!(
            "stopping the server: \"{}\" has the name of a copy of \"{}\" but cannot be searched \
             (permission denied), so Plank cannot tell whether the world was copied already; \
             give Plank access to the folder or move it away. The original was not modified",
            folder.display(),
            config.world.level_name
        )),
        ExistingCopy::Unreadable(folder) => Err(anyhow!(
            "stopping the server: the copy marker in \"{}\" cannot be read, so Plank \
             cannot tell whether \"{}\" was copied already; repair or remove the marker \
             to start. The original was not modified",
            folder.display(),
            config.world.level_name
        )),
    }
}

/// Offers a copy of a world with data packs.
fn guard_data_packs(
    config: &mut LaunchConfig,
    flag: Option<WorldCopyFlag>,
    prompt: &mut dyn WorldCopyPrompt,
    reason: &Incompatibility,
) -> Result<Option<PathBuf>> {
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
            PromptAnswer::NoInput => return Err(stopping(reason, config, true)),
        },
    };
    if !accepted {
        return Err(stopping(reason, config, false));
    }

    world_copy::copy_world(&config.world.dir, &target, reason)
        .with_context(|| format!("copying the world to {}", target.display()))?;
    info!(
        "Starting on the copy \"{copy_name}\" without data packs; the original world \"{}\" is \
         untouched",
        config.world.level_name
    );
    Ok(adopt_copy(config, target, new_level_name))
}

/// "Minecraft 26.4" for a release as the upgrade names it; a pre-release comes with its
/// article, which goes before the game's name.
pub(crate) fn minecraft(release: &str) -> String {
    release.strip_prefix("a ").map_or_else(
        || format!("Minecraft {release}"),
        |rest| format!("a Minecraft {rest}"),
    )
}

/// Why an upgrade is offered.
enum Found {
    /// The world is stored by an older release.
    Release(&'static str),
    /// The world is at 26.4.1 but still holds 26.3 data.
    LeftBehind,
}

impl Found {
    /// The end of "the world ...", for messages.
    fn describe(&self, survey: &Survey) -> String {
        match self {
            Self::Release(release) => format!("was saved by {}", minecraft(release)),
            Self::LeftBehind => format!(
                "still holds data stored by Minecraft 26.3 ({})",
                left_behind_counts(survey)
            ),
        }
    }
}

/// How much of a 26.4.1 world is still stored by 26.3.
fn left_behind_counts(survey: &Survey) -> String {
    format!(
        "chunks {}, entity records {}, POI records {}, player files {}",
        survey.chunks.from_26_3,
        survey.entity_records.from_26_3,
        survey.poi_records.from_26_3,
        survey.players_26_3
    )
}

/// Handles a world stored by another Minecraft version: refuse a downgrade or a non-adjacent
/// jump, and upgrade an adjacent older world only on a numbered copy.
fn guard_game_version(
    config: &mut LaunchConfig,
    flag: Option<WorldCopyFlag>,
    prompt: &mut dyn WorldCopyPrompt,
    version: world_copy::GameVersion,
) -> Result<Option<PathBuf>> {
    use plank_data::GameVersion;

    let stored = upgrade::source_version(version.stored);
    let supported = upgrade::source_version(version.supported);
    let stored_release = upgrade::stored_release(version.stored);
    match (stored, supported) {
        // Only the 26.4 mode upgrades: a 26.3 world, a 26.4 world or a 26.4.1 pre-release.
        (Some(_), Some(to))
            if to == GameVersion::V26_4 && upgrade::is_upgradable(version.stored) => {}
        (Some(from), Some(to)) if from > to => {
            let way = from.release_name();
            return Err(anyhow!(
                "refusing to open the world \"{}\": it was saved by {} (DataVersion \
                 {}) but this server runs Minecraft {}; Plank never downgrades, and the world \
                 was not modified. To run it, start with --game-version {way}, or set \
                 game-version = \"{way}\" under [world] in plank.toml",
                config.world.level_name,
                minecraft(stored_release.unwrap_or("a newer version")),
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
    // Count what stays behind before asking: the operator must know it before accepting.
    info!(
        "Counting the region records of \"{}\" before the upgrade...",
        config.world.level_name
    );
    let survey = survey(config)?;
    let found = Found::Release(stored_release.unwrap_or("an older version"));
    offer_upgrade(config, flag, prompt, version, &survey, &found)
}

/// Asks for the upgraded copy and makes it.
fn offer_upgrade(
    config: &mut LaunchConfig,
    flag: Option<WorldCopyFlag>,
    prompt: &mut dyn WorldCopyPrompt,
    version: world_copy::GameVersion,
    survey: &Survey,
    found: &Found,
) -> Result<Option<PathBuf>> {
    let target_release = plank_data::GameVersion::V26_4.release_name();
    let described = found.describe(survey);
    warn!(
        "The world \"{}\" {described}; this server runs {target_release}",
        config.world.level_name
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
    if survey.unfinished_chunks > 0 {
        info!(
            "{} chunks of \"{}\" were never finished; they are generated anew when first loaded",
            survey.unfinished_chunks, config.world.level_name
        );
    }
    // The upgraded copy leaves data packs out, like any copy.
    let packs = world_copy::inspect(&config.world.dir)?
        .and_then(|reason| reason.packs().map(<[String]>::to_vec))
        .unwrap_or_default();
    if !packs.is_empty() {
        warn!(
            "The upgraded copy of \"{}\" leaves out its data packs: {}",
            config.world.level_name,
            packs.join(", ")
        );
    }
    let (target, copy_name) = copy_target(&config.world.dir);
    let new_level_name = renamed_level_name(&config.world.level_name, &copy_name);
    let accepted = match policy(flag, config.plank.world_copy_on_incompatible) {
        WorldCopyPolicy::Yes => true,
        WorldCopyPolicy::No => false,
        WorldCopyPolicy::Ask => {
            match prompt.ask(&upgrade_proposal(&copy_name, survey, found, &packs)) {
                PromptAnswer::Line(answer) if is_yes(&answer) => true,
                PromptAnswer::Line(_) => false,
                PromptAnswer::NoInput => {
                    return Err(upgrade_stopping(config, &described, true));
                }
            }
        }
    };
    if !accepted {
        return Err(upgrade_stopping(config, &described, false));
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
    Ok(adopt_copy(config, target, new_level_name))
}

/// Points `server.properties` and the configuration at the finished copy (which carries its
/// marker already), and names the argument a later start must use when `server.properties`
/// is not rewritten. Returns the copy when its records marker was written.
fn adopt_copy(
    config: &mut LaunchConfig,
    target: PathBuf,
    new_level_name: String,
) -> Option<PathBuf> {
    // A level name from the command line is not server.properties' world: writing the copy
    // there would silently change the default world of later starts without the argument.
    let mut recorded = false;
    if !config.level_name_from_cli
        && let Some(server_dir) = server_dir(config)
    {
        let properties = server_dir.join("server.properties");
        match set_property(&properties, "level-name", &new_level_name) {
            Ok(()) => recorded = true,
            Err(error) => warn!(
                "Could not update {}: {error}. This run uses the copy",
                properties.display()
            ),
        }
    }
    if !recorded {
        info!(
            "The next start must use --world {new_level_name} (or level-name={new_level_name}): \
             it is the copy of \"{}\"",
            config.world.level_name
        );
    }
    config.world.level_name = new_level_name;
    config.world.dir.clone_from(&target);
    (config.plank.world.game_version == plank_data::GameVersion::V26_4).then(|| {
        refresh_records_marker(&target);
        target
    })
}

/// The upgrade question the operator answers, naming what stays behind and what is made
/// anew.
fn upgrade_proposal(copy_name: &str, survey: &Survey, found: &Found, packs: &[String]) -> String {
    use std::fmt::Write as _;

    let target = plank_data::GameVersion::V26_4.release_name();
    let what = match found {
        Found::Release(release) => format!("upgrade it from {} to {target}", minecraft(release)),
        Found::LeftBehind => format!(
            "upgrade the data still stored by Minecraft 26.3 ({}) to {target}",
            left_behind_counts(survey)
        ),
    };
    let mut text = format!(
        "Create a copy named {copy_name}, {what} and start it? The original world is left \
         untouched."
    );
    if !packs.is_empty() {
        let _ = write!(
            text,
            " The copy has no data packs (Plank does not support them); these are left out: {}.",
            packs.join(", ")
        );
    }
    if !survey.is_clean() {
        let (chunks, entities, poi) = survey.stays_behind();
        let _ = write!(
            text,
            " Records that stay behind: chunks {chunks}, entity records {entities}, POI \
             records {poi} (older than 26.3 or without a DataVersion). They stay on disk but \
             are not shown in 26.4 until the Minecraft version that wrote them upgrades them."
        );
    }
    if survey.unfinished_chunks > 0 {
        let _ = write!(
            text,
            " Chunks that were never finished and are generated anew: {}.",
            survey.unfinished_chunks
        );
    }
    if survey.damaged_records > 0 {
        let _ = write!(
            text,
            " Damaged records copied unchanged: {}.",
            survey.damaged_records
        );
    }
    let documents =
        survey.older_documents + survey.damaged_documents + survey.unversioned_documents;
    if documents > 0 {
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
fn upgrade_stopping(config: &LaunchConfig, described: &str, no_input: bool) -> anyhow::Error {
    let mut text = format!(
        "stopping the server: the world \"{}\" {described} and this server runs Minecraft {}, \
         so it is upgraded only on a copy; the world was not modified",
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
    /// A folder with the name of a copy of the world that may not be searched.
    Closed(PathBuf),
}

/// The completed copy of `world_dir` already on disk, if any: a sibling folder whose copy
/// marker names the world folder. An unreadable or malformed marker is reported instead of
/// being skipped, so it can never lead to a silent new copy. A folder that may not be
/// searched at all is reported only under the name of a copy of the world; any other one
/// (a volume's own system folder) is passed over.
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
    let mut closed: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        // A folder still being copied carries the marker already but is not complete.
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !path.is_dir() || (name.starts_with('.') && name.contains(".copying-")) {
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
            Err(error)
                if error.kind() == std::io::ErrorKind::PermissionDenied
                    && std::fs::read_dir(&path).is_err() =>
            {
                if world_copy::is_copy_name(&wanted_name, &name) {
                    closed.push(path);
                } else {
                    warn!(
                        "\"{}\" cannot be searched ({error}); it is not taken for a copy of the \
                         world",
                        path.display()
                    );
                }
            }
            Err(_) => unreadable.push(path),
        }
    }
    found.sort();
    if let Some(copy) = found.into_iter().next() {
        return ExistingCopy::Found(copy);
    }
    unreadable.sort();
    closed.sort();
    if let Some(folder) = unreadable.into_iter().next() {
        return ExistingCopy::Unreadable(folder);
    }
    closed
        .into_iter()
        .next()
        .map_or(ExistingCopy::None, ExistingCopy::Closed)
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

/// The `level-name` that points at the copy. A folder prefix stays as the owner wrote it,
/// with its own separators: `/`, and on Windows also `\`. A name that ends in `..` has no
/// folder name to replace: the copy goes beside what it names, under its parent.
fn renamed_level_name(level_name: &str, copy_name: &str) -> String {
    let trimmed = level_name.trim_end_matches(std::path::is_separator);
    let path = Path::new(trimmed);
    let prefix = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| trimmed.rfind(name))
        .map(|start| &trimmed[..start]);
    match (prefix, path.parent()) {
        (Some(prefix), _) => format!("{prefix}{copy_name}"),
        (None, Some(parent)) if !parent.as_os_str().is_empty() => {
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
        // A real world has one, with what taking the lock writes.
        fs::write(dir.join("world/session.lock"), [0xE2, 0x98, 0x83]).unwrap();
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

        // Without --world the same original is meant, so the copy is named there too.
        let mut third = config(dir.path());
        let error =
            guard_before_start(&mut third, Some(WorldCopyFlag::Yes), &mut prompt).unwrap_err();
        assert!(error.to_string().contains("world_v2"), "{error}");
        assert!(!dir.path().join("world_v3").exists(), "no second copy");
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
        let other = tempfile::tempdir().unwrap();
        write_world(other.path());
        let mut third = config(other.path());
        third.set_world_location(Some(other.path().to_path_buf()), None);
        guard_before_start(&mut third, Some(WorldCopyFlag::Yes), &mut prompt).unwrap();
        assert_eq!(third.world.dir, other.path().join("world_v2"));
        let props =
            Properties::parse(&fs::read_to_string(other.path().join("server.properties")).unwrap());
        assert_eq!(props.get("level-name"), Some("world_v2"));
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
        let forms = [
            ("world", "world_v2"),
            ("saves/world", "saves/world_v2"),
            ("a/b/world", "a/b/world_v2"),
            ("a//world", "a//world_v2"),
            ("./world", "./world_v2"),
            ("saves/world/", "saves/world_v2"),
            #[cfg(windows)]
            (r"saves\world", r"saves\world_v2"),
            #[cfg(windows)]
            (r"a\b/world\", r"a\b/world_v2"),
        ];
        for (level_name, renamed) in forms {
            assert_eq!(renamed_level_name(level_name, "world_v2"), renamed);
        }
        // The new name leads to the folder the copy was written to.
        let dir = tempfile::tempdir().unwrap();
        let server = dir.path().join("x/y/server");
        for level_name in forms
            .map(|form| form.0)
            .into_iter()
            .chain(["a/..", "../.."])
        {
            let (target, name) = copy_target(&server.join(level_name));
            let renamed = renamed_level_name(level_name, &name);
            assert_eq!(server.join(&renamed), target, "{level_name}: {renamed}");
        }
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
        let text = upgrade_proposal("world_v2", &clean, &Found::Release("26.3"), &[]);
        assert!(text.contains("world_v2"), "{text}");
        assert!(!text.contains("stay behind"), "{text}");
        assert!(!text.contains("never finished"), "{text}");
        assert!(!text.contains("Damaged records"), "{text}");
        assert!(!text.contains("data packs"), "{text}");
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
        let text = upgrade_proposal("world_v2", &mixed, &Found::Release("26.3"), &[]);
        assert!(text.contains("chunks 3"), "{text}");
        assert!(text.contains("entity records 1"), "{text}");
        assert!(text.contains("POI records 0"), "{text}");
    }

    #[test]
    fn upgrade_proposal_counts_what_is_made_anew_and_damaged_and_names_the_packs() {
        let survey = Survey {
            unfinished_chunks: 7,
            damaged_records: 2,
            ..Survey::default()
        };
        let packs = ["file/first.zip".to_owned(), "second".to_owned()];
        let text = upgrade_proposal("world_v2", &survey, &Found::LeftBehind, &packs);
        assert!(
            text.contains("never finished and are generated anew: 7."),
            "{text}"
        );
        assert!(
            text.contains("Damaged records copied unchanged: 2."),
            "{text}"
        );
        assert!(text.contains("no data packs"), "{text}");
        assert!(text.contains("file/first.zip, second"), "{text}");
        assert!(text.ends_with("[Y/N]"), "{text}");
    }
}
