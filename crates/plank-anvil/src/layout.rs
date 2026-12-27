//! Where things live in a world folder (the Paper 26.x layout, D11).
//!
//! ```text
//! <world>/level.dat, level.dat_old, session.lock, uid.dat (legacy)
//! <world>/data/<ns>/<path>.dat                                 root saved data
//! <world>/dimensions/minecraft/<dim>/region/r.<x>.<z>.mca     chunks
//! <world>/dimensions/minecraft/<dim>/data/<ns>/<path>.dat     per-dimension saved data
//! <world>/players/data/<uuid>.dat (+ .dat_old)                 player files
//! ```
//!
//! Paths are computed, never probed, except by [`WorldPaths::orphan_data`], which scans the
//! folder before a new world is created over it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use plank_ports::LevelId;
use plank_types::Identifier;

/// The saved-data folder a file belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataScope {
    /// The world's root `data/` folder (vanilla's layout for most saved data).
    Root,
    /// A level's own `data/` folder (Paper's layout for per-dimension saved data).
    Dimension(LevelId),
}

/// The overworld saved data a new world writes (R55); finding them is not orphan data, since
/// they may be left by an interrupted creation, which is then resumed.
const NEW_WORLD_FILES: [&str; 4] = [
    "minecraft:world_gen_settings",
    "minecraft:world_clocks",
    "paper:metadata",
    "paper:level_overrides",
];

/// How deep [`WorldPaths::orphan_data`] descends into nested folders.
const MAX_SCAN_DEPTH: usize = 16;

/// The paths of one world folder.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WorldPaths {
    root: PathBuf,
}

impl WorldPaths {
    /// The paths of the world in `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The world folder.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `level.dat`.
    pub fn level_dat(&self) -> PathBuf {
        self.root.join("level.dat")
    }

    /// `level.dat_old`, the previous `level.dat` kept by every save.
    pub fn level_dat_old(&self) -> PathBuf {
        self.root.join("level.dat_old")
    }

    /// `session.lock`.
    pub fn session_lock(&self) -> PathBuf {
        self.root.join("session.lock")
    }

    /// Where the older copies of a level's records go when a newer one could not be saved:
    /// `set_aside/<namespace>/<path>`, with the folders and region files of
    /// [`Self::dimension_dir`]. No server reads it.
    pub fn set_aside_dir(&self, level: LevelId) -> PathBuf {
        let level = self.dimension_dir(level);
        let below = level
            .strip_prefix(self.root.join("dimensions"))
            .unwrap_or(&level);
        self.root.join("set_aside").join(below)
    }

    /// A level's folder, vanilla's `dimensions/<namespace>/<path>` of its key:
    /// `dimensions/minecraft/overworld`, `dimensions/minecraft/the_nether` and
    /// `dimensions/minecraft/the_end`.
    ///
    /// An id that names no vanilla level maps to `dimensions/plank/level_<id>`, a folder no
    /// vanilla or Paper data lives in, so a stray id can never read or write a real level's
    /// data.
    pub fn dimension_dir(&self, level: LevelId) -> PathBuf {
        let dimensions = self.root.join("dimensions");
        match level
            .name()
            .and_then(|name| name.strip_prefix("minecraft:"))
        {
            Some(path) => dimensions.join("minecraft").join(path),
            None => dimensions.join("plank").join(format!("level_{}", level.0)),
        }
    }

    /// A level's `region` folder (chunk region files).
    pub fn region_dir(&self, level: LevelId) -> PathBuf {
        self.dimension_dir(level).join("region")
    }

    /// The file of the saved data `id` (`namespace:path`, `minecraft` when the namespace is
    /// omitted) in `scope`: `<scope>/data/<namespace>/<path>.dat`.
    ///
    /// `None` for an invalid identifier or one with an empty, `.` or `..` path segment, so no
    /// id can name a file outside the data folder (vanilla `Identifier.resolveAgainst`).
    pub fn saved_data(&self, scope: DataScope, id: &str) -> Option<PathBuf> {
        let id = Identifier::parse(id).ok()?;
        let safe = |segment: &str| !segment.is_empty() && segment != "." && segment != "..";
        if !safe(id.namespace()) || !id.path().split('/').all(safe) {
            return None;
        }
        let mut path = match scope {
            DataScope::Root => self.root.join("data"),
            DataScope::Dimension(level) => self.dimension_dir(level).join("data"),
        };
        path.push(id.namespace());
        path.push(format!("{}.dat", id.path()));
        Some(path)
    }

