//! What the files of a server ask for that Plank does not do.
//!
//! Nothing here changes how the server runs. Every value of the Paper, Spigot and Bukkit files
//! is compared with the one Paper writes by default (`defaults/`), and a setting is listed only
//! when it differs both from that default and from what Plank does. Keys Paper does not write
//! are not looked at, except the entries of the sections an administrator fills in.
//!
//! The report also covers the keys of `server.properties` that have no effect here, the values
//! there that are read as something else than written, `commands.yml`, `help.yml`, an old
//! `paper.yml` and the jars of the plugins folder. A file as it is first written says nothing.

use std::fmt;
use std::path::{Path, PathBuf};

use plank_data::game_version::GameVersion;
use plank_types::{Difficulty, GameMode, log_text};

use crate::yaml::{self, Kind, Node};
use crate::{
    ALLOW_NETHER_KEY, DEFAULTS, NetherCeilingHeight, PlankConfig, Properties, ServerProperties,
    paper,
};

/// What the server does for settings it takes from its own files.
#[derive(Debug, Clone, Copy)]
pub struct EffectiveSettings {
    /// Whether the nether is loaded.
    pub allow_nether: bool,
    /// Whether the end is loaded.
    pub allow_end: bool,
    /// `view-distance` of `server.properties`.
    pub view_distance: u32,
    /// `simulation-distance` of `server.properties`.
    pub simulation_distance: u32,
    /// `max-tick-time` of `server.properties`; zero or less switches the hang check off.
    pub max_tick_time_ms: i64,
}

/// One setting of a file that Plank does not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredSetting {
    /// The file, relative to the server folder when it is inside it.
    pub file: String,
    /// The key, with dots between its sections.
    pub key: String,
    /// What the server does instead.
    pub effect: &'static str,
}

/// The settings to warn about at start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IgnoredReport {
    /// The settings that are not applied.
    pub settings: Vec<IgnoredSetting>,
    /// Files that could not be checked, each with the reason.
    pub unread: Vec<String>,
    /// Whether newly generated chunks differ from Paper's because of a listed setting.
    pub new_terrain_differs: bool,
    /// Further warnings of one line each: values of `server.properties` that are not taken as
    /// written, the hang check switched off, plugins that are not loaded.
    pub warnings: Vec<String>,
}

/// The keys of one file, under what happens instead of each.
type Groups<'a> = Vec<(&'static str, Vec<&'a str>)>;

/// The most keys named for one file and one thing that happens instead. The rest are counted.
const KEYS_SHOWN: usize = 20;

impl fmt::Display for IgnoredReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Plank does not apply these settings of the files of this server:")?;
        // One line for each file, its keys grouped by what happens instead.
        let mut files: Vec<(&str, Groups<'_>)> = Vec::new();
        for setting in &self.settings {
            let at = files.iter().position(|(file, _)| *file == setting.file);
            let at = at.unwrap_or_else(|| {
                files.push((&setting.file, Vec::new()));
                files.len() - 1
            });
            let groups = &mut files[at].1;
            match groups
                .iter_mut()
                .find(|(effect, _)| *effect == setting.effect)
            {
                Some((_, keys)) => keys.push(&setting.key),
                None => groups.push((setting.effect, vec![&setting.key])),
            }
        }
        for (file, groups) in files {
            write!(f, "\n  {}", log_text(file))?;
            for (index, (effect, keys)) in groups.into_iter().enumerate() {
                f.write_str(if index == 0 { ": " } else { "; " })?;
                for (index, key) in keys.iter().take(KEYS_SHOWN).enumerate() {
                    let comma = if index == 0 { "" } else { ", " };
                    write!(f, "{comma}{}", log_text(key))?;
                }
                if let Some(more @ 1..) = keys.len().checked_sub(KEYS_SHOWN) {
                    write!(f, " and {more} more")?;
                }
                write!(f, ": {effect}")?;
            }
        }
        if self.new_terrain_differs {
            f.write_str(
                "\nNew terrain will differ from what Paper generated with these files: the seeds \
                 and generation settings listed above are ignored.",
            )?;
        }
        Ok(())
    }
}

/// The kinds of file, each with its own defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// `paper-global.yml`.
    Global,
    /// `paper-world-defaults.yml` and each `paper-world.yml`.
    World,
    /// `spigot.yml`.
    Spigot,
    /// `bukkit.yml`.
    Bukkit,
}

impl Source {
    fn defaults(self) -> &'static str {
        match self {
            Self::Global => include_str!("defaults/paper-global.yml"),
            Self::World => include_str!("defaults/paper-world.yml"),
            Self::Spigot => include_str!("defaults/spigot.yml"),
            Self::Bukkit => include_str!("defaults/bukkit.yml"),
        }
    }

    /// Whether Bukkit's reader takes the file, where a dotted key is a path.
    fn dotted(self) -> bool {
        matches!(self, Self::Spigot | Self::Bukkit)
    }
}

