//! The proxy forwarding settings in the files a Paper server already has.
//!
//! A server moved to Plank with its files keeps what those files say about who may connect.
//! The files are only read. A file that cannot be read or understood stops the start, so a
//! server never comes up open because its settings were skipped.

use std::io::Read as _;
use std::path::Path;

use plank_data::game_version::GameVersion;

use crate::ConfigError;
use crate::yaml::{self, Kind, Node};

/// Paper's global configuration.
pub(crate) const GLOBAL_FILE: &str = "config/paper-global.yml";
/// Spigot's configuration: `settings.bungeecord` up to 26.3.
pub(crate) const SPIGOT_FILE: &str = "spigot.yml";
/// The single configuration file of old Paper releases.
pub(crate) const LEGACY_FILE: &str = "paper.yml";

/// The first `paper-global.yml` format that holds what `spigot.yml` held (26.4).
const MERGED_FORMAT: i64 = 32;

/// A value and the file that states it.
pub(crate) struct Stated<T> {
    pub value: T,
    pub file: &'static str,
}

/// What the Paper files state about proxies. A key no file states is `None`.
#[derive(Default)]
pub(crate) struct PaperProxies {
    pub velocity_enabled: Option<Stated<bool>>,
    pub velocity_online_mode: Option<Stated<bool>>,
    pub velocity_secret: Option<Stated<String>>,
    pub bungee_enabled: Option<Stated<bool>>,
    pub bungee_online_mode: Option<Stated<bool>>,
    pub proxy_protocol: Option<Stated<bool>>,
    /// The `unsupported-settings` of `paper-global.yml`.
    pub unsupported: PaperUnsupported,
    /// Warnings for the log. They never quote a value.
    pub notes: Vec<String>,
}

/// What `paper-global.yml` states under `unsupported-settings`, for the keys Plank follows.
#[derive(Debug, Clone, Copy, Default)]
#[allow(clippy::struct_field_names, reason = "Paper's key names")]
pub(crate) struct PaperUnsupported {
    pub allow_piston_duplication: Option<bool>,
    pub allow_unsafe_end_portal_teleportation: Option<bool>,
    pub allow_headless_pistons: Option<bool>,
    pub allow_permanent_block_break_exploits: Option<bool>,
}

/// A value that is not a switch leaves the key unstated, with a warning: unlike a proxy
/// setting it cannot open the server to anybody.
fn unsupported(root: &Node, notes: &mut Vec<String>) -> PaperUnsupported {
    let mut key = |name: &str| {
        switch(root, &["unsupported-settings", name]).unwrap_or_else(|problem| {
            notes.push(format!("{GLOBAL_FILE}: {problem}; it is ignored"));
            None
        })
    };
    PaperUnsupported {
        allow_piston_duplication: key("allow-piston-duplication"),
        allow_unsafe_end_portal_teleportation: key("allow-unsafe-end-portal-teleportation"),
        allow_headless_pistons: key("allow-headless-pistons"),
        allow_permanent_block_break_exploits: key("allow-permanent-block-break-exploits"),
    }
}

/// Reads the proxy settings of the Paper files in `dir`, with the rules of the release
/// `version`.
pub(crate) fn read(dir: &Path, version: GameVersion) -> Result<PaperProxies, ConfigError> {
    let global = load(dir, GLOBAL_FILE)?;
    let mut proxies = match &global {
        Some(root) => keys(root, GLOBAL_FILE).map_err(|problem| fail(dir, GLOBAL_FILE, problem))?,
        None => PaperProxies::default(),
    };

    // Old Paper releases kept everything in paper.yml. 26.3 converts it over
    // paper-global.yml at every start it is found; 26.4 only when there is no
    // paper-global.yml yet.
    let legacy_applies = version == GameVersion::V26_3 || global.is_none();
    if legacy_applies && dir.join(LEGACY_FILE).is_file() {
        let legacy = match load(dir, LEGACY_FILE)? {
            Some(root) => {
                keys(&root, LEGACY_FILE).map_err(|problem| fail(dir, LEGACY_FILE, problem))?
            }
            None => PaperProxies::default(),
        };
        if global.is_some() && !legacy.agrees_with(&proxies) {
            return Err(fail(
                dir,
                LEGACY_FILE,
                "its proxy settings differ from config/paper-global.yml, which Paper would \
                 overwrite with it",
            ));
        }
        if global.is_none() {
            proxies = legacy;
        }
    }

    if let Some(root) = &global {
        proxies.unsupported = unsupported(root, &mut proxies.notes);
    }

    let merged = global.as_ref().is_some_and(holds_spigot);
    match version {
        GameVersion::V26_3 => spigot_26_3(dir, &mut proxies)?,
        GameVersion::V26_4 if !merged => spigot_26_4(dir, &mut proxies)?,
        GameVersion::V26_4 => note_unused_spigot(dir, &mut proxies),
    }
    Ok(proxies)
}

