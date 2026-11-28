//! Shared settings and command options.
//!
//! The CLI (`src/main.rs`) builds these values and every module consumes them, so they are
//! plain data with no behaviour beyond small helpers. Changing a field here touches every work
//! package: agree on it first.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model::ChunkCoord;

/// Docker image of the throwaway Paper containers.
pub const DEFAULT_IMAGE: &str = "itzg/minecraft-server:java25";
/// Minecraft version the containers run (`VERSION`).
pub const MINECRAFT_VERSION: &str = "26.3";
/// The dimension compared by default.
pub const OVERWORLD: &str = "minecraft:overworld";
/// The seed of the reference worlds (same as `docker/paper/compose.yml`).
pub const DEFAULT_SEED: i64 = 1_234_567_890;

/// `level-type` of the generated world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum LevelType {
    /// Superflat (`minecraft:flat`). The only type Plank generates today.
    Flat,
    /// Noise terrain (`minecraft:normal`); Plank generates it with its structures when `structures` is set (M12).
    Normal,
}

impl LevelType {
    /// The `server.properties` value (`LEVEL_TYPE` of the itzg image).
    pub const fn server_property(self) -> &'static str {
        match self {
            Self::Flat => "minecraft:flat",
            Self::Normal => "minecraft:normal",
        }
    }
}

/// What to generate: the world settings and the square of chunks to look at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldSpec {
    /// Level type.
    pub level_type: LevelType,
    /// World seed.
    pub seed: i64,
    /// `generator-settings` JSON exactly as in `server.properties` (flat layers), if any.
    pub generator_settings: Option<String>,
    /// `generate-structures`.
    pub structures: bool,
    /// Center chunk of the square.
    pub center: ChunkCoord,
    /// Radius in chunks: the square is `center ± radius` on both axes (inclusive).
    pub radius: u32,
}

impl WorldSpec {
    /// Whether `pos` lies in the square.
    pub fn contains(&self, pos: ChunkCoord) -> bool {
        let r = i64::from(self.radius);
        (i64::from(pos.x) - i64::from(self.center.x)).abs() <= r
            && (i64::from(pos.z) - i64::from(self.center.z)).abs() <= r
    }

    /// Every chunk of the square, row by row (x fastest).
    pub fn chunks(&self) -> Vec<ChunkCoord> {
        let r = i32::try_from(self.radius).unwrap_or(i32::MAX);
        let mut out = Vec::with_capacity(self.chunk_count());
        for z in self.center.z.saturating_sub(r)..=self.center.z.saturating_add(r) {
            for x in self.center.x.saturating_sub(r)..=self.center.x.saturating_add(r) {
                out.push(ChunkCoord::new(x, z));
            }
        }
        out
    }

    /// Number of chunks in the square.
    pub fn chunk_count(&self) -> usize {
        let side = usize::try_from(self.radius).unwrap_or(usize::MAX / 4) * 2 + 1;
        side * side
    }
}

/// How the Paper container pregenerates the square.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum PregenStrategy {
    /// Chunky if the plugin loads, else forceload; any chunk still missing is topped up
    /// with forceload.
    Auto,
    /// The Chunky plugin only (fails if it is unavailable).
    Chunky,
    /// RCON `forceload add` in rectangles of at most 256 chunks.
    Forceload,
}

/// Settings of a throwaway Paper container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperOptions {
    /// Docker image (`itzg/minecraft-server:<tag>`).
    pub image: String,
    /// `PAPER_BUILD`; `None` takes the latest build of [`MINECRAFT_VERSION`].
    pub paper_build: Option<String>,
    /// JVM heap (`MEMORY`), e.g. `2G`.
    pub memory: String,
    /// `view-distance` and `simulation-distance`. Plank is started with the same value when
    /// both servers run side by side.
    pub view_distance: u8,
    /// Keep the container (and its volume) instead of removing it, for debugging.
    pub keep_container: bool,
    /// How long to wait for the container to become healthy.
    pub startup_timeout: Duration,
}

impl Default for PaperOptions {
    fn default() -> Self {
        Self {
            image: DEFAULT_IMAGE.to_owned(),
            paper_build: None,
            memory: "2G".to_owned(),
            view_distance: 6,
            keep_container: false,
            startup_timeout: Duration::from_secs(600),
        }
    }
}