/// Sections an administrator adds entries to: an entry Paper does not write is a setting.
const OPEN_SECTIONS: [&str; 14] = [
    "anticheat.obfuscation.items.model-overrides",
    "attributes.overrides",
    "chunks.entity-per-chunk-save-limit",
    "entities.behavior.door-breaking-difficulty",
    "entities.spawning.alt-item-despawn-rate.items",
    "entities.spawning.despawn-time",
    "feature-seeds.features",
    "packet-limiter.overrides",
    "stats.forced-custom-stat-values",
    "stats.forced-stats",
    "structure-seeds.structure-sets",
    "tick-rates.behavior",
    "tick-rates.sensor",
    "world-generators",
];

const STRUCTURE_SETS: &str = "structure-seeds.structure-sets.";

/// The vanilla seed of each structure set, which also changes nothing. Mineshafts and
/// strongholds have none.
const STRUCTURE_SEEDS: [(&str, i64); 19] = [
    ("villages", 10_387_312),
    ("desert_pyramids", 14_357_617),
    ("igloos", 14_357_618),
    ("jungle_temples", 14_357_619),
    ("swamp_huts", 14_357_620),
    ("ocean_monuments", 10_387_313),
    ("shipwrecks", 165_745_295),
    ("ocean_ruins", 14_357_621),
    ("pillager_outposts", 165_745_296),
    ("end_cities", 10_387_313),
    ("nether_complexes", 30_084_232),
    ("woodland_mansions", 10_387_319),
    ("nether_fossils", 14_357_921),
    ("ruined_portals", 34_222_645),
    ("ancient_cities", 20_083_232),
    ("trail_ruins", 83_469_867),
    ("trial_chambers", 94_251_327),
    ("abandoned_camp", 91_231_127),
    ("buried_treasures", 10_387_320),
];

const SLIME_SEED: i64 = 987_234_911;
const THROTTLE_MS: f64 = 4000.0;

const SEED: &str = "the custom seed is ignored, the vanilla one is used";
const GENERATOR: &str = "plugin generators do not run, the world is generated as vanilla";

fn scalar(value: &dyn fmt::Display, kind: Kind) -> Node {
    Node::Scalar {
        text: value.to_string(),
        kind,
    }
}

/// A name without the namespace Paper may or may not write.
fn plain(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// The entry `name` of a section of the defaults, namespaced or not.
fn named<'d>(section: &'d Node, name: &str) -> Option<&'d Node> {
    section
        .get(name)
        .or_else(|| section.get(&format!("minecraft:{name}")))
}

/// Whether `node` says what `default` says, as Paper reads the two.
#[allow(clippy::float_cmp)] // configured values are compared as written
fn same(node: &Node, default: &Node) -> bool {
    match (node, default) {
        // An empty value leaves Paper's default.
        (Node::Null, _) => true,
        (Node::Seq(items), Node::Seq(defaults)) => {
            items.len() == defaults.len()
                && items
                    .iter()
                    .zip(defaults)
                    .all(|(item, default)| same(item, default))
        }
        (
            Node::Scalar { text, .. },
            Node::Scalar {
                text: expected,
                kind,
            },
        ) => {
            if *kind == Kind::Bool {
                // A value that is no switch is an error Paper answers with the default.
                return node
                    .truth()
                    .is_none_or(|value| Some(value) == default.truth());
            }
            if let Some(expected) = default.number() {
                return match node.number() {
                    Some(value) => value == expected,
                    None => text == "default",
                };
            }
            // Paper takes its choices in any case.
            if expected
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b == b'_')
            {
                text.eq_ignore_ascii_case(expected)
            } else {
                plain(text) == plain(expected)
            }
        }
        _ => false,
    }
}

/// Keys where Paper reads a negative number as "the default".
fn negative_is_default(key: &str) -> bool {
    key.starts_with("entities.spawning.spawn-limits.")
        || key.starts_with("entities.spawning.ticks-per-spawn.")
        || (key.starts_with("ticks-per.") && key.ends_with("-spawns"))
        || matches!(
            key,
            "entities.spawning.monster-spawn-max-light-level"
                | "entities.spawning.skeleton-horse-thunder-spawn-chance"
                | "entities.behavior.zombie-villager-infection-chance"
        )
}

/// Whether `node` is one of the other spellings of the default at `key`.
fn spells_default(key: &str, node: &Node) -> bool {
    let Some(value) = node.number() else {
        return false;
    };
    if key.ends_with("view-distance") || key.ends_with("simulation-distance") {
        return value <= 0.0;
    }
    if key.starts_with("world-settings.*.growth.") {
        return value == 0.0;
    }
    value < 0.0 && negative_is_default(key)
}