/// Whether this `paper-global.yml` is in the format that took over `spigot.yml`.
fn holds_spigot(global: &Node) -> bool {
    global
        .get("_version")
        .and_then(Node::integer)
        .is_some_and(|format| format >= MERGED_FORMAT)
}

/// Whether the server folder has a `paper-global.yml` that took over `spigot.yml`.
pub(crate) fn merged_format(dir: &Path) -> bool {
    matches!(yaml::read(&dir.join(GLOBAL_FILE)), Ok(Some(root)) if holds_spigot(&root))
}

impl PaperProxies {
    /// Whether two sources leave the proxies the same once defaults are filled in.
    fn agrees_with(&self, other: &Self) -> bool {
        fn value<T: Clone>(stated: Option<&Stated<T>>, default: T) -> T {
            stated.map_or(default, |stated| stated.value.clone())
        }
        value(self.velocity_enabled.as_ref(), false)
            == value(other.velocity_enabled.as_ref(), false)
            && value(self.velocity_online_mode.as_ref(), true)
                == value(other.velocity_online_mode.as_ref(), true)
            && value(self.velocity_secret.as_ref(), String::new())
                == value(other.velocity_secret.as_ref(), String::new())
            && value(self.bungee_online_mode.as_ref(), true)
                == value(other.bungee_online_mode.as_ref(), true)
            && value(self.proxy_protocol.as_ref(), false)
                == value(other.proxy_protocol.as_ref(), false)
    }
}

fn fail(dir: &Path, file: &str, problem: impl Into<String>) -> ConfigError {
    ConfigError::PaperFile {
        path: dir.join(file).display().to_string(),
        problem: problem.into(),
    }
}

/// Bukkit's configuration: `settings.world-container`.
const BUKKIT_FILE: &str = "bukkit.yml";

/// The folder `level-name` is relative to, as the files of a Paper server state it.
#[derive(Debug, PartialEq, Eq)]
pub enum WorldContainer {
    /// No file names one, or it names the server folder (`.` or nothing).
    Unset,
    /// The folder, as written.
    Named(NamedContainer),
    /// The system refused the file, so what it names is not known.
    Unknown {
        /// The file.
        file: &'static str,
        /// The system's reason.
        problem: String,
    },
}

/// A folder a Paper file names, with where it says so.
#[derive(Debug, PartialEq, Eq)]
pub struct NamedContainer {
    /// The value: a path, relative ones against the server folder.
    pub value: String,
    /// The file.
    pub file: &'static str,
    /// The key.
    pub key: &'static str,
}

/// What the Paper files of a server folder say about the world container.
#[derive(Debug, PartialEq, Eq)]
pub struct WorldContainers {
    /// What the key that counts for this release says.
    pub counting: WorldContainer,
    /// The file that holds the key that counts.
    pub file: &'static str,
    /// The key that counts.
    pub key: &'static str,
    /// What the other file names, which this release does not follow: a world found there
    /// tells that the folder was set up for another release.
    pub other: Option<NamedContainer>,
}

const BUKKIT_KEY: &str = "settings.world-container";
const GLOBAL_KEY: &str = "misc.world-container";

