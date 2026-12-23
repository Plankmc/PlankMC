//! What the Paper, Spigot and Bukkit files of a server ask for that Plank does not do.
//!
//! Nothing here changes how the server runs. A setting is listed only when its value differs
//! both from Paper's default and from what Plank does.

use std::fmt;
use std::path::{Path, PathBuf};

use plank_data::game_version::GameVersion;

use crate::yaml::{self, Node};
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

/// How a value is compared with the default and with what Plank does.
#[derive(Clone)]
enum Rule {
    Switch {
        default: bool,
        ours: bool,
    },
    /// A number; `default` as a word and negative numbers stand for the default.
    Number {
        default: f64,
        ours: f64,
    },
    /// A number whose default is the word `default`.
    Unset {
        ours: f64,
    },
    /// A seed, which may be negative; `None` when the default is the word `default`.
    Seed(Option<i64>),
    Word {
        default: &'static str,
        ours: String,
    },
    /// A section or list that is empty by default.
    Entries,
    /// A key that is absent by default.
    Present,
}

impl Rule {
    #[allow(clippy::float_cmp)] // configured values are compared as written
    fn differs(&self, node: &Node) -> bool {
        match self {
            Self::Switch { default, ours } => node
                .truth()
                .is_some_and(|value| value != *default && value != *ours),
            Self::Number { default, ours } => node
                .number()
                .is_some_and(|value| value >= 0.0 && value != *default && value != *ours),
            Self::Unset { ours } => node
                .number()
                .is_some_and(|value| value >= 0.0 && value != *ours),
            Self::Seed(default) => node.integer().is_some_and(|value| Some(value) != *default),
            Self::Word { default, ours } => match node {
                Node::Scalar { text, .. } => text != default && text != ours,
                _ => false,
            },
            Self::Entries => match node {
                Node::Map(entries) => !entries.is_empty(),
                Node::Seq(items) => !items.is_empty(),
                _ => false,
            },
            Self::Present => !matches!(node, Node::Null),
        }
    }
}

/// One key to look at. `*` in `key` stands for every entry of a section.
struct Check {
    key: String,
    rule: Rule,
    effect: &'static str,
    terrain: bool,
}

fn check(key: impl Into<String>, rule: Rule, effect: &'static str) -> Check {
    Check {
        key: key.into(),
        rule,
        effect,
        terrain: false,
    }
}

fn terrain(key: impl Into<String>, rule: Rule, effect: &'static str) -> Check {
    Check {
        terrain: true,
        ..check(key, rule, effect)
    }
}

/// A switch whose Paper default is also what Plank does.
fn fixed(default: bool) -> Rule {
    Rule::Switch {
        default,
        ours: default,
    }
}

/// A number whose Paper default is also what Plank does.
fn same(default: f64) -> Rule {
    Rule::Number {
        default,
        ours: default,
    }
}

const SEED: &str = "the custom seed is ignored, the vanilla one is used";
const CAPS: &str = "the vanilla mob caps are used";
const RATE: &str = "mobs spawn at the vanilla rate";

/// Spigot's `seed-<name>`, the structure set 26.4 files it under, and the vanilla value.
/// Mineshafts and strongholds have none.
const STRUCTURE_SEEDS: [(&str, &str, Option<i64>); 21] = [
    ("village", "villages", Some(10_387_312)),
    ("desert", "desert_pyramids", Some(14_357_617)),
    ("igloo", "igloos", Some(14_357_618)),
    ("jungle", "jungle_temples", Some(14_357_619)),
    ("swamp", "swamp_huts", Some(14_357_620)),
    ("monument", "ocean_monuments", Some(10_387_313)),
    ("shipwreck", "shipwrecks", Some(165_745_295)),
    ("ocean", "ocean_ruins", Some(14_357_621)),
    ("outpost", "pillager_outposts", Some(165_745_296)),
    ("endcity", "end_cities", Some(10_387_313)),
    ("nether", "nether_complexes", Some(30_084_232)),
    ("mansion", "woodland_mansions", Some(10_387_319)),
    ("fossil", "nether_fossils", Some(14_357_921)),
    ("portal", "ruined_portals", Some(34_222_645)),
    ("ancientcity", "ancient_cities", Some(20_083_232)),
    ("trailruins", "trail_ruins", Some(83_469_867)),
    ("trialchambers", "trial_chambers", Some(94_251_327)),
    ("abandonedcamp", "abandoned_camp", Some(91_231_127)),
    ("buriedtreasure", "buried_treasures", Some(10_387_320)),
    ("mineshaft", "mineshafts", None),
    ("stronghold", "strongholds", None),
];