/// What the server does for a key it takes from its own files.
fn followed(key: &str, config: &PlankConfig, ours: &EffectiveSettings) -> Option<Node> {
    let switch = |on: bool| scalar(&on, Kind::Bool);
    let number = |value: i64| scalar(&value, Kind::Int);
    let portals = &config.portals;
    Some(match key {
        "misc.enable-nether" => switch(ours.allow_nether),
        "misc.enable-end" | "settings.allow-end" => switch(ours.allow_end),
        "chunks.view-distance" | "world-settings.*.view-distance" => {
            number(ours.view_distance.into())
        }
        "chunks.simulation-distance" | "world-settings.*.simulation-distance" => {
            number(ours.simulation_distance.into())
        }
        "world-settings.*.enable-zombie-pigmen-portal-spawns"
        | "entities.spawning.portal-zombified-piglins.enabled" => {
            switch(portals.enable_zombie_pigmen_portal_spawns)
        }
        "entities.behavior.nerf-pigmen-from-nether-portals"
        | "entities.spawning.portal-zombified-piglins.nerf" => {
            switch(portals.nerf_pigmen_from_nether_portals)
        }
        "misc.disable-end-credits" => switch(portals.disable_end_credits),
        "unsupported-settings.allow-piston-duplication" => {
            switch(config.unsupported.allow_piston_duplication)
        }
        "unsupported-settings.allow-unsafe-end-portal-teleportation" => {
            switch(config.unsupported.allow_unsafe_end_portal_teleportation)
        }
        "unsupported-settings.allow-headless-pistons" => {
            switch(config.unsupported.allow_headless_pistons)
        }
        "unsupported-settings.allow-permanent-block-break-exploits" => {
            switch(config.unsupported.allow_permanent_block_break_exploits)
        }
        "environment.portal-search-radius" => number(portals.portal_search_radius.into()),
        "environment.portal-create-radius" => number(portals.portal_create_radius.into()),
        "environment.portal-search-vanilla-dimension-scaling" => {
            switch(portals.portal_search_vanilla_dimension_scaling)
        }
        "environment.nether-ceiling-void-damage-height" => {
            match portals.nether_ceiling_void_damage_height {
                NetherCeilingHeight::Disabled => scalar(&"disabled", Kind::Text),
                NetherCeilingHeight::Height(height) => number(height.into()),
            }
        }
        "environment.max-block-ticks" => number(config.ticks.max_block_ticks.get().into()),
        "environment.max-fluid-ticks" => number(config.ticks.max_fluid_ticks.get().into()),
        "command-blocks.permissions-level" => {
            number(config.command_blocks.permissions_level.into())
        }
        // The key of `server.properties` counts here. Paper reads a time of 0 or less as 300.
        "settings.timeout-time" if ours.max_tick_time_ms > 0 => {
            number(ours.max_tick_time_ms / 1000)
        }
        // Paper also writes this seed as "default".
        "entities.spawning.slime-chunk-seed" => number(SLIME_SEED),
        _ => return None,
    })
}

/// The value of an entry of an open section that would change nothing.
fn entry_default(key: &str) -> Option<Node> {
    if let Some(set) = key.strip_prefix(STRUCTURE_SETS) {
        return STRUCTURE_SEEDS
            .iter()
            .find(|(name, _)| *name == set)
            .map(|(_, seed)| scalar(seed, Kind::Int));
    }
    if key.starts_with("chunks.entity-per-chunk-save-limit.") {
        return Some(scalar(&-1, Kind::Int));
    }
    key.starts_with("entities.spawning.despawn-time.")
        .then(|| scalar(&"disabled", Kind::Text))
}