/// The world containers of the Paper files in `dir` for the release `version`. The key that
/// counts is `settings.world-container` of `bukkit.yml`, and from 26.4, once
/// `paper-global.yml` holds the settings of `bukkit.yml`, its `misc.world-container`.
///
/// Fails when the file of the key that counts states it but cannot be understood: a server
/// that guessed would open, or create, another world. The other file never fails.
pub fn world_containers(dir: &Path, version: GameVersion) -> Result<WorldContainers, ConfigError> {
    let merged = version == GameVersion::V26_4 && merged_format(dir);
    let bukkit = || named_in_bukkit(dir);
    let global = || named_in_global(dir);
    let (counting, other, file, key) = if merged {
        (global(), bukkit(), GLOBAL_FILE, GLOBAL_KEY)
    } else {
        (bukkit(), global(), BUKKIT_FILE, BUKKIT_KEY)
    };
    let counting = match counting {
        Ok(found) => found,
        Err(problem) => {
            return Err(ConfigError::WorldContainer {
                path: std::path::absolute(dir.join(file))
                    .unwrap_or_else(|_| dir.join(file))
                    .display()
                    .to_string(),
                problem,
            });
        }
    };
    let other = match other {
        Ok(WorldContainer::Named(named)) => Some(named),
        _ => None,
    };
    Ok(WorldContainers {
        counting,
        file,
        key,
        other,
    })
}

fn named_in_global(dir: &Path) -> Result<WorldContainer, String> {
    let Some(root) = yaml::read(&dir.join(GLOBAL_FILE)).map_err(|error| error.to_string())? else {
        return Ok(WorldContainer::Unset);
    };
    let found = value(&root, &["misc", "world-container"])?;
    Ok(named(found, GLOBAL_FILE, GLOBAL_KEY))
}

fn named_in_bukkit(dir: &Path) -> Result<WorldContainer, String> {
    let path = dir.join(BUKKIT_FILE);
    let root = match yaml::read(&path) {
        Ok(Some(root)) => root,
        Err(yaml::FileError::Io(kind)) => {
            return Ok(WorldContainer::Unknown {
                file: BUKKIT_FILE,
                problem: kind.to_string(),
            });
        }
        Err(error) if mentions_world_container(&path) => return Err(error.to_string()),
        // A broken file without the key: the report of ignored settings names it.
        Ok(None) | Err(_) => return Ok(WorldContainer::Unset),
    };
    match bukkit_value(&root, &["settings", "world-container"]) {
        Some(Node::Map(_) | Node::Seq(_)) => Err(format!("`{BUKKIT_KEY}` needs a folder name")),
        found => Ok(named(found, BUKKIT_FILE, BUKKIT_KEY)),
    }
}

/// Paper takes the text of whatever the key holds; a YAML boolean reads `true` or `false`.
/// Nothing, `~`, an empty text and `.` are the server folder.
fn named(found: Option<&Node>, file: &'static str, key: &'static str) -> WorldContainer {
    let value = found.and_then(|node| match node {
        Node::Scalar {
            kind: Kind::Bool, ..
        } => node.truth().map(|on| on.to_string()),
        Node::Scalar { text, .. } => Some(text.clone()),
        _ => None,
    });
    match value {
        Some(value) if !value.is_empty() && value != "." => {
            WorldContainer::Named(NamedContainer { value, file, key })
        }
        _ => WorldContainer::Unset,
    }
}

/// Whether the text of a file the YAML reader refused names the key.
fn mentions_world_container(path: &Path) -> bool {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(1 << 20).read_to_end(&mut bytes))
        .is_ok_and(|_| String::from_utf8_lossy(&bytes).contains("world-container"))
}

/// A file as a mapping, `None` when it does not exist.
fn load(dir: &Path, file: &str) -> Result<Option<Node>, ConfigError> {
    yaml::read(&dir.join(file)).map_err(|error| fail(dir, file, error.to_string()))
}

/// The value at `path`, `None` when it is absent or empty. Every step before the last must be
/// a section; a list of one value stands for that value, as in Paper.
fn value<'a>(root: &'a Node, path: &[&str]) -> Result<Option<&'a Node>, String> {
    let mut current = root;
    for (depth, key) in path.iter().enumerate() {
        match current {
            Node::Map(_) => match current.get(key) {
                Some(next) => current = next,
                None => return Ok(None),
            },
            Node::Null => return Ok(None),
            _ => return Err(format!("`{}` is not a section", path[..depth].join("."))),
        }
    }
    match current {
        Node::Seq(items) if items.len() == 1 => current = &items[0],
        _ => {}
    }
    match current {
        Node::Null => Ok(None),
        Node::Scalar { .. } => Ok(Some(current)),
        Node::Seq(_) | Node::Map(_) => Err(format!("`{}` needs a single value", path.join("."))),
    }
}