const SLIME_SEED: i64 = 987_234_911;

/// The mob categories: the name in Paper's files, in `bukkit.yml`'s `spawn-limits` and
/// `ticks-per`, and the vanilla cap and interval.
const CATEGORIES: [(&str, &str, &str, f64, f64); 7] = [
    ("monster", "monsters", "monster-spawns", 70.0, 1.0),
    ("creature", "animals", "animal-spawns", 10.0, 400.0),
    ("water_creature", "water-animals", "water-spawns", 5.0, 1.0),
    (
        "water_ambient",
        "water-ambient",
        "water-ambient-spawns",
        20.0,
        1.0,
    ),
    (
        "underground_water_creature",
        "water-underground-creature",
        "water-underground-creature-spawns",
        5.0,
        1.0,
    ),
    ("axolotls", "axolotls", "axolotl-spawns", 5.0, 1.0),
    ("ambient", "ambient", "ambient-spawns", 15.0, 1.0),
];

fn ceiling(config: &PlankConfig) -> String {
    match config.portals.nether_ceiling_void_damage_height {
        NetherCeilingHeight::Disabled => "disabled".to_owned(),
        NetherCeilingHeight::Height(height) => height.to_string(),
    }
}

fn proxied(config: &PlankConfig) -> bool {
    config.effective_velocity_enabled() || config.effective_bungee_enabled()
}

/// `paper-global.yml`.
fn global_checks(config: &PlankConfig, ours: &EffectiveSettings) -> Vec<Check> {
    let mut checks = vec![
        check(
            "misc.enable-nether",
            Rule::Switch {
                default: true,
                ours: ours.allow_nether,
            },
            "the nether is loaded; set allow-nether in server.properties",
        ),
        check(
            "misc.enable-end",
            Rule::Switch {
                default: true,
                ours: ours.allow_end,
            },
            "the end is loaded; set [levels] allow-end in plank.toml",
        ),
        check(
            "misc.below-zero-generation-in-existing-chunks",
            fixed(true),
            "old chunks are still extended below y 0",
        ),
        check(
            "anticheat.obfuscation.items.enable-item-obfuscation",
            fixed(false),
            "item details are sent to players unchanged",
        ),
        check(
            "anticheat.moved-wrongly-threshold",
            same(0.0625),
            "movement is checked with the vanilla limit",
        ),
        check(
            "anticheat.moved-too-quickly-multiplier",
            same(10.0),
            "movement is checked with the vanilla limit",
        ),
        check(
            "packet-limiter.all-packets.interval",
            same(7.0),
            "packets are limited at Paper's default rate",
        ),
        check(
            "packet-limiter.all-packets.max-packet-rate",
            same(500.0),
            "packets are limited at Paper's default rate",
        ),
    ];
    for block in ["noteblock", "tripwire", "chorus-plant", "mushroom-block"] {
        checks.push(check(
            format!("block-updates.disable-{block}-updates"),
            fixed(false),
            "these blocks still update",
        ));
    }
    if !proxied(config) {
        checks.push(check(
            "misc.connection-throttle",
            throttle(config),
            "set [network] connection-throttle in plank.toml",
        ));
    }
    checks
}

fn throttle(config: &PlankConfig) -> Rule {
    #[allow(clippy::cast_precision_loss)]
    let ours = config.network.connection_throttle as f64;
    Rule::Number {
        default: 4000.0,
        ours,
    }
}