/// What the server does instead of the setting at `key`, and whether new terrain differs.
fn effect(key: &str) -> (&'static str, bool) {
    let key = key.strip_prefix("world-settings.*.").unwrap_or(key);
    let text = match key {
        "anticheat.anti-xray.enabled" => {
            "anti-xray is NOT active: players are sent the hidden ores"
        }
        "seed-slime" | "entities.spawning.slime-chunk-seed" => "slime chunks use the default seed",
        "environment.generate-flat-bedrock" => {
            return ("new chunks get the vanilla rough bedrock", true);
        }
        "environment.fix-missing-tree-snow" => {
            return ("new chunks are generated without this fix", true);
        }
        _ if key.starts_with("seed-")
            || key.starts_with("structure-seeds.")
            || key.starts_with("feature-seeds.") =>
        {
            return (SEED, true);
        }
        _ if key.starts_with("world-generators.") || key.starts_with("worlds.") => {
            return (GENERATOR, true);
        }
        "misc.enable-nether" => "the nether is loaded; set allow-nether in server.properties",
        "misc.world-container" => {
            "not applied in 26.3 mode; the worlds are where bukkit.yml or --world-dir say, else \
             in the server folder"
        }
        "misc.enable-end" | "settings.allow-end" => {
            "the end is loaded; set [levels] allow-end in plank.toml"
        }
        "misc.connection-throttle" | "settings.connection-throttle" => {
            "set [network] connection-throttle in plank.toml"
        }
        "command-blocks.permissions-level" => {
            "set [command-blocks] permissions-level in plank.toml"
        }
        "settings.timeout-time" => "set max-tick-time in server.properties, the key that counts",
        "environment.max-block-ticks" | "environment.max-fluid-ticks" => {
            "set [ticks] in plank.toml"
        }
        "environment.nether-ceiling-void-damage-height"
        | "environment.portal-search-radius"
        | "environment.portal-create-radius"
        | "environment.portal-search-vanilla-dimension-scaling"
        | "misc.disable-end-credits"
        | "enable-zombie-pigmen-portal-spawns"
        | "entities.spawning.portal-zombified-piglins.enabled"
        | "entities.spawning.portal-zombified-piglins.nerf"
        | "entities.behavior.nerf-pigmen-from-nether-portals" => "set [portals] in plank.toml",
        "view-distance" | "chunks.view-distance" => {
            "every world uses view-distance of server.properties"
        }
        "simulation-distance" | "chunks.simulation-distance" => {
            "every world uses simulation-distance of server.properties"
        }
        _ if key.starts_with("entities.spawning.spawn-limits.")
            || key.starts_with("spawn-limits.") =>
        {
            "the vanilla mob caps are used"
        }
        _ if key.starts_with("entities.spawning.ticks-per-spawn.")
            || (key.starts_with("ticks-per.") && key.ends_with("-spawns")) =>
        {
            "mobs spawn at the vanilla rate"
        }
        "unsupported-settings.allow-piston-duplication"
        | "unsupported-settings.allow-unsafe-end-portal-teleportation"
        | "unsupported-settings.allow-headless-pistons"
        | "unsupported-settings.allow-permanent-block-break-exploits" => {
            "the key written in [technical] of plank.toml, or its mode = true, wins"
        }
        _ if key.starts_with("packet-limiter.") => "packets are limited at Paper's default rate",
        _ => "not applied",
    };
    (text, false)
}

/// The comparison of one file with its defaults.
struct Walk<'a> {
    source: Source,
    file: String,
    config: &'a PlankConfig,
    ours: &'a EffectiveSettings,
    report: &'a mut IgnoredReport,
    /// The keys down to the value being looked at, as the file writes them.
    shown: Vec<String>,
    /// The same without namespaces and with `*` for the name of a world.
    keys: Vec<String>,
}

impl Walk<'_> {
    fn section(&mut self, node: &Node, default: &Node) {
        match (node, default) {
            (Node::Map(entries), Node::Map(_)) => {
                for (name, value) in entries {
                    let per_world = self.source == Source::Spigot
                        && self.keys.last().is_some_and(|key| key == "world-settings");
                    let key = if per_world { "*" } else { plain(name) };
                    let known = if per_world {
                        default.get("default")
                    } else if self.source.dotted() {
                        key.split('.').try_fold(default, named)
                    } else {
                        named(default, key)
                    };
                    let open = known.is_none() && self.in_open_section();
                    self.shown.push(name.clone());
                    self.keys.push(key.to_owned());
                    if let Some(known) = known {
                        self.section(value, known);
                    } else if open {
                        self.entry(value);
                    }
                    self.shown.pop();
                    self.keys.pop();
                }
            }
            // A range written as `horizontal` and `vertical` instead of one value.
            (Node::Map(entries), Node::Scalar { .. }) => {
                for (name, value) in entries {
                    self.shown.push(name.clone());
                    self.keys.push(name.clone());
                    self.section(value, default);
                    self.shown.pop();
                    self.keys.pop();
                }
            }
            // A single value where a section belongs says nothing.
            (_, Node::Map(_)) => {}
            _ => {
                let key = self.keys.join(".");
                if self.differs(&key, node, default) {
                    self.list(&key);
                }
            }
        }
    }

    fn in_open_section(&self) -> bool {
        let parent = self.keys.join(".");
        OPEN_SECTIONS.iter().any(|section| {
            parent
                .strip_prefix(section)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
    }

    /// An entry Paper does not write by itself.
    fn entry(&mut self, node: &Node) {
        let key = self.keys.join(".");
        let changes = match entry_default(&key) {
            Some(default) => !same(node, &default),
            None => !matches!(node, Node::Null),
        };
        if changes {
            self.list(&key);
        }
    }

    #[allow(clippy::float_cmp)] // configured values are compared as written
    fn differs(&self, key: &str, node: &Node, default: &Node) -> bool {
        if matches!(
            key,
            "misc.connection-throttle" | "settings.connection-throttle"
        ) {
            // Behind a proxy neither server throttles; 0 and below switch the throttle off.
            #[allow(clippy::cast_precision_loss)]
            let ours = self.config.network.connection_throttle.max(0) as f64;
            let proxied =
                self.config.effective_velocity_enabled() || self.config.effective_bungee_enabled();
            return !proxied
                && node
                    .number()
                    .map(|value| value.max(0.0))
                    .is_some_and(|value| value != THROTTLE_MS && value != ours);
        }
        if same(node, default) || spells_default(key, node) {
            return false;
        }
        followed(key, self.config, self.ours).is_none_or(|ours| !same(node, &ours))
    }

    fn list(&mut self, key: &str) {
        let (effect, terrain) = effect(key);
        self.report.new_terrain_differs |= terrain;
        self.report.settings.push(IgnoredSetting {
            file: self.file.clone(),
            key: self.shown.join("."),
            effect,
        });
    }

    /// The world generators of `bukkit.yml`, which Paper writes no default for.
    fn generators(&mut self, root: &Node) {
        let Some(Node::Map(worlds)) = root.get("worlds") else {
            return;
        };
        for (world, settings) in worlds {
            for name in ["generator", "biome-provider"] {
                if settings
                    .get(name)
                    .is_some_and(|value| !matches!(value, Node::Null))
                {
                    self.shown = vec!["worlds".to_owned(), world.clone(), name.to_owned()];
                    self.list("worlds.*");
                }
            }
        }
        self.shown.clear();
    }
}

struct Scan<'a> {
    server_dir: &'a Path,
    config: &'a PlankConfig,
    ours: &'a EffectiveSettings,
    report: IgnoredReport,
}