fn switch(root: &Node, path: &[&str]) -> Result<Option<bool>, String> {
    match value(root, path)? {
        Some(node) => node
            .truth()
            .map(Some)
            .ok_or_else(|| format!("`{}` is not true or false", path.join("."))),
        None => Ok(None),
    }
}

/// A text value, taken only when Paper would read exactly the characters written.
fn secret(root: &Node, path: &[&str]) -> Result<Option<String>, String> {
    let Some(node) = value(root, path)? else {
        return Ok(None);
    };
    let exact = match node {
        Node::Scalar { text, kind } => match kind {
            Kind::Text | Kind::Merge => Some(text.clone()),
            Kind::Bool => node.truth().map(|on| on.to_string()),
            Kind::Int => node
                .integer()
                .filter(|number| number.to_string() == *text)
                .map(|_| text.clone()),
            Kind::Float | Kind::Date => None,
        },
        _ => None,
    };
    exact.map(Some).ok_or_else(|| {
        format!(
            "`{}` reads as a number or a date: put it in quotes",
            path.join(".")
        )
    })
}

fn stated<T>(value: Option<T>, file: &'static str) -> Option<Stated<T>> {
    value.map(|value| Stated { value, file })
}

/// The first of `sections` that has `key`, as a whole path; the first section otherwise.
fn locate<'a>(
    root: &Node,
    sections: &[&[&'a str]],
    key: &[&'a str],
) -> Result<Vec<&'a str>, String> {
    let whole = |section: &[&'a str]| section.iter().chain(key).copied().collect::<Vec<_>>();
    for section in sections {
        let path = whole(section);
        if value(root, &path)?.is_some() {
            return Ok(path);
        }
    }
    Ok(sections
        .first()
        .map_or_else(|| key.to_vec(), |first| whole(first)))
}

/// The proxy keys of `paper-global.yml`, or of an old `paper.yml`, which keeps them at its
/// top level or under `settings`; the top level wins.
fn keys(root: &Node, file: &'static str) -> Result<PaperProxies, String> {
    let legacy = file == LEGACY_FILE;
    let sections: &[&[&str]] = if legacy {
        &[&[], &["settings"]]
    } else {
        &[&["proxies"]]
    };
    let velocity = if legacy {
        "velocity-support"
    } else {
        "velocity"
    };
    let flag = |key: &[&str]| switch(root, &locate(root, sections, key)?);
    let bungee_online: &[&str] = if legacy {
        &["bungee-online-mode"]
    } else {
        &["bungee-cord", "online-mode"]
    };
    // paper.yml never had a switch for BungeeCord: that one is Spigot's.
    let bungee_enabled = if legacy {
        None
    } else {
        flag(&["bungee-cord", "enabled"])?
    };
    let secret_path = locate(root, sections, &[velocity, "secret"])?;
    Ok(PaperProxies {
        velocity_enabled: stated(flag(&[velocity, "enabled"])?, file),
        velocity_online_mode: stated(flag(&[velocity, "online-mode"])?, file),
        velocity_secret: stated(secret(root, &secret_path)?, file),
        bungee_enabled: stated(bungee_enabled, file),
        bungee_online_mode: stated(flag(bungee_online)?, file),
        proxy_protocol: stated(flag(&["proxy-protocol"])?, file),
        unsupported: PaperUnsupported::default(),
        notes: Vec::new(),
    })
}

/// Bukkit's view of a path: a key written with dots names the same path, and a later section
/// replaces what was there.
fn bukkit_value<'a>(node: &'a Node, path: &[&str]) -> Option<&'a Node> {
    let Node::Map(entries) = node else {
        return None;
    };
    let mut found = None;
    for (key, value) in entries {
        let parts: Vec<&str> = key.split('.').collect();
        if !path.starts_with(&parts) {
            continue;
        }
        let rest = &path[parts.len()..];
        found = if rest.is_empty() {
            Some(value)
        } else {
            bukkit_value(value, rest)
        };
    }
    found
}