/// Options of the differ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffOptions {
    /// Concrete examples kept per category.
    pub max_examples: usize,
    /// Compare light (states and levels).
    pub compare_light: bool,
    /// Compare block entities.
    pub compare_block_entities: bool,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            max_examples: 20,
            compare_light: true,
            compare_block_entities: true,
        }
    }
}

/// Where Plank's side of a disk comparison comes from.
///
/// When milestone M3 (Anvil storage and pregeneration) lands, `InProcess` is expected to start
/// Plank, let it pregenerate and read its Anvil world, i.e. become an `AnvilWorld`; keep
/// callers agnostic of the variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlankSource {
    /// Generate in-process with Plank's generator (`plank-worldgen`).
    InProcess(WorldSpec),
    /// A normalized dump written by `worldlab plank-gen` (see [`crate::dump`]).
    Dump(PathBuf),
    /// An Anvil world written by Plank (after M3), read with the independent reader.
    AnvilWorld(PathBuf),
}

/// `worldlab paper-gen`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaperGenOptions {
    /// What to generate.
    pub world: WorldSpec,
    /// Container settings.
    pub paper: PaperOptions,
    /// Pregeneration strategy.
    pub pregen: PregenStrategy,
    /// Output directory: receives `world/` (the copied Paper world) and `worldlab-paper.json`.
    pub out: PathBuf,
}

/// `worldlab compare-disk`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareDiskOptions {
    /// Paper's world directory (the one holding `level.dat` and `dimensions/`).
    pub paper_world: PathBuf,
    /// Plank's side.
    pub plank: PlankSource,
    /// Dimension to compare, e.g. [`OVERWORLD`].
    pub dimension: String,
    /// Only compare chunks inside this square. `None`: the square Plank's source reports (the
    /// dump manifest's spec, see `plank_source::load`), else every chunk FULL on either side.
    pub filter: Option<WorldSpec>,
    /// Differ options.
    pub diff: DiffOptions,
}

/// A block column (block coordinates) where extra chunks are compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnPos {
    /// Block X.
    pub x: i32,
    /// Block Z.
    pub z: i32,
}

/// `worldlab compare-net`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareNetOptions {
    /// World settings; `radius` is how far around each position chunks are awaited.
    pub world: WorldSpec,
    /// Extra positions visited after spawn.
    pub positions: Vec<ColumnPos>,
    /// Paper container settings (`view_distance` is used for Plank too).
    pub paper: PaperOptions,
    /// Differ options.
    pub diff: DiffOptions,
}

/// `worldlab run`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent command-line switches"
)]
pub struct RunOptions {
    /// What to generate.
    pub world: WorldSpec,
    /// Container settings.
    pub paper: PaperOptions,
    /// Pregeneration strategy.
    pub pregen: PregenStrategy,
    /// Differ options.
    pub diff: DiffOptions,
    /// Skip the disk comparison (and `paper-gen`/`plank-gen`).
    pub skip_disk: bool,
    /// Plank's side of the disk comparison is the Anvil world the server writes.
    pub plank_anvil: bool,
    /// With `plank_anvil`: the server runs with `[light] write-trusted` (D36), so its light
    /// is saved in Starlight form and compared instead of reading as unknown.
    pub write_trusted: bool,
    /// Skip the network comparison.
    pub skip_net: bool,
    /// Extra network positions.
    pub positions: Vec<ColumnPos>,
    /// Output root (`target/worldlab/<timestamp>/` by default).
    pub out_dir: PathBuf,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(radius: u32) -> WorldSpec {
        WorldSpec {
            level_type: LevelType::Flat,
            seed: DEFAULT_SEED,
            generator_settings: None,
            structures: false,
            center: ChunkCoord::new(-1, 2),
            radius,
        }
    }

    #[test]
    fn square_contains_its_chunks() {
        let s = spec(2);
        let chunks = s.chunks();
        assert_eq!(chunks.len(), 25);
        assert_eq!(s.chunk_count(), 25);
        assert!(chunks.iter().all(|&c| s.contains(c)));
        assert!(s.contains(ChunkCoord::new(-3, 4)));
        assert!(!s.contains(ChunkCoord::new(-4, 4)));
        assert_eq!(spec(0).chunks(), vec![ChunkCoord::new(-1, 2)]);
    }
}