impl Scan<'_> {
    fn name(&self, path: &Path) -> String {
        path.strip_prefix(self.server_dir)
            .unwrap_or(path)
            .display()
            .to_string()
    }

    fn load(&mut self, path: &Path) -> Option<Node> {
        match yaml::read(path) {
            Ok(root) => root,
            Err(error) => {
                let name = self.name(path);
                self.report.unread.push(format!("{name}: {error}"));
                None
            }
        }
    }

    fn file(&mut self, path: &Path, source: Source) {
        let Some(root) = self.load(path) else {
            return;
        };
        let file = self.name(path);
        let defaults = match yaml::parse(source.defaults()) {
            Ok(defaults) => defaults,
            Err(error) => {
                self.report
                    .unread
                    .push(format!("{file}: the built-in defaults: {error}"));
                return;
            }
        };
        let mut walk = Walk {
            source,
            file,
            config: self.config,
            ours: self.ours,
            report: &mut self.report,
            shown: Vec::new(),
            keys: Vec::new(),
        };
        walk.section(&root, &defaults);
        if source == Source::Bukkit {
            walk.generators(&root);
        }
    }

    fn add(&mut self, file: &str, key: String, effect: &'static str) {
        self.report.settings.push(IgnoredSetting {
            file: file.to_owned(),
            key,
            effect,
        });
    }

    fn properties(&mut self) {
        let Ok(bytes) = std::fs::read(self.server_dir.join(PROPERTIES_FILE)) else {
            // Read, or created, before the report: there is nothing to add here.
            return;
        };
        // UTF-8, or else ISO-8859-1, as the file is read at start.
        let text = String::from_utf8(bytes)
            .unwrap_or_else(|e| e.as_bytes().iter().map(|&b| char::from(b)).collect());
        let props = Properties::parse(text.strip_prefix('\u{feff}').unwrap_or(&text));
        let v26_4 = self.config.world.game_version == GameVersion::V26_4;
        for (key, parent, effect) in UNUSED_PROPERTIES {
            if changed(&props, key) && parent.is_none_or(|parent| changed(&props, parent)) {
                self.add(PROPERTIES_FILE, key.to_owned(), effect);
            }
        }
        // Only 26.4 has this key.
        if v26_4 && changed(&props, "key-rotation-period-seconds") {
            self.add(
                PROPERTIES_FILE,
                "key-rotation-period-seconds".to_owned(),
                NOT_APPLIED,
            );
        }
        if changed(&props, "debug") {
            self.add(
                PROPERTIES_FILE,
                "debug".to_owned(),
                "set the environment variable PLANK_LOG=debug for more detail",
            );
        }
        // No default: the official server sets the rule at each start when the key is there.
        if props
            .get("announce-player-achievements")
            .is_some_and(|value| !value.eq_ignore_ascii_case("true"))
        {
            self.add(
                PROPERTIES_FILE,
                "announce-player-achievements".to_owned(),
                "use /gamerule show_advancement_messages false",
            );
        }
        // The resource pack is left out, so that its own warnings are not said twice.
        let mut others = props.clone();
        others.set("resource-pack", "");
        // A file the server cannot use has stopped the start already.
        if let Ok(typed) = ServerProperties::from_properties(&others) {
            let keys = DEFAULTS.iter().map(|(key, _)| *key);
            for key in keys.chain([ALLOW_NETHER_KEY]) {
                self.report
                    .warnings
                    .extend(taken_otherwise(&props, &typed, key));
            }
        }
    }

    /// `commands.yml`, but for the alias Paper writes into it.
    fn commands(&mut self) {
        let Some(root) = self.load(&self.server_dir.join(COMMANDS_FILE)) else {
            return;
        };
        if let Some(Node::Map(aliases)) = root.get("aliases") {
            for (name, _) in aliases {
                if name != "icanhasbukkit" {
                    let key = format!("aliases.{name}");
                    self.add(COMMANDS_FILE, key, "the alias is an unknown command");
                }
            }
        }
        if root.get("command-block-overrides").is_some_and(asks) {
            let key = "command-block-overrides".to_owned();
            self.add(COMMANDS_FILE, key, NOT_APPLIED);
        }
        if root.get("ignore-vanilla-permissions").and_then(Node::truth) == Some(true) {
            let key = "ignore-vanilla-permissions".to_owned();
            self.add(COMMANDS_FILE, key, NOT_APPLIED);
        }
    }

    fn help(&mut self) {
        let Some(root) = self.load(&self.server_dir.join(HELP_FILE)) else {
            return;
        };
        let effect = "/help does not use it";
        for key in [
            "general-topics",
            "index-topics",
            "amended-topics",
            "ignore-plugins",
        ] {
            if root.get(key).is_some_and(asks) {
                self.add(HELP_FILE, key.to_owned(), effect);
            }
        }
        // Paper's default is true, so only false asks for something.
        let index = "command-topics-in-master-index";
        if root.get(index).and_then(Node::truth) == Some(false) {
            self.add(HELP_FILE, index.to_owned(), effect);
        }
    }

    /// The single file of old Paper releases, of which only the proxy keys are read.
    fn legacy(&mut self) {
        let Some(root) = self.load(&self.server_dir.join(paper::LEGACY_FILE)) else {
            return;
        };
        if more_than_proxies(&root, &mut Vec::new()) {
            let key = "every setting but the proxy settings".to_owned();
            self.add(paper::LEGACY_FILE, key, NOT_APPLIED);
        }
    }

    /// The switches of `bukkit.yml` for old plugins, which Paper writes no default for.
    fn compatibility(&mut self) {
        // What is wrong with the file is said by the comparison with its defaults.
        let Ok(Some(root)) = yaml::read(&self.server_dir.join("bukkit.yml")) else {
            return;
        };
        let section = root
            .get("settings")
            .and_then(|settings| settings.get("compatibility"));
        if let Some(Node::Map(entries)) = section {
            for (name, value) in entries {
                if asks(value) {
                    let key = format!("settings.compatibility.{name}");
                    self.add("bukkit.yml", key, "plugins do not run");
                }
            }
        }
    }

    fn plugins(&mut self) {
        let Ok(entries) = std::fs::read_dir(self.server_dir.join("plugins")) else {
            return;
        };
        let jars = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "jar") && path.is_file())
            .count();
        if jars > 0 {
            self.report.warnings.push(format!(
                "Plank runs no plugins yet: {jars} jar file(s) in the plugins folder are not \
                 loaded"
            ));
        }
    }
}

