//! What the Paper, Spigot and Bukkit files of a server ask for that Plank does not do.
//!
//! Nothing here changes how the server runs. Every value of the files is compared with the one
//! Paper writes by default (`defaults/`), and a setting is listed only when it differs both
//! from that default and from what Plank does. Keys Paper does not write are not looked at,
//! except the entries of the sections an administrator fills in.

use std::fmt;
use std::path::{Path, PathBuf};

use plank_data::game_version::GameVersion;

use crate::yaml::{self, Kind, Node};
use crate::{NetherCeilingHeight, PlankConfig, paper};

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
}

impl fmt::Display for IgnoredReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "Plank does not apply these settings of the Paper, Spigot and Bukkit files of this \
             server:",
        )?;
        for setting in &self.settings {
            write!(
                f,
                "\n  {}: {}: {}",
                setting.file, setting.key, setting.effect
            )?;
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
        // From 26.4 the server follows this folder itself (`world_container`).
        if key == "misc.world-container" && self.config.world.game_version == GameVersion::V26_4 {
            return false;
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

/// Looks through the Paper, Spigot and Bukkit files in `server_dir` and the world at
/// `world_dir` for settings the server does not apply.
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
    if !merged {
        scan.file(&server_dir.join(paper::SPIGOT_FILE), Source::Spigot);
        scan.file(&server_dir.join("bukkit.yml"), Source::Bukkit);
    }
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
    scan.report
}