    /// The file of the structure template `id` (`namespace:path`, `minecraft` when the
    /// namespace is omitted) in the world's generated folder:
    /// `generated/<namespace>/structure/<path>.nbt` (the template manager's world
    /// source). `None` for an invalid identifier or one with an empty, `.` or `..` path
    /// segment, so no id can name a file outside the generated folder.
    pub fn structure_file(&self, id: &str) -> Option<PathBuf> {
        let id = Identifier::parse(id).ok()?;
        let safe = |segment: &str| !segment.is_empty() && segment != "." && segment != "..";
        if !safe(id.namespace()) || !id.path().split('/').all(safe) {
            return None;
        }
        let mut path = self.root.join("generated");
        path.push(id.namespace());
        path.push("structure");
        let mut segments = id.path().split('/');
        let last = segments.next_back()?;
        for segment in segments {
            path.push(segment);
        }
        path.push(format!("{last}.nbt"));
        Some(path)
    }

    /// The player data folder, `players/data` (`<uuid>.dat` and `<uuid>.dat_old`).
    pub fn players_dir(&self) -> PathBuf {
        self.root.join("players").join("data")
    }

    /// A player's statistics file, `players/stats/<uuid>.json` (written by Paper, only read
    /// here).
    pub fn stats_file(&self, uuid: &uuid::Uuid) -> PathBuf {
        self.root
            .join("players")
            .join("stats")
            .join(format!("{uuid}.json"))
    }

    /// A player's advancements file, `players/advancements/<uuid>.json`.
    pub fn advancements_file(&self, uuid: &uuid::Uuid) -> PathBuf {
        self.root
            .join("players")
            .join("advancements")
            .join(format!("{uuid}.json"))
    }

    /// The legacy `uid.dat` of pre-26 Paper worlds (two big-endian longs: the world UUID).
    pub fn uid_dat(&self) -> PathBuf {
        self.root.join("uid.dat")
    }

    /// Up to `limit` files that show the folder already holds a world although it has no
    /// `level.dat` (R55): creating a new world there would shadow or mix with that data.
    ///
    /// Paper does not write `level.dat` when it creates a world, so a Paper world stopped
    /// before its first save has region, player and saved-data files but no `level.dat`.
    /// Reported:
    ///
    /// * `*.mca` files in the root `region/`, `entities/` and `poi/` folders;
    /// * any file under `players/data/`;
    /// * `*.dat` files anywhere under the root `data/` folder;
    /// * `*.mca` and `*.dat` files anywhere under `dimensions/` (this covers the `region`,
    ///   `entities`, `poi` and `data` folders of every dimension, including custom dimensions
    ///   with nested paths), except the four overworld files a new world writes
    ///   (`world_gen_settings`, `world_clocks`, `paper/metadata`, `paper/level_overrides`),
    ///   which an interrupted creation may have left and which are then reused.
    ///
    /// A folder that exists but cannot be listed (for example for lack of permission) is
    /// reported itself: it may hide data, and refusing to create a world is the safe choice.
    /// Symbolic links to folders are not followed.
    pub fn orphan_data(&self, limit: usize) -> Vec<PathBuf> {
        let allowed: Vec<PathBuf> = NEW_WORLD_FILES
            .iter()
            .filter_map(|id| self.saved_data(DataScope::Dimension(LevelId::OVERWORLD), id))
            .collect();
        let mut scan = Scan {
            found: Vec::new(),
            limit,
        };
        for folder in ["region", "entities", "poi"] {
            scan.walk(&self.root.join(folder), 0, &|p| has_extension(p, "mca"));
        }
        scan.walk(&self.players_dir(), MAX_SCAN_DEPTH, &|_| true);
        scan.walk(&self.root.join("data"), MAX_SCAN_DEPTH, &|p| {
            has_extension(p, "dat")
        });
        scan.walk(&self.root.join("dimensions"), MAX_SCAN_DEPTH, &|p| {
            (has_extension(p, "mca") || has_extension(p, "dat")) && !allowed.iter().any(|a| a == p)
        });
        scan.found
    }
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension().is_some_and(|e| e == extension)
}