/// `paper-world-defaults.yml` and each `paper-world.yml`.
fn world_checks(config: &PlankConfig, ours: &EffectiveSettings) -> Vec<Check> {
    let mut checks = vec![
        check(
            "anticheat.anti-xray.enabled",
            fixed(false),
            "anti-xray is NOT active: players are sent the hidden ores",
        ),
        terrain(
            "feature-seeds.generate-random-seeds-for-all",
            fixed(false),
            "features are placed with the vanilla seeds",
        ),
        terrain("feature-seeds.features", Rule::Entries, SEED),
        terrain(
            "structure-seeds.generate-random-seeds-for-all",
            fixed(false),
            "structures are placed with the vanilla seeds",
        ),
        terrain(
            "environment.generate-flat-bedrock",
            fixed(false),
            "new chunks get the vanilla rough bedrock",
        ),
        terrain(
            "environment.fix-missing-tree-snow",
            fixed(false),
            "new chunks are generated without this fix",
        ),
        check(
            "environment.nether-ceiling-void-damage-height",
            Rule::Word {
                default: "disabled",
                ours: ceiling(config),
            },
            "set [portals] nether-ceiling-void-damage-height in plank.toml",
        ),
        check(
            "command-blocks.permissions-level",
            Rule::Number {
                default: 2.0,
                ours: f64::from(config.command_blocks.permissions_level),
            },
            "set [command-blocks] permissions-level in plank.toml",
        ),
        check(
            "chunks.view-distance",
            Rule::Unset {
                ours: f64::from(ours.view_distance),
            },
            "every world uses view-distance of server.properties",
        ),
        check(
            "chunks.simulation-distance",
            Rule::Unset {
                ours: f64::from(ours.simulation_distance),
            },
            "every world uses simulation-distance of server.properties",
        ),
    ];
    checks.extend(spawning_checks(config));
    for (_, set, vanilla) in STRUCTURE_SEEDS {
        checks.push(terrain(
            format!("structure-seeds.structure-sets.minecraft:{set}"),
            Rule::Seed(vanilla),
            SEED,
        ));
    }
    checks
}

/// The mob spawning keys of the two world files.
fn spawning_checks(config: &PlankConfig) -> Vec<Check> {
    let mut checks = vec![
        check(
            "entities.spawning.per-player-mob-spawns",
            fixed(true),
            "mob caps are counted per player",
        ),
        check(
            "entities.spawning.count-all-mobs-for-spawning",
            fixed(false),
            "only naturally spawned mobs count towards the caps",
        ),
        check(
            "entities.spawning.mob-spawn-range",
            same(8.0),
            "mobs spawn within the default range",
        ),
        check(
            "entities.spawning.monster-spawn-max-light-level",
            Rule::Unset { ours: -1.0 },
            "monsters spawn at the vanilla light level",
        ),
        check(
            "entities.spawning.all-chunks-are-slime-chunks",
            fixed(false),
            "only the vanilla slime chunks spawn slimes",
        ),
        check(
            "entities.spawning.slime-chunk-seed",
            Rule::Seed(Some(SLIME_SEED)),
            "slime chunks use the default seed",
        ),
        check(
            "entities.behavior.pillager-patrols.disable",
            fixed(false),
            "pillager patrols still spawn",
        ),
        check(
            "entities.spawning.portal-zombified-piglins.enabled",
            Rule::Switch {
                default: true,
                ours: config.portals.enable_zombie_pigmen_portal_spawns,
            },
            "set [portals] enable-zombie-pigmen-portal-spawns in plank.toml",
        ),
    ];
    for bound in ["hard", "soft"] {
        checks.push(check(
            format!("entities.spawning.despawn-ranges.*.{bound}"),
            Rule::Unset { ours: -1.0 },
            "mobs despawn at the vanilla distances",
        ));
    }
    for (name, _, _, cap, interval) in CATEGORIES {
        checks.push(check(
            format!("entities.spawning.spawn-limits.{name}"),
            same(cap),
            CAPS,
        ));
        checks.push(check(
            format!("entities.spawning.ticks-per-spawn.{name}"),
            same(interval),
            RATE,
        ));
    }
    checks
}