const COMMANDS_FILE: &str = "commands.yml";
const HELP_FILE: &str = "help.yml";
const PROPERTIES_FILE: &str = "server.properties";

const NOT_APPLIED: &str = "not applied";
const NO_QUERY: &str = "the server does not answer queries";
const NO_MANAGEMENT: &str = "there is no management server";

/// Keys of `server.properties` with no effect here: the key, the key that has to be changed
/// from its default for this one to mean anything, and what happens instead. No value is ever
/// printed, as some of them are secrets. `management-server-secret` is left out: it has no
/// default to differ from.
const UNUSED_PROPERTIES: [(&str, Option<&str>, &str); 17] = {
    const M: Option<&str> = Some("management-server-enabled");
    [
        ("enable-query", None, NO_QUERY),
        ("query.port", Some("enable-query"), NO_QUERY),
        ("rate-limit", None, NOT_APPLIED),
        (
            "enable-code-of-conduct",
            None,
            "no code of conduct is shown",
        ),
        (
            "text-filtering-config",
            None,
            "chat and texts are NOT filtered",
        ),
        (
            "text-filtering-version",
            Some("text-filtering-config"),
            "chat and texts are NOT filtered",
        ),
        ("management-server-enabled", None, NO_MANAGEMENT),
        ("management-server-host", M, NO_MANAGEMENT),
        ("management-server-port", M, NO_MANAGEMENT),
        ("management-server-allowed-origins", M, NO_MANAGEMENT),
        ("management-server-tls-enabled", M, NO_MANAGEMENT),
        ("management-server-tls-keystore", M, NO_MANAGEMENT),
        ("management-server-tls-keystore-password", M, NO_MANAGEMENT),
        ("status-heartbeat-interval", None, NOT_APPLIED),
        ("enable-jmx-monitoring", None, NOT_APPLIED),
        ("initial-enabled-packs", None, NOT_APPLIED),
        ("initial-disabled-packs", None, NOT_APPLIED),
    ]
};