/// A bounded, deterministic (name-ordered) file search.
struct Scan {
    found: Vec<PathBuf>,
    limit: usize,
}

impl Scan {
    fn full(&self) -> bool {
        self.found.len() >= self.limit
    }

    /// Reports the files under `dir` that match, descending `depth` more levels.
    fn walk(&mut self, dir: &Path, depth: usize, matches: &dyn Fn(&Path) -> bool) {
        if self.full() {
            return;
        }
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if is_absent(&e) => return,
            Err(_) => {
                self.found.push(dir.to_path_buf());
                return;
            }
        };
        let mut children: Vec<(PathBuf, Option<fs::FileType>)> = entries
            .map(|entry| match entry {
                Ok(entry) => (entry.path(), entry.file_type().ok()),
                Err(_) => (dir.to_path_buf(), None),
            })
            .collect();
        children.sort_by(|a, b| a.0.cmp(&b.0));
        for (path, kind) in children {
            if self.full() {
                return;
            }
            match kind {
                Some(kind) if kind.is_dir() => {
                    if depth > 0 {
                        self.walk(&path, depth - 1, matches);
                    }
                }
                // Files and links to files are data; a link to a folder is not followed.
                Some(kind) if kind.is_symlink() && path.is_dir() => {}
                Some(_) => {
                    if matches(&path) {
                        self.found.push(path);
                    }
                }
                // An entry that cannot be inspected may hide data.
                None => self.found.push(path),
            }
        }
    }
}