/// `spigot.yml`.
fn spigot_checks(config: &PlankConfig, ours: &EffectiveSettings) -> Vec<Check> {
    let mut checks = vec![
        check(
            "settings.moved-wrongly-threshold",
            same(0.0625),
            "movement is checked with the vanilla limit",
        ),
        check(
            "settings.moved-too-quickly-multiplier",
            same(10.0),
            "movement is checked with the vanilla limit",
        ),
        check(
            "world-settings.*.view-distance",
            Rule::Unset {
                ours: f64::from(ours.view_distance),
            },
            "every world uses view-distance of server.properties",
        ),
        check(
            "world-settings.*.simulation-distance",
            Rule::Unset {
                ours: f64::from(ours.simulation_distance),
            },
            "every world uses simulation-distance of server.properties",
        ),
        check(
            "world-settings.*.mob-spawn-range",
            same(8.0),
            "mobs spawn within the default range",
        ),
        check(
            "world-settings.*.enable-zombie-pigmen-portal-spawns",
            Rule::Switch {
                default: true,
                ours: config.portals.enable_zombie_pigmen_portal_spawns,
            },
            "set [portals] enable-zombie-pigmen-portal-spawns in plank.toml",
        ),
        check(
            "world-settings.*.below-zero-generation-in-existing-chunks",
            fixed(true),
            "old chunks are still extended below y 0",
        ),
        check(
            "world-settings.*.seed-slime",
            Rule::Seed(Some(SLIME_SEED)),
            "slime chunks use the default seed",
        ),
    ];
    for (name, _, vanilla) in STRUCTURE_SEEDS {
        checks.push(terrain(
            format!("world-settings.*.seed-{name}"),
            Rule::Seed(vanilla),
            SEED,
        ));
    }
    checks
}

/// `bukkit.yml`.
fn bukkit_checks(config: &PlankConfig, ours: &EffectiveSettings) -> Vec<Check> {
    let mut checks = vec![
        check(
            "settings.allow-end",
            Rule::Switch {
                default: true,
                ours: ours.allow_end,
            },
            "the end is loaded; set [levels] allow-end in plank.toml",
        ),
        terrain(
            "worlds.*.generator",
            Rule::Present,
            "plugin generators do not run, the world is generated as vanilla",
        ),
        terrain(
            "worlds.*.biome-provider",
            Rule::Present,
            "plugin biome providers do not run, biomes are vanilla",
        ),
    ];
    if !proxied(config) {
        checks.push(check(
            "settings.connection-throttle",
            throttle(config),
            "set [network] connection-throttle in plank.toml",
        ));
    }
    for (_, limit, ticks, cap, interval) in CATEGORIES {
        checks.push(check(format!("spawn-limits.{limit}"), same(cap), CAPS));
        checks.push(check(format!("ticks-per.{ticks}"), same(interval), RATE));
    }
    checks
}

/// Every value of `node` at `parts`, with the path that reaches it.
fn find<'a>(
    node: &'a Node,
    parts: &[&str],
    path: &mut Vec<&'a str>,
    found: &mut Vec<(String, &'a Node)>,
) {
    let Some((part, rest)) = parts.split_first() else {
        found.push((path.join("."), node));
        return;
    };
    let Node::Map(entries) = node else {
        return;
    };
    for (key, value) in entries {
        if *part == "*" || key == part {
            path.push(key);
            find(value, rest, path, found);
            path.pop();
        }
    }
}

struct Scan<'a> {
    server_dir: &'a Path,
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

    fn file(&mut self, path: &Path, checks: &[Check]) {
        let Some(root) = self.load(path) else {
            return;
        };
        let file = self.name(path);
        for check in checks {
            let parts: Vec<&str> = check.key.split('.').collect();
            let mut found = Vec::new();
            find(&root, &parts, &mut Vec::new(), &mut found);
            for (key, node) in found {
                if check.rule.differs(node) {
                    self.report.new_terrain_differs |= check.terrain;
                    self.report.settings.push(IgnoredSetting {
                        file: file.clone(),
                        key,
                        effect: check.effect,
                    });
                }
            }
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
        report: IgnoredReport::default(),
    };
    scan.file(
        &server_dir.join(paper::GLOBAL_FILE),
        &global_checks(config, ours),
    );
    let world = world_checks(config, ours);
    scan.file(&server_dir.join("config/paper-world-defaults.yml"), &world);
    for folder in world_folders(world_dir) {
        scan.file(&folder.join("paper-world.yml"), &world);
    }
    // 26.4 stops reading these two once paper-global.yml holds their settings.
    let merged =
        config.world.game_version == GameVersion::V26_4 && paper::merged_format(server_dir);
    if !merged {
        scan.file(
            &server_dir.join(paper::SPIGOT_FILE),
            &spigot_checks(config, ours),
        );
        scan.file(&server_dir.join("bukkit.yml"), &bukkit_checks(config, ours));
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