/// Spigot's `settings.bungeecord` as 26.3 reads it: only a boolean switches it on, and
/// files older than version 4 are switched off.
fn spigot_26_3(dir: &Path, proxies: &mut PaperProxies) -> Result<(), ConfigError> {
    let Some(root) = load(dir, SPIGOT_FILE)? else {
        return Ok(());
    };
    if bukkit_value(&root, &["settings"])
        .is_some_and(|node| !matches!(node, Node::Map(_) | Node::Null))
    {
        return Err(fail(dir, SPIGOT_FILE, "`settings` is not a section"));
    }
    let on = match bukkit_value(&root, &["settings", "bungeecord"]) {
        None => return Ok(()),
        Some(
            node @ Node::Scalar {
                kind: Kind::Bool, ..
            },
        ) => node.truth() == Some(true),
        Some(_) => {
            proxies.notes.push(
                "spigot.yml: settings.bungeecord is not an unquoted true or false, so Paper \
                 reads it as false"
                    .to_owned(),
            );
            false
        }
    };
    let version = match bukkit_value(&root, &["config-version"]) {
        Some(
            node @ Node::Scalar {
                kind: Kind::Int, ..
            },
        ) => node.integer(),
        _ => None,
    };
    let on = on && version.is_none_or(|version| version >= 4);
    // A paper-global.yml written by 26.4 carries the switch itself; never drop it.
    if on
        || !proxies
            .bungee_enabled
            .as_ref()
            .is_some_and(|global| global.value)
    {
        proxies.bungee_enabled = stated(Some(on), SPIGOT_FILE);
    }
    Ok(())
}

/// Spigot's `settings.bungeecord` as 26.4 moves it into `paper-global.yml`: a value already
/// there wins, and a file without a `config-version` of 4 or more is switched off.
fn spigot_26_4(dir: &Path, proxies: &mut PaperProxies) -> Result<(), ConfigError> {
    if !dir.join(SPIGOT_FILE).is_file() {
        return Ok(());
    }
    let Some(root) = load(dir, SPIGOT_FILE)? else {
        return Ok(());
    };
    let path = ["settings", "bungeecord"];
    let written = value(&root, &path).map_err(|problem| fail(dir, SPIGOT_FILE, problem))?;
    let Some(written) = written else {
        return Ok(());
    };
    if proxies.bungee_enabled.is_some() {
        return Ok(());
    }
    let current = root
        .get("config-version")
        .and_then(Node::integer)
        .is_some_and(|version| version >= 4);
    let on = if current {
        written.truth().ok_or_else(|| {
            fail(
                dir,
                SPIGOT_FILE,
                "`settings.bungeecord` is not true or false",
            )
        })?
    } else {
        if written.truth() == Some(true) {
            proxies.notes.push(
                "spigot.yml: settings.bungeecord is on, but the file has no config-version of 4 \
                 or more, so Paper 26.4 reads it as off"
                    .to_owned(),
            );
        }
        false
    };
    proxies.bungee_enabled = stated(Some(on), SPIGOT_FILE);
    Ok(())
}

/// 26.4 no longer reads `spigot.yml` once `paper-global.yml` holds its settings; says so when
/// the two differ about `BungeeCord`.
fn note_unused_spigot(dir: &Path, proxies: &mut PaperProxies) {
    let Ok(Some(root)) = yaml::read(&dir.join(SPIGOT_FILE)) else {
        return;
    };
    let spigot_on = bukkit_value(&root, &["settings", "bungeecord"]).and_then(Node::truth);
    let global_on = proxies.bungee_enabled.as_ref().is_some_and(|on| on.value);
    if spigot_on == Some(true) && !global_on {
        proxies.notes.push(
            "spigot.yml: settings.bungeecord is not read, because config/paper-global.yml is \
             already in the 26.4 format; BungeeCord forwarding is set there \
             (proxies.bungee-cord.enabled)"
                .to_owned(),
        );
    }
}