/// Errors that mean "nothing there": a missing folder, or a regular file where a folder was
/// expected (which holds no world data either).
fn is_absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }

    #[test]
    fn fixed_paths() {
        let paths = WorldPaths::new("w");
        assert_eq!(paths.root(), Path::new("w"));
        assert_eq!(paths.level_dat(), Path::new("w/level.dat"));
        assert_eq!(paths.level_dat_old(), Path::new("w/level.dat_old"));
        assert_eq!(paths.session_lock(), Path::new("w/session.lock"));
        assert_eq!(paths.uid_dat(), Path::new("w/uid.dat"));
        assert_eq!(paths.players_dir(), Path::new("w/players/data"));
        assert_eq!(
            paths.dimension_dir(LevelId::OVERWORLD),
            Path::new("w/dimensions/minecraft/overworld")
        );
        assert_eq!(
            paths.region_dir(LevelId::OVERWORLD),
            Path::new("w/dimensions/minecraft/overworld/region")
        );
        assert_eq!(
            paths.dimension_dir(LevelId::NETHER),
            Path::new("w/dimensions/minecraft/the_nether")
        );
        assert_eq!(
            paths.region_dir(LevelId::END),
            Path::new("w/dimensions/minecraft/the_end/region")
        );
        assert_eq!(
            paths.saved_data(DataScope::Dimension(LevelId::END), "ender_dragon_fight"),
            Some(PathBuf::from(
                "w/dimensions/minecraft/the_end/data/minecraft/ender_dragon_fight.dat"
            ))
        );
        assert_eq!(
            paths.dimension_dir(LevelId(3)),
            Path::new("w/dimensions/plank/level_3")
        );
    }

    #[test]
    fn structure_file_paths() {
        // The template manager's world folder: `generated/<namespace>/structure/<path>.nbt`
        // under the world root.
        let paths = WorldPaths::new("w");
        assert_eq!(
            paths.structure_file("minecraft:igloo/bottom"),
            Some(PathBuf::from(
                "w/generated/minecraft/structure/igloo/bottom.nbt"
            ))
        );
        assert_eq!(
            paths.structure_file("test:build"),
            Some(PathBuf::from("w/generated/test/structure/build.nbt"))
        );
        assert_eq!(
            paths.structure_file("build"),
            Some(PathBuf::from("w/generated/minecraft/structure/build.nbt"))
        );
        for id in ["minecraft:../x", "minecraft:a/../../x", "BAD NAME", ""] {
            assert_eq!(paths.structure_file(id), None, "{id}");
        }
    }

    #[test]
    fn saved_data_paths() {
        let paths = WorldPaths::new("w");
        let overworld = DataScope::Dimension(LevelId::OVERWORLD);
        assert_eq!(
            paths.saved_data(overworld, "minecraft:world_gen_settings"),
            Some(PathBuf::from(
                "w/dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat"
            ))
        );
        assert_eq!(
            paths.saved_data(overworld, "paper:level_overrides"),
            Some(PathBuf::from(
                "w/dimensions/minecraft/overworld/data/paper/level_overrides.dat"
            ))
        );
        assert_eq!(
            paths.saved_data(DataScope::Root, "game_rules"),
            Some(PathBuf::from("w/data/minecraft/game_rules.dat"))
        );
        assert_eq!(
            paths.saved_data(DataScope::Root, "minecraft:maps/last_id"),
            Some(PathBuf::from("w/data/minecraft/maps/last_id.dat"))
        );
    }

    #[test]
    fn saved_data_rejects_ids_that_leave_the_data_folder() {
        let paths = WorldPaths::new("w");
        for id in [
            "minecraft:../level",
            "minecraft:maps/../../x",
            "..:x",
            ".:x",
            "minecraft:./x",
            "minecraft:a//b",
            "minecraft:/abs",
            "minecraft:trailing/",
            "minecraft:",
            "Upper:case",
            "minecraft:back\\slash",
            "a:b:c",
        ] {
            assert_eq!(paths.saved_data(DataScope::Root, id), None, "{id}");
        }
    }

    #[test]
    fn an_empty_or_missing_folder_has_no_orphan_data() {
        let dir = tempfile::tempdir().unwrap();
        let paths = WorldPaths::new(dir.path());
        assert!(paths.orphan_data(10).is_empty());
        assert!(
            WorldPaths::new(dir.path().join("missing"))
                .orphan_data(10)
                .is_empty()
        );
    }

    #[test]
    fn orphan_data_cases() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths = WorldPaths::new(root);
        let overworld = DataScope::Dimension(LevelId::OVERWORLD);

        // What an interrupted Plank creation leaves is not orphan data, nor are unrelated
        // files.
        for id in NEW_WORLD_FILES {
            touch(&paths.saved_data(overworld, id).unwrap());
        }
        touch(&root.join("server.properties"));
        touch(&root.join("session.lock"));
        touch(&root.join("players/advancements/x.json"));
        touch(&root.join("region/readme.txt"));
        touch(&root.join("dimensions/minecraft/overworld/paper-world.yml"));
        touch(&root.join("data/minecraft/raids.dat_old"));
        assert_eq!(paths.orphan_data(10), Vec::<PathBuf>::new());

        let cases = [
            root.join("players/data/x.dat"),
            root.join("data/minecraft/game_rules.dat"),
            root.join("region/r.0.0.mca"),
            root.join("entities/r.0.0.mca"),
            root.join("poi/r.0.0.mca"),
            root.join("dimensions/minecraft/overworld/region/r.0.0.mca"),
            root.join("dimensions/minecraft/the_nether/entities/r.-1.0.mca"),
            root.join("dimensions/minecraft/overworld/data/minecraft/weather.dat"),
            root.join("dimensions/minecraft/the_end/data/minecraft/ender_dragon_fight.dat"),
            root.join("dimensions/custom/nested/path/region/r.0.0.mca"),
        ];
        for case in &cases {
            touch(case);
            assert_eq!(
                paths.orphan_data(10),
                vec![case.clone()],
                "{}",
                case.display()
            );
            fs::remove_file(case).unwrap();
        }

        // The limit bounds the scan; the order is deterministic.
        for case in &cases {
            touch(case);
        }
        assert_eq!(paths.orphan_data(3).len(), 3);
        assert_eq!(paths.orphan_data(100).len(), cases.len());
        assert_eq!(paths.orphan_data(100), paths.orphan_data(100));
        assert!(paths.orphan_data(0).is_empty());
    }

    #[test]
    fn a_file_where_a_folder_is_expected_is_not_data() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("region"));
        touch(&dir.path().join("players/data"));
        assert!(WorldPaths::new(dir.path()).orphan_data(10).is_empty());
    }
}