/// The switches of `server.properties` the server reads.
const SWITCHES: [&str; 18] = [
    "accepts-transfers",
    "allow-flight",
    "allow-nether",
    "broadcast-console-to-ops",
    "broadcast-rcon-to-ops",
    "enable-rcon",
    "enable-status",
    "enforce-secure-profile",
    "enforce-whitelist",
    "force-gamemode",
    "generate-structures",
    "hardcore",
    "hide-online-players",
    "log-ips",
    "online-mode",
    "prevent-proxy-connections",
    "require-resource-pack",
    "white-list",
];

/// The default of a key as the properties reader sees it.
fn property_default(key: &str) -> &'static str {
    // Read but never written, so not among the defaults: absent is on.
    if key == ALLOW_NETHER_KEY {
        return "true";
    }
    DEFAULTS
        .iter()
        .find(|(name, _)| *name == key)
        .map_or("false", |(_, value)| value)
}

/// Whether the file sets `key` to something else than its default, as Java reads the two.
fn changed(props: &Properties, key: &str) -> bool {
    let Some(value) = props.get(key) else {
        return false;
    };
    let default = property_default(key);
    if default == "true" || default == "false" {
        value.eq_ignore_ascii_case("true") != (default == "true")
    } else if let Ok(expected) = default.parse::<i64>() {
        value.trim().parse::<i64>().unwrap_or(expected) != expected
    } else {
        value.trim() != default
    }
}

/// What the server takes for the number at `key`, `None` when it reads no number there.
fn number_used(typed: &ServerProperties, key: &str, written: Option<i64>) -> Option<i64> {
    // The server keeps both distances within 2 to 32.
    let distance = |used: u8| written.unwrap_or(used.into()).clamp(2, 32);
    Some(match key {
        "server-port" => typed.server_port.into(),
        "rcon.port" => typed.rcon_port.into(),
        "view-distance" => distance(typed.view_distance),
        "simulation-distance" => distance(typed.simulation_distance),
        "max-players" => typed.max_players.into(),
        "op-permission-level" => typed.op_permission_level.into(),
        "network-compression-threshold" => typed.network_compression_threshold.into(),
        "command-spam-threshold-seconds" => typed.command_spam_threshold_seconds.into(),
        "chat-spam-threshold-seconds" => typed.chat_spam_threshold_seconds.into(),
        "spawn-protection" => typed.spawn_protection.into(),
        "player-idle-timeout" => typed.player_idle_timeout.into(),
        "max-chained-neighbor-updates" => typed.max_chained_neighbor_updates.into(),
        "max-world-size" => typed.max_world_size.into(),
        "max-tick-time" => typed.max_tick_time,
        "pause-when-empty-seconds" => typed.pause_when_empty_seconds.into(),
        "entity-broadcast-range-percentage" => typed.entity_broadcast_range_percentage.into(),
        _ => return None,
    })
}

fn is_whole_number(text: &str) -> bool {
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

/// The warning for a value that is not taken as written.
fn taken_otherwise(props: &Properties, typed: &ServerProperties, key: &str) -> Option<String> {
    let value = props.get(key)?;
    // Never quote what may be a secret: a line that ends in a backslash takes the next one,
    // with whatever it holds, into its value.
    let lower = value.to_ascii_lowercase();
    let secret = props.is_joined(key)
        || ["password", "secret", "token"]
            .iter()
            .any(|word| lower.contains(word));
    let shown = if secret {
        "the value".to_owned()
    } else {
        format!("\"{}\"", log_text(value))
    };
    let line = |what: &str| Some(format!("{PROPERTIES_FILE}: {key}: {shown} {what}"));
    if SWITCHES.contains(&key) {
        // `allow-nether` is on only for exactly `true`, the others in any case.
        let (on, off) = if key == ALLOW_NETHER_KEY {
            (value == "true", value == "false")
        } else {
            (
                value.eq_ignore_ascii_case("true"),
                value.eq_ignore_ascii_case("false"),
            )
        };
        let as_default = value.is_empty() && property_default(key) == "false";
        return if on || off || as_default {
            None
        } else {
            line("is not true or false, so it counts as false")
        };
    }
    let number = value.trim().parse::<i64>().ok();
    match key {
        "gamemode" => {
            let name = value.trim();
            let known = match name.parse::<i32>() {
                Ok(id) => u8::try_from(id).is_ok_and(|id| GameMode::from_id(id).is_some()),
                Err(_) => GameMode::from_name(name).is_some(),
            };
            let used = typed.game_mode.name();
            (!known).then(|| line(&format!("is not a game mode, so {used} is used")))?
        }
        "difficulty" => {
            let name = value.trim();
            let known = match name.parse::<i32>() {
                Ok(id) => u8::try_from(id).is_ok_and(|id| Difficulty::from_id(id).is_some()),
                Err(_) => Difficulty::from_name(name).is_some(),
            };
            let used = typed.difficulty.name();
            (!known).then(|| line(&format!("is not a difficulty, so {used} is used")))?
        }
        _ => {
            let used = number_used(typed, key, number)?;
            match number {
                // Digits alone that do not fit 64 bits are still a number.
                None if !is_whole_number(value.trim()) => {
                    line(&format!("is not a whole number, so {used} is used"))
                }
                None => line(&format!("is out of range, so {used} is used")),
                Some(written) if written != used => {
                    line(&format!("is out of range, so {used} is used"))
                }
                Some(_) => None,
            }
        }
    }
}

/// The leaves of an old `paper.yml` other than the proxy keys and its version.
fn more_than_proxies(node: &Node, path: &mut Vec<String>) -> bool {
    match node {
        Node::Map(entries) => entries.iter().any(|(name, value)| {
            path.push(name.clone());
            let more = more_than_proxies(value, path);
            path.pop();
            more
        }),
        Node::Null => false,
        _ => {
            let key = path.join(".");
            let key = key.strip_prefix("settings.").unwrap_or(&key);
            !matches!(
                key,
                "config-version"
                    | "_version"
                    | "proxy-protocol"
                    | "bungee-online-mode"
                    | "velocity-support.enabled"
                    | "velocity-support.online-mode"
                    | "velocity-support.secret"
            )
        }
    }
}

/// Whether a value of `help.yml` asks for something.
fn asks(node: &Node) -> bool {
    match node {
        Node::Null => false,
        Node::Map(entries) => !entries.is_empty(),
        Node::Seq(items) => !items.is_empty(),
        Node::Scalar { .. } => node.truth() != Some(false),
    }
}

/// The folders that may hold a `paper-world.yml`, in the current and the older layout.
fn world_folders(world_dir: &Path) -> Vec<PathBuf> {
    let mut folders = vec![world_dir.to_path_buf()];
    if let Some(name) = world_dir.file_name().and_then(|name| name.to_str()) {
        folders.push(world_dir.with_file_name(format!("{name}_nether")));
        folders.push(world_dir.with_file_name(format!("{name}_the_end")));
    }
    for dimension in ["overworld", "the_nether", "the_end"] {
        folders.push(world_dir.join("dimensions/minecraft").join(dimension));
    }
    folders
}

/// Looks through the files in `server_dir` and the world at `world_dir` for settings the server
/// does not apply.
pub fn ignored_settings(
    server_dir: &Path,
    world_dir: &Path,
    config: &PlankConfig,
    ours: &EffectiveSettings,
) -> IgnoredReport {
    let mut scan = Scan {
        server_dir,
        config,
        ours,
        report: IgnoredReport::default(),
    };
    scan.properties();
    scan.file(&server_dir.join(paper::GLOBAL_FILE), Source::Global);
    scan.file(
        &server_dir.join("config/paper-world-defaults.yml"),
        Source::World,
    );
    for folder in world_folders(world_dir) {
        scan.file(&folder.join("paper-world.yml"), Source::World);
    }
    // 26.4 stops reading these two once paper-global.yml holds their settings.
    let merged =
        config.world.game_version == GameVersion::V26_4 && paper::merged_format(server_dir);
    // From 26.4 the server follows the world container of a file in that format
    // (`world_containers`); before, `bukkit.yml` still holds it.
    if merged {
        scan.report
            .settings
            .retain(|setting| setting.key != "misc.world-container");
    } else if config.world.game_version == GameVersion::V26_4 {
        for setting in &mut scan.report.settings {
            if setting.key == "misc.world-container" {
                setting.effect = "not applied while paper-global.yml is not in the 26.4 format; \
                                  the worlds are where bukkit.yml or --world-dir say, else in \
                                  the server folder";
            }
        }
    }
    if !merged {
        scan.file(&server_dir.join(paper::SPIGOT_FILE), Source::Spigot);
        scan.file(&server_dir.join("bukkit.yml"), Source::Bukkit);
        scan.compatibility();
    }
    scan.legacy();
    scan.commands();
    scan.help();
    let permissions = server_dir.join("permissions.yml");
    if let Some(Node::Map(entries)) = scan.load(&permissions)
        && !entries.is_empty()
    {
        scan.report.settings.push(IgnoredSetting {
            file: "permissions.yml".to_owned(),
            key: "(every entry)".to_owned(),
            effect: "these permissions are not applied",
        });
    }
    scan.plugins();
    if ours.max_tick_time_ms <= 0 {
        scan.report.warnings.push(
            "max-tick-time is 0 or less: Plank's own check for a hanging tick is off (on Paper \
             this key does nothing)"
                .to_owned(),
        );
    }
    scan.report
}
