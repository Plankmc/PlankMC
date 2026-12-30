//! # plank-server
//!
//! **Layer:** composition root. The only crate that knows every other crate.
//!
//! [`launch`] (or [`launch_cancellable`]) opens the world from a [`LaunchConfig`], builds the
//! application core, the generator, the Anvil storage and the network adapter, starts the
//! game thread and the async runtime, and returns a [`RunningServer`] handle. The `plank`
//! binary and in-process integration tests both use it.
//!
//! Startup order (§5, R80, G10):
//!
//! 1. [`open_world`] locks the world folder and reads (or creates) the level. Every reason to
//!    refuse a world is reported here, before anything binds.
//! 2. The overworld generator is chosen from the stored settings; worlds Plank cannot
//!    generate get an [`EmptyGenerator`] whose chunks are never saved. Generators return
//!    unlit chunks: the game's light engine lights every chunk it loads (M8 D34).
//! 3. The storage engine starts, reporting to the game loop's inbox.
//! 4. A world created by this start is pregenerated around the spawn (cancellable), under
//!    the `[light]` settings of `plank.toml` (lit and trusted with `write-trusted`, the
//!    default; unlit with it off).
//! 5. The admin lists (`ops.json`, `whitelist.json`, `banned-players.json`,
//!    `banned-ips.json`) are loaded from the server folder.
//! 6. The game loop, the network and the game thread start; `Done` is logged; then the remote
//!    console (RCON) starts when `enable-rcon` is on, as in vanilla.
//!
//! Steps 1-4 run on one dedicated thread with an 8 MiB stack: decoding and
//! cloning untrusted NBT can recurse deeply, and the platform default stack (1 MiB on
//! Windows) is too small for that.

#![forbid(unsafe_code)]

pub mod console;
pub mod eula;
pub mod logging;
mod ring_file;
pub mod start_questions;
pub mod version_from_world;
pub mod world_copy;

use std::any::Any;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use plank_anvil::level::{
    parse_flat_settings_json, parse_world_gen_settings, world_gen_settings_for_preset,
};
use plank_anvil::{AnvilOptions, NewWorldOptions, RegionCompression, WorldPreset, open_world};
use plank_app::admin::AdminSetup;
use plank_app::pregen::{PregenOutcome, PregenRequest, pregenerate_with_light};
use plank_app::{
    AppPorts, GameInbox, LightSettings, Server, ServerSettings, StorageTuning, WorldSetup,
};
use plank_auth::{
    AuthClient, AuthSettings, BungeeSettings, ProxyForwarder, ProxySettings, ServicesKeys,
    UserCacheFile, VelocitySettings,
};
use plank_config::{
    EffectiveSettings, NamedContainer, PlankConfig, PropertiesWriter, ServerProperties,
    WorldContainer, WorldContainers, ignored_settings, world_containers,
};
use plank_data::dimension::{DimensionType, dimension_type};
use plank_net::{
    DEFAULT_LOGIN_TIMEOUT, NetPorts, NetServer, NetSettings, RconServer, RconSettings,
};
use plank_ports::{
    AdminListStore, AdminLists, Authenticator, ChunkGenerator, IoCompletionSink, LevelId,
    LevelSave, NullAdminListStore, NullServerPropertiesStore, ProfileKeyAuthority, ProfileLookup,
    ProfileResolver, ProxyForwarding, RconGateway, ServerPropertiesStore, SpawnPoint,
    StoredBiomeSource, StoredGenerator, UserCache, WorldInfo, WorldStorage,
};
use plank_types::{BlockPos, ChunkPos, GameMode, TextComponent, log_line, log_text};
use plank_userfiles::UserFiles;
use plank_worldgen::biome::BiomeSource;
use plank_worldgen::debug::DebugGenerator;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator, terrain_cache_for_radius};
use plank_worldgen::spawn::{NOISE_SPAWN_HEIGHT, initial_spawn, noise_spawn_origin};
use plank_worldgen::structure::ring_cache::RingStore;
use plank_worldgen::structure::rings::{PrefetchedRings, prefetch_rings};
use plank_worldgen::{EmptyGenerator, FlatGenerator, FlatSettingsError, plains_biome_id};
use tracing::{error, info, warn};

use crate::ring_file::RingFile;
use crate::start_questions::MissingWorld;

/// Everything needed to start a server.
#[derive(Debug, Clone)]
pub struct LaunchConfig {
    /// Application settings. `seed`, `game_mode`, `difficulty` and `hardcore` are the values a
    /// world created by this start gets; an existing world keeps its stored values.
    pub settings: ServerSettings,
    /// Network settings.
    pub net: NetSettings,
    /// `plank.toml`: proxy forwarding, authentication discovery and `[light]` (which
    /// [`launch`] applies over `settings.light`).
    pub plank: PlankConfig,
    /// Where the world lives and how it is stored.
    pub world: WorldConfig,
    /// The server folder: the working directory of a Paper start. It holds
    /// `server.properties`, `eula.txt`, `logs/` and, unless a world container is given,
    /// `usercache.json`; `level-name` is relative to it (or to the world container).
    pub server_dir: PathBuf,
    /// The world container (`--world-dir`, `--universe`, `--world-container` or `-W` on
    /// Paper; `--universe` in vanilla): the folder `level-name` is relative to, when it is
    /// not the server folder. Both servers keep `usercache.json` there when it is given.
    pub world_container: Option<PathBuf>,
    /// `--world`, `--level-name` or `-w` was given: the level name is not the one
    /// `server.properties` stores, so every start names the same original world and a copy
    /// made for it must be selected by argument on the next start.
    pub level_name_from_cli: bool,
    /// The server folder holding `ops.json`, `whitelist.json`, `banned-players.json` and
    /// `banned-ips.json`; `None` keeps the admin lists in memory only (empty at start, never
    /// written).
    pub admin_dir: Option<PathBuf>,
    /// The lists this start goes on without although their file cannot be read, as the
    /// operator confirmed; empty otherwise. Their files are never written.
    pub lists_left_out: Vec<plank_ports::AdminListKind>,
    /// The remote console (`enable-rcon`); `None` when it is off.
    pub rcon: Option<RconSettings>,
    /// Where the official server jar is cached (`cache/` in the server folder when `None`).
    /// Tests point every server at one shared folder so the jar is downloaded once per host.
    pub mojang_cache: Option<PathBuf>,
}

/// The world part of a [`LaunchConfig`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldConfig {
    /// The world folder (vanilla: `level-name` relative to the server folder).
    pub dir: PathBuf,
    /// `level-name`, written as `LevelName` and used in log lines.
    pub level_name: String,
    /// `level-type` as configured. Only read when a world is created: it is resolved like
    /// vanilla ([`parse_level_type`]) to a world preset (`normal`, `flat`, `flat_all_dimensions`,
    /// `amplified`, `large_biomes`, `single_biome_surface` or `debug_all_block_states`), and an
    /// unknown value creates a `normal` world with a warning (R55).
    pub level_type: String,
    /// `generator-settings` as configured (the JSON text). Only read when a world is created
    /// and `level-type` resolves to the `flat` preset: its flat settings are stored in the
    /// new world, and a value the flat codec cannot read keeps the preset's classic
    /// settings (logged). An existing world, `flat_all_dimensions` and the noise presets
    /// ignore it.
    pub generator_settings: String,
    /// `generate-structures` as configured. Only read when a world is created (any preset): the
    /// world stores it as `generate_structures`, and the stored flag decides from then on.
    pub generate_structures: bool,
    /// `region-file-compression`: the compression of written chunk records.
    pub compression: RegionCompression,
    /// Chunk IO worker threads.
    pub io_threads: usize,
    /// The pregeneration radius in chunks for a world created by this start
    /// (`plank-pregen-radius`, default [`DEFAULT_PREGEN_RADIUS`], off); 0 disables it.
    pub pregen_radius: u32,
    /// Threads generating chunks during pregeneration.
    pub pregen_threads: usize,
    /// `allow-nether` (default on): whether the nether level is loaded. Off, as on Paper, the
    /// nether is neither loaded, ticked, listed at login nor saved, even when the world stores
    /// it; nether portals do nothing and commands naming it fail as for an unknown dimension.
    pub allow_nether: bool,
    /// `[levels] allow-end` of `plank.toml` (default on; Bukkit's `settings.allow-end`): the
    /// same switch for the end. [`launch`] also turns it off when `plank.levels.allow_end` is
    /// off, so a configuration built in code obeys either.
    pub allow_end: bool,
}

/// The default `plank-pregen-radius`: 0, no pregeneration. Vanilla 26.3 and Paper prepare no
/// spawn chunks (the `spawnChunkRadius` game rule is gone): a new world only runs the spawn
/// search and reloads persistent chunk tickets before `Done`, and every other chunk is
/// generated on demand. Pregeneration (D18) is an explicit opt-in.
pub const DEFAULT_PREGEN_RADIUS: u32 = 0;

impl WorldConfig {
    /// The defaults for a world in `dir`: vanilla's `level-name` (`world`) and `level-type`
    /// (`minecraft:normal`), deflate, [`default_io_threads`] chunk workers and
    /// [`default_pregen_threads`] pregeneration threads with the default radius.
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            level_name: "world".to_owned(),
            level_type: "minecraft:normal".to_owned(),
            generator_settings: String::new(),
            generate_structures: true,
            compression: RegionCompression::default(),
            io_threads: default_io_threads(),
            pregen_radius: DEFAULT_PREGEN_RADIUS,
            pregen_threads: default_pregen_threads(),
            allow_nether: true,
            allow_end: true,
        }
    }
}

/// `clamp(cpus / 2, 1, 4)` chunk IO workers: region files are mostly cache-bound, and more
/// workers than that only add open file handles (§3.3).
pub fn default_io_threads() -> usize {
    (available_cpus() / 2).clamp(1, 4)
}

/// `cpus - 1` pregeneration threads (at least one): generation is CPU-bound, and one core is
/// left to the storage workers that compress and write the chunks (R81).
pub fn default_pregen_threads() -> usize {
    available_cpus().saturating_sub(1).max(1)
}

fn available_cpus() -> usize {
    std::thread::available_parallelism().map_or(1, NonZeroUsize::get)
}

impl LaunchConfig {
    /// Maps vanilla `server.properties` and the defaults of `plank.toml` onto Plank's
    /// settings. Kept for callers that have no `plank.toml` (tests and tooling); production
    /// uses [`LaunchConfig::load`] or [`LaunchConfig::from_parts`].
    pub fn from_properties(
        props: &ServerProperties,
        icon: Option<&[u8]>,
        server_dir: &Path,
    ) -> Result<Self> {
        Self::from_parts(props, icon, server_dir, PlankConfig::default())
    }

    /// Maps vanilla `server.properties` and `plank.toml` onto Plank's settings. `icon` is the
    /// PNG bytes of `server-icon.png`, if present; `server_dir` is the folder the world folder
    /// (`level-name`) is relative to.
    ///
    /// Fails when `server-ip` is neither empty, an IP literal nor a resolvable host name:
    /// vanilla resolves the value with a host-name lookup and refuses to start when it cannot
    /// be resolved, instead of listening on every interface.
    pub fn from_parts(
        props: &ServerProperties,
        icon: Option<&[u8]>,
        server_dir: &Path,
        plank: PlankConfig,
    ) -> Result<Self> {
        let seed = props.seed(|| {
            // A random seed: 64 bits of a v4 UUID are as good as any other source here.
            let bytes = uuid::Uuid::new_v4().into_bytes();
            let mut first = [0u8; 8];
            first.copy_from_slice(&bytes[..8]);
            i64::from_le_bytes(first)
        });
        let ip = resolve_bind_ip(&props.server_ip)
            .with_context(|| format!("resolving server-ip `{}`", props.server_ip))?;
        // `rcon.ip` already falls back to `server-ip` when absent; an empty value is all
        // interfaces, as in the official listener. An unresolvable RCON address only disables
        // RCON (vanilla warns and continues), handled where the listener is built below.
        let settings = ServerSettings {
            motd: TextComponent::from_legacy_section(&props.motd),
            max_players: props.max_players,
            online_mode: props.online_mode,
            proxy_online_mode: plank.proxy_online_mode(props.online_mode),
            enforce_secure_profile: props.enforce_secure_profile,
            view_distance: props.view_distance.clamp(2, 32),
            simulation_distance: props.simulation_distance.clamp(2, 32),
            game_mode: props.game_mode,
            force_gamemode: props.force_gamemode,
            difficulty: props.difficulty,
            hardcore: props.hardcore,
            seed,
            favicon: icon.map(|png| {
                format!(
                    "data:image/png;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(png)
                )
            }),
            brand: "Plank".to_owned(),
            storage: StorageTuning::default(),
            allow_flight: props.allow_flight,
            white_list: props.white_list,
            enforce_whitelist: props.enforce_whitelist,
            op_permission_level: props.op_permission_level,
            function_permission_level: props.function_permission_level,
            broadcast_console_to_ops: props.broadcast_console_to_ops,
            broadcast_rcon_to_ops: props.broadcast_rcon_to_ops,
            command_spam_threshold_seconds: props.command_spam_threshold_seconds,
            chat_spam_threshold_seconds: props.chat_spam_threshold_seconds,
            spawn_protection: props.spawn_protection,
            player_idle_timeout: props.player_idle_timeout,
            max_chained_neighbor_updates: props.max_chained_neighbor_updates,
            light: light_settings(&plank),
            max_block_ticks: tick_cap(plank.ticks.max_block_ticks),
            max_fluid_ticks: tick_cap(plank.ticks.max_fluid_ticks),
            command_block_permissions_level: command_block_level(
                plank.command_blocks.permissions_level,
            ),
            game_version: plank.world.game_version,
            status_contact_details: contact_details(props),
            hide_online_players: props.hide_online_players,
            max_world_size: props.max_world_size,
            log_ips: props.log_ips,
            max_tick_time_ms: props.max_tick_time,
            pause_when_empty_seconds: props.pause_when_empty_seconds,
            entity_broadcast_range_percentage: u32::try_from(
                props.entity_broadcast_range_percentage,
            )
            .unwrap_or(100),
            bug_report_link: validated_bug_link(&props.bug_report_link),
            resource_pack: server_resource_pack(props),
            portal_search_radius: radius(plank.portals.portal_search_radius),
            portal_create_radius: radius(plank.portals.portal_create_radius),
            portal_search_vanilla_dimension_scaling: plank
                .portals
                .portal_search_vanilla_dimension_scaling,
            nether_ceiling_void_damage_height: ceiling_height(&plank),
            enable_zombie_pigmen_portal_spawns: plank.portals.enable_zombie_pigmen_portal_spawns,
            nerf_pigmen_from_nether_portals: plank.portals.nerf_pigmen_from_nether_portals,
            disable_end_credits: plank.portals.disable_end_credits,
            unsupported: plank.unsupported,
            // Of the Spigot and Paper files only the proxy settings are read; see
            // `PlankConfig` and `report_ignored_settings`.
            ..ServerSettings::default()
        };
        let net = net_settings(props, ip, &plank);
        let rcon = rcon_settings(props);
        let world = WorldConfig {
            level_name: props.level_name.clone(),
            level_type: props.level_type.clone(),
            generator_settings: props.generator_settings.clone(),
            generate_structures: props.generate_structures,
            // An invalid value warns and falls back to deflate, as in vanilla (R6).
            compression: RegionCompression::from_property_or_default(
                &props.region_file_compression,
            ),
            pregen_radius: props.pregen_radius.unwrap_or(DEFAULT_PREGEN_RADIUS),
            allow_nether: props.allow_nether,
            allow_end: plank.levels.allow_end,
            ..WorldConfig::new(server_dir.join(&props.level_name))
        };
        Ok(Self {
            settings,
            net,
            plank,
            world,
            server_dir: server_dir.to_path_buf(),
            world_container: None,
            level_name_from_cli: false,
            admin_dir: Some(server_dir.to_path_buf()),
            lists_left_out: Vec::new(),
            rcon,
            mojang_cache: None,
        })
    }

    /// Applies Paper's launcher overrides: `container` replaces the folder `level-name` is
    /// relative to (`--world-dir`, `--universe`, `--world-container`, `-W`) and `level_name`
    /// the name itself (`--world`, `--level-name`, `-w`). The world folder and the status
    /// icon follow both.
    pub fn set_world_location(&mut self, container: Option<PathBuf>, level_name: Option<String>) {
        if container.is_some() {
            self.world_container = container;
        }
        if let Some(name) = level_name {
            self.world.level_name = name;
            self.level_name_from_cli = true;
        }
        let base = self
            .world_container
            .clone()
            .unwrap_or_else(|| self.server_dir.clone());
        self.set_world_dir(base.join(&self.world.level_name));
    }

    /// The world folder, and the status icon that may come from it.
    fn set_world_dir(&mut self, dir: PathBuf) {
        self.world.dir = dir;
        self.settings.favicon = load_status_icon(&self.server_dir, &self.world.dir).map(|png| {
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(png)
            )
        });
    }

    /// Follows the world container the Paper files name (`settings.world-container` of
    /// `bukkit.yml`; from 26.4 `misc.world-container` of `paper-global.yml`), as Paper does
    /// when the command line names none: `level-name` is then relative to it, while
    /// `usercache.json` and the other server files stay in the server folder.
    ///
    /// Call it after [`LaunchConfig::set_world_location`]; [`launch`] calls it too. A world
    /// folder that was already placed elsewhere is left alone.
    ///
    /// Fails, without creating anything, when the named folder is not there, or when it holds
    /// no world of the level name while another folder this server folder names does (the
    /// server folder itself, or what the file that does not count says): a new world would
    /// look like a lost one. Both failures are a [`MissingWorld`], which
    /// [`LaunchConfig::start_new_world`] may overrule.
    pub fn follow_world_container(&mut self) -> Result<()> {
        let in_server_dir = self.server_dir.join(&self.world.level_name);
        if self.world_container.is_some() || self.world.dir != in_server_dir {
            return Ok(());
        }
        let version = self.plank.world.game_version;
        let found = world_containers(&self.server_dir, version)?;
        let (container, why) = match &found.counting {
            WorldContainer::Unset => (
                self.server_dir.clone(),
                format!(
                    "the server folder, as {} in {} names no other",
                    found.key, found.file
                ),
            ),
            WorldContainer::Unknown { file, problem } => {
                anyhow::ensure!(
                    holds_world(&in_server_dir),
                    "stopping the server: {} cannot be read ({problem}), and there is no world \
                     \"{}\" in {}. The file may name the folder of the worlds: give the server \
                     read access to it. No world was created",
                    shown(&self.server_dir.join(file)),
                    log_text(&self.world.level_name),
                    shown(&self.server_dir)
                );
                return Ok(());
            }
            WorldContainer::Named(named) => {
                let container = self.server_dir.join(&named.value);
                self.check_container(&found, &container, named)?;
                let why = format!("{} in {} names it", named.key, named.file);
                (container, why)
            }
        };
        let dir = container.join(&self.world.level_name);
        if !holds_world(&dir) {
            self.refuse_a_world_elsewhere(&found, &container, &why)?;
        }
        // The server folder, perhaps under another spelling.
        if std::fs::canonicalize(&container).is_ok_and(|real| {
            std::fs::canonicalize(&self.server_dir).is_ok_and(|server| server == real)
        }) {
            return Ok(());
        }
        if let WorldContainer::Named(named) = &found.counting {
            info!(
                "The world \"{}\" is in {}: {} in {}",
                log_text(&self.world.level_name),
                shown(&container),
                named.key,
                named.file
            );
            self.set_world_dir(dir);
        }
        Ok(())
    }

    /// Stops a start whose chosen `container` holds no world of the level name while another
    /// folder of this server does.
    fn refuse_a_world_elsewhere(
        &self,
        found: &WorldContainers,
        container: &Path,
        why: &str,
    ) -> Result<()> {
        let Some(seen) = self.world_seen_elsewhere(found, container) else {
            return Ok(());
        };
        refuse_a_used_folder(&container.join(&self.world.level_name), Some(&seen.world))?;
        let name = log_text(&self.world.level_name);
        let version =
            if seen.of_26_4 && self.plank.world.game_version != plank_data::GameVersion::V26_4 {
                ", or start with --game-version 26.4 if Paper 26.4 converted this folder"
            } else {
                ""
            };
        let problem = format!(
            "there is no world \"{name}\" in {first} ({why}), but there is one at {} ({}). Give \
             {} with --world-dir, or set {} in {} to it{version}; or move the world to the first \
             folder. To start a new world in {first}, give that folder with --world-dir, or start \
             with --missing-world create",
            shown(&seen.world),
            seen.says,
            shown(&seen.folder),
            found.key,
            found.file,
            first = shown(container)
        );
        Err(anyhow::Error::new(MissingWorld {
            container: container.to_path_buf(),
            problem,
        }))
    }

    /// A world of the level name in another folder of this server than `container`: the
    /// server folder, or what the file that does not count names.
    fn world_seen_elsewhere(&self, found: &WorldContainers, container: &Path) -> Option<SeenWorld> {
        let server = (
            self.server_dir.clone(),
            "the server folder".to_owned(),
            false,
        );
        let other = found.other.as_ref().map(|other| {
            (
                self.server_dir.join(&other.value),
                format!("{} in {}, which does not count here", other.key, other.file),
                other.file == "config/paper-global.yml",
            )
        });
        let chosen = container.join(&self.world.level_name);
        std::iter::once(server)
            .chain(other)
            .find_map(|(folder, says, of_26_4)| {
                let world = folder.join(&self.world.level_name);
                // Only a world that is really there: an error of the system at a place this
                // start does not use must not stop it.
                (world != chosen && sees_world(&world)).then_some(SeenWorld {
                    folder,
                    world,
                    says,
                    of_26_4,
                })
            })
    }

    /// Refuses a named world container that is not a folder. Paper creates a missing one;
    /// here it is a [`MissingWorld`], unless the system refuses the folder.
    fn check_container(
        &self,
        found: &WorldContainers,
        container: &Path,
        named: &NamedContainer,
    ) -> Result<()> {
        let says = format!(
            "{} in {} names \"{}\" ({})",
            named.key,
            named.file,
            log_line(&named.value),
            shown(container)
        );
        match std::fs::metadata(container) {
            Ok(there) => anyhow::ensure!(
                there.is_dir(),
                "stopping the server: {says}, which is not a folder. Correct the value or remove \
                 the key, or give the folder with --world-dir. No world was created"
            ),
            Err(error) => {
                let mut problem = format!(
                    "{says}, which cannot be opened ({error}). Create the folder, correct the \
                     value or remove the key, or give the folder with --world-dir"
                );
                // A link to nothing stands for a folder on a disk that is not there, and an
                // absolute level name may hold its world outside the folder.
                let missing = error.kind() == std::io::ErrorKind::NotFound
                    && std::fs::symlink_metadata(container).is_err()
                    && !holds_world(&container.join(&self.world.level_name));
                if !missing {
                    anyhow::bail!("stopping the server: {problem}. No world was created");
                }
                let seen = self.world_seen_elsewhere(found, container);
                refuse_a_used_folder(
                    &container.join(&self.world.level_name),
                    seen.as_ref().map(|seen| seen.world.as_path()),
                )?;
                if let Some(seen) = &seen {
                    let _ = write!(problem, ". There is a world at {}", shown(&seen.world));
                }
                let _ = write!(
                    problem,
                    ". To start a new world in {}, start with --missing-world create",
                    shown(container)
                );
                return Err(anyhow::Error::new(MissingWorld {
                    container: container.to_path_buf(),
                    problem,
                }));
            }
        }
        Ok(())
    }

    /// Makes the folder of a [`MissingWorld`] and places the new world in it. What is
    /// elsewhere is not touched.
    ///
    /// # Errors
    ///
    /// The folder cannot be made.
    pub fn start_new_world(&mut self, missing: &MissingWorld) -> Result<()> {
        let container = &missing.container;
        // Looked at again: the answer may have taken a while.
        refuse_a_used_folder(&container.join(&self.world.level_name), None)?;
        std::fs::create_dir_all(container).with_context(|| {
            format!(
                "stopping the server: {} cannot be created. No world was created",
                shown(container)
            )
        })?;
        info!(
            "The new world \"{}\" will be made in {}; once it is there, the next starts open it \
             without asking",
            log_text(&self.world.level_name),
            shown(container)
        );
        if std::fs::canonicalize(container).is_ok_and(|real| {
            std::fs::canonicalize(&self.server_dir).is_ok_and(|server| server == real)
        }) {
            // Chosen as the command line would choose it, so that the launch does not
            // refuse it again.
            self.world_container = Some(self.server_dir.clone());
            self.set_world_dir(self.server_dir.join(&self.world.level_name));
        } else {
            self.set_world_dir(container.join(&self.world.level_name));
        }
        Ok(())
    }

    /// Loads `server.properties` (creating it with defaults), `server-icon.png`, `plank.toml`
    /// (missing = defaults) and the proxy settings of the Paper files from `dir`.
    pub fn load(dir: &Path) -> Result<Self> {
        Self::load_for(dir, None)
    }

    /// [`LaunchConfig::load`] for a start that names its release, which wins over
    /// `[world] game-version` of `plank.toml`.
    pub fn load_for(dir: &Path, game_version: Option<plank_data::GameVersion>) -> Result<Self> {
        Self::load_with_env(dir, game_version, |key| std::env::var(key).ok())
    }

    /// [`LaunchConfig::load`] with an injected environment lookup, so tests never depend on
    /// (or mutate) the process environment.
    fn load_with_env(
        dir: &Path,
        game_version: Option<plank_data::GameVersion>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self> {
        let props = ServerProperties::load_or_create(&dir.join("server.properties"))?;
        let icon = load_status_icon(dir, &dir.join(&props.level_name));
        let plank = PlankConfig::load_for(dir, game_version, env)?;
        Self::from_parts(&props, icon.as_deref(), dir, plank)
    }
}

/// Resolves a `server-ip`/`rcon.ip` value to the address to bind, as vanilla's host-name
/// lookup does: empty is every interface, an IP literal is itself, and any other text is a
/// host name resolved through the system resolver. Java's `InetAddress.getByName` prefers
/// IPv4 addresses by default (`java.net.preferIPv6Addresses` is false), so when the name has
/// both families the first IPv4 address wins, whatever order the resolver returns. An
/// unresolvable name is an error; the caller decides whether that refuses the start
/// (`server-ip`) or only disables RCON (`rcon.ip`).
fn resolve_bind_ip(text: &str) -> Result<IpAddr> {
    use std::net::ToSocketAddrs;
    resolve_bind_ip_with(text, |host, port| (host, port).to_socket_addrs())
}

/// [`resolve_bind_ip`] with an injected resolver, so tests never depend on DNS.
fn resolve_bind_ip_with(
    text: &str,
    resolve: impl FnOnce(&str, u16) -> std::io::Result<std::vec::IntoIter<SocketAddr>>,
) -> Result<IpAddr> {
    if text.is_empty() {
        return Ok(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    }
    if let Ok(ip) = text.parse() {
        return Ok(ip);
    }
    match resolve(text, 0) {
        Ok(addrs) => {
            let addrs: Vec<SocketAddr> = addrs.collect();
            // Java's InetAddress.getByName prefers IPv4 by default
            // (`java.net.preferIPv6Addresses=false`): a name with both families binds IPv4.
            addrs
                .iter()
                .find(|addr| addr.is_ipv4())
                .or_else(|| addrs.first())
                .map(SocketAddr::ip)
                .ok_or_else(|| anyhow!("host `{text}` resolved to no addresses"))
        }
        Err(error) => Err(error).with_context(|| format!("host `{text}` cannot be resolved")),
    }
}

/// The configured server resource pack as the application setting.
fn server_resource_pack(props: &ServerProperties) -> Option<plank_app::ServerResourcePack> {
    props
        .resource_pack
        .as_ref()
        .map(|pack| plank_app::ServerResourcePack {
            id: pack.id,
            url: pack.url.clone(),
            hash: pack.hash.clone(),
            required: pack.required,
            prompt: pack.prompt.clone(),
        })
}

/// The RCON listener settings: RCON listens on `rcon.ip` (which is `server-ip` when that
/// key is absent) and refuses port 0; an empty RCON password is refused when the listener
/// starts. An unresolvable address warns and disables RCON only.
fn rcon_settings(props: &ServerProperties) -> Option<RconSettings> {
    match (props.enable_rcon, props.rcon_port) {
        (false, _) => None,
        (true, 0) => {
            warn!("Invalid rcon port 0 found in server.properties, rcon disabled!");
            None
        }
        (true, port) => match resolve_bind_ip(&props.rcon_ip) {
            Ok(rcon_ip) => Some(RconSettings {
                bind: SocketAddr::new(rcon_ip, port),
                password: props.rcon_password.clone(),
            }),
            Err(error) => {
                // Vanilla resolves the RCON address inside its listener's try block: a
                // failure warns and disables RCON, and the server still starts.
                let shown = if props.rcon_ip.is_empty() {
                    "0.0.0.0"
                } else {
                    props.rcon_ip.as_str()
                };
                warn!("Unable to initialise RCON on {shown}:{port}: {error}");
                None
            }
        },
    }
}

/// Validates `bug-report-link` as vanilla's link factory does: the value must parse as a
/// URI whose scheme is `http` or `https`. Anything else warns and offers no link.
fn validated_bug_link(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let scheme_ok = raw.split_once(':').is_some_and(|(scheme, rest)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            && !rest.is_empty()
            && rest.chars().all(|c| !c.is_control() && c != ' ')
    });
    if scheme_ok {
        Some(raw.to_owned())
    } else {
        warn!("Failed to parse bug link {raw}");
        None
    }
}

/// Loads the status icon like vanilla's `MinecraftServer.loadStatusIcon`: `server-icon.png`
/// in the server folder when it is a regular file, else the world's `icon.png`. Only a 64×64
/// PNG is used; any other file logs an error and leaves the status without an icon (a bad
/// `server-icon.png` does not fall back to the world icon).
fn load_status_icon(server_dir: &Path, world_dir: &Path) -> Option<Vec<u8>> {
    let server_icon = server_dir.join("server-icon.png");
    let world_icon = world_dir.join("icon.png");
    let path = if server_icon.is_file() {
        server_icon
    } else if world_icon.is_file() {
        world_icon
    } else {
        return None;
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            error!("Couldn't load server icon: {error}");
            return None;
        }
    };
    match png_info(&bytes) {
        Ok((64, 64)) => Some(bytes),
        Ok((width, height)) => {
            error!(
                "Couldn't load server icon: Invalid world icon size [{width}, {height}], \
                 but expected [64, 64]"
            );
            None
        }
        Err(reason) => {
            error!("Couldn't load server icon: {reason}");
            None
        }
    }
}

/// The dimensions of a PNG, validated like `PngInfo.fromStream` (both versions and Paper):
/// the 8-byte signature, an IHDR chunk of exactly 13 bytes with the IHDR type, a bit depth
/// and colour type from the allowed sets, and the 16-bit buffer bound.
fn png_info(bytes: &[u8]) -> Result<(i32, i32), String> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let at = |offset: usize, length: usize| -> Result<&[u8], String> {
        bytes
            .get(offset..offset + length)
            .ok_or_else(|| "PNG header is truncated".to_owned())
    };
    let be_i32 = |offset: usize| -> Result<i32, String> {
        let field = at(offset, 4)?;
        Ok(i32::from_be_bytes([field[0], field[1], field[2], field[3]]))
    };
    if at(0, 8)? != SIGNATURE.as_slice() {
        return Err("bad PNG signature".to_owned());
    }
    let ihdr_length = be_i32(8)?;
    if ihdr_length != 13 {
        return Err(format!("bad length for IHDR chunk: {ihdr_length}"));
    }
    if at(12, 4)? != b"IHDR".as_slice() {
        return Err("bad type for IHDR chunk".to_owned());
    }
    let width = be_i32(16)?;
    let height = be_i32(20)?;
    let bit_depth = at(24, 1)?[0];
    if !matches!(bit_depth, 1 | 2 | 4 | 8 | 16) {
        return Err(format!("invalid bit depth: {bit_depth}"));
    }
    let color_type = at(25, 1)?[0];
    if !matches!(color_type, 0 | 2 | 3 | 4 | 6) {
        return Err(format!("invalid color type: {color_type}"));
    }
    if bit_depth == 16 {
        let estimate = 4i64 * i64::from(width) * i64::from(height) * 2;
        // Java compares the long estimate with its int cast: a value outside the int range
        // never equals its cast, so failing the conversion is the same check.
        if i32::try_from(estimate).is_err() {
            return Err(format!(
                "bounds check failed, {width}x{height}@{bit_depth}, type: {color_type}"
            ));
        }
    }
    Ok((width, height))
}

/// Whether `level-type` names the flat preset. Vanilla lower-cases the value and parses it
/// as an identifier, so `FLAT`, `flat` and `minecraft:flat` are all the flat preset
/// (`DedicatedServerProperties`).
pub fn is_flat_level_type(level_type: &str) -> bool {
    let lower = level_type.trim().to_ascii_lowercase();
    lower.strip_prefix("minecraft:").unwrap_or(&lower) == "flat"
}

/// What `level-type` resolves to, like vanilla's `DedicatedServerProperties`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLevelType {
    /// The world preset to create.
    pub preset: WorldPreset,
    /// Whether the value named a preset. When it did not, `preset` is
    /// [`WorldPreset::Normal`] and the caller warns, as vanilla does.
    pub recognized: bool,
}

/// Resolves `level-type` to a world preset like vanilla: the value is lower-cased and parsed
/// as an identifier (the `minecraft` namespace may be omitted), and a value that names no
/// preset falls back to `normal`.
///
/// Vanilla also has the legacy names `default` and `largebiomes`, but looks them up only
/// when the value is not a valid identifier, which they always are, so in practice they are
/// unknown values: `default` and `largebiomes` both fall back to `normal` (with a warning).
/// `flat` resolves to the classic superflat here; world creation then replaces its settings
/// with the ones `generator-settings` decodes to, as vanilla does.
pub fn parse_level_type(level_type: &str) -> ParsedLevelType {
    let lower = level_type.trim().to_ascii_lowercase();
    match WorldPreset::from_id(&lower) {
        Some(preset) => ParsedLevelType {
            preset,
            recognized: true,
        },
        None => ParsedLevelType {
            preset: WorldPreset::Normal,
            recognized: false,
        },
    }
}

/// Stack size of the game thread and of the world setup thread. Chunk NBT can nest deeply,
/// and deep `Clone`/`PartialEq` of NBT recurse, so these threads get the
/// same 8 MiB as storage workers instead of the platform default (1 MiB on Windows).
const LARGE_STACK: usize = 8 * 1024 * 1024;

/// How long [`RunningServer`] waits for the accept loop to end when stopping.
const ACCEPT_LOOP_STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// A running server. Dropping it without calling [`RunningServer::shutdown`] stops it too.
pub struct RunningServer {
    addr: SocketAddr,
    rcon_addr: Option<SocketAddr>,
    server: Server,
    admin_store: Arc<dyn AdminListStore>,
    game_thread: Option<JoinHandle<()>>,
    net_stop: Option<tokio::sync::oneshot::Sender<()>>,
    net_task: Option<tokio::task::JoinHandle<()>>,
    rcon_stop: Option<tokio::sync::oneshot::Sender<()>>,
    rcon_task: Option<tokio::task::JoinHandle<()>>,
    runtime: Option<tokio::runtime::Runtime>,
    dropped_packets: Arc<AtomicU64>,
}

impl RunningServer {
    /// The address the server listens on.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The application core (console input, stop requests from commands).
    pub fn server(&self) -> &Server {
        &self.server
    }

    /// The address the remote console listens on, when it runs.
    pub fn rcon_addr(&self) -> Option<SocketAddr> {
        self.rcon_addr
    }

    /// Clientbound play packets the version adapter dropped because it could not translate them.
    pub fn dropped_packets(&self) -> u64 {
        self.dropped_packets.load(Ordering::Relaxed)
    }

    /// Stops accepting connections, kicks every player, saves the world, stops the game loop
    /// and the network, and waits for all of it. When this returns, every accepted write is
    /// on disk (or reported) and the world's `session.lock` is released. Returns the number of
    /// clientbound play packets the version adapter dropped.
    pub fn shutdown(mut self) -> u64 {
        self.stop();
        self.dropped_packets.load(Ordering::Relaxed)
    }

    /// The stop order of §5 (R77, G12):
    ///
    /// 1. stop the accept loop and wait until it has ended, so no new connection arrives
    ///    once stopping starts (existing connections keep running, so kicks are delivered);
    /// 2. [`Server::shutdown`] sets `stopping` (late logins and joins are refused) and asks
    ///    the game loop to run its shutdown sequence;
    /// 3. join the game thread, which returns once storage has shut down, then write the
    ///    admin list saves still pending;
    /// 4. stop the runtime, closing the remaining connections.
    fn stop(&mut self) {
        self.stop_accepting();
        self.server.shutdown();
        if let Some(game) = self.game_thread.take() {
            let _ = game.join();
        }
        self.admin_store.shutdown();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
    }

    /// Step 1 of [`RunningServer::stop`]: ends the accept loop and waits (bounded) until the
    /// listener is closed.
    fn stop_accepting(&mut self) {
        for stop in [self.net_stop.take(), self.rcon_stop.take()]
            .into_iter()
            .flatten()
        {
            let _ = stop.send(());
        }
        let tasks = [self.net_task.take(), self.rcon_task.take()];
        if let Some(runtime) = self.runtime.as_ref() {
            for task in tasks.into_iter().flatten() {
                // The timer must be created inside the runtime, hence the async block.
                let _ = runtime
                    .block_on(async { tokio::time::timeout(ACCEPT_LOOP_STOP_TIMEOUT, task).await });
            }
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        if self.game_thread.is_some() {
            self.stop();
        }
    }
}

/// Whether `dir` is a world. A folder that cannot be looked into counts as one: opening it
/// says why.
fn holds_world(dir: &Path) -> bool {
    ["level.dat", "level.dat_old"]
        .iter()
        .any(|file| !matches!(dir.join(file).try_exists(), Ok(false)))
}

/// Whether `dir` is seen to hold a world.
fn sees_world(dir: &Path) -> bool {
    ["level.dat", "level.dat_old"]
        .iter()
        .any(|file| dir.join(file).is_file())
}

/// No new world is made in a folder that holds anything, which may be a damaged world or a
/// copy that broke off: its files would end up under a new seed.
fn refuse_a_used_folder(world: &Path, elsewhere: Option<&Path>) -> Result<()> {
    let problem = match std::fs::read_dir(world) {
        Ok(mut entries) => match entries.next() {
            None => return Ok(()),
            Some(_) => "is not empty and has no level.dat".to_owned(),
        },
        // Nothing there at all, not even a link to nothing.
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && std::fs::symlink_metadata(world).is_err() =>
        {
            return Ok(());
        }
        Err(e) => format!("has no level.dat and cannot be listed as a folder ({e})"),
    };
    let elsewhere = elsewhere.map_or_else(String::new, |world| {
        format!(". There is a world at {}", shown(world))
    });
    bail!(
        "stopping the server: {} {problem}, so no new world is made in it. Move it away or repair \
         it, and start again{elsewhere}. No world was created",
        shown(world)
    )
}

/// A world found where this start does not look for it.
struct SeenWorld {
    /// The folder that holds it.
    folder: PathBuf,
    /// The world folder.
    world: PathBuf,
    /// What names the folder.
    says: String,
    /// Whether only Paper 26.4 names it.
    of_26_4: bool,
}

/// A path as the messages about the world's folder print it: absolute, so that it means the
/// same when it is given to `--world-dir` (which is relative to the server folder) or
/// written into a file, and not cut, so that it can be copied.
fn shown(path: &Path) -> String {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    log_line(&path.display().to_string()).into_owned()
}

/// The server folder holding `server.properties`, `eula.txt` and `usercache.json`. It is
/// fixed when the configuration is loaded: a `level-name` with a folder prefix moves only
/// the world folder, never these files (the official server and Paper anchor them at the
/// working directory).
fn server_dir(config: &LaunchConfig) -> &Path {
    &config.server_dir
}

/// The folder holding `usercache.json`: the world container when one was given on the
/// command line (the official server and Paper keep the cache with the worlds then), else
/// the server folder.
fn user_cache_dir(config: &LaunchConfig) -> &Path {
    config
        .world_container
        .as_deref()
        .unwrap_or_else(|| server_dir(config))
}

/// Plank's cache folder: the server jar copies and what is derived from them.
fn cache_dir(config: &LaunchConfig) -> PathBuf {
    config
        .mojang_cache
        .clone()
        .unwrap_or_else(|| server_dir(config).join("cache"))
}

/// Reads the game assets Plank reads from the official server jar (English translations,
/// structure templates, registry data and providers), in two phases
/// ([`load_jar_and_registries`], then [`load_templates`]), downloading it into the cache
/// when it is missing.
///
/// Runs before the world opens: a server that cannot get the jar must not start. A jar already
/// in the cache with the pinned SHA-1 is used without network access. The jar source is
/// chosen by the caller: downloading when `download`, otherwise only a verified jar
/// already in the cache is used (the offline start-up test drives this variant with an
/// empty cache).
#[cfg(test)]
fn load_game_assets_with(config: &LaunchConfig, download: bool) -> Result<()> {
    let assets = load_jar_and_registries(config, download, &AtomicBool::new(false))?;
    load_templates(&assets)
}

/// The first phase of asset loading: the jar, the language subset and the
/// synchronized registry data (both releases in the older mode). Returns the running
/// release's assets for the template conversion ([`load_templates`]), which the
/// fresh-start ring prefetch overlaps: building its biome source reads the installed
/// registries, so the prefetch starts only after this phase. A download stops when `cancel`
/// is set, with an error [`plank_mojang::cache::cancelled`] knows.
fn load_jar_and_registries(
    config: &LaunchConfig,
    download: bool,
    cancel: &AtomicBool,
) -> Result<plank_mojang::Assets> {
    let cache = cache_dir(config);
    let jar = |release: &'static plank_mojang::GameVersion| -> Result<plank_mojang::Assets> {
        let assets = if download {
            plank_mojang::Assets::ensure_cancellable(release, &cache, cancel)
        } else {
            plank_mojang::Assets::cached(release, &cache)
        };
        assets.context("preparing the official Minecraft server jar")
    };
    let running = plank_data::game_data::current();
    let assets = jar(plank_mojang::current())?;
    plank_data::lang::install(assets.lang_subset()?);
    install_registries(&assets, running, true)?;
    // One server runs one version mode. In the older mode the engine still runs on the
    // canonical tables, so the canonical release's jar is read as well; in the canonical
    // mode the running jar already is that jar. Its recipes, advancements and loot
    // are not read: nobody decodes them in this mode.
    if running == plank_data::GameVersion::V26_3 {
        let canonical = plank_data::translation::canonical_version();
        let release = plank_mojang::game_version(canonical.release_name())
            .ok_or_else(|| anyhow!("{} is a listed release", canonical.release_name()))?;
        install_registries(&jar(release)?, canonical, false)?;
    }
    // The running release's recipes are validated now, after they and the tags
    // are installed: every recipe must decode (one at a time, keeping nothing
    // decoded), so a bad one stops the start here, before the world opens,
    // instead of failing at the first crafting lookup. An idle server carries
    // only the compact block; the manager is built at the first use.
    plank_game::recipe::validate_recipes(running).map_err(|error| {
        anyhow!(
            "validating the recipes of {}: {error}",
            running.release_name()
        )
    })?;
    // The same for the running release's advancements: each decodes on its own, every
    // parent exists and no parent chain loops, and nothing stays decoded until a
    // player loads and the advancement manager is built from the compact block.
    plank_game::advancement::AdvancementManager::validate_installed(running).map_err(|error| {
        anyhow!(
            "validating the advancements of {}: {error}",
            running.release_name()
        )
    })?;
    // The same for every loot table and trial spawner config: each decodes on its own
    // and is dropped again; the maps are built at the first use.
    plank_game::loot::validate_installed(running)
        .map_err(|error| anyhow!("validating the loot of {}: {error}", running.release_name()))?;
    Ok(assets)
}

/// The second phase of asset loading: the structure template conversion. The first
/// phase has already installed the worldgen tables the template selection reads.
fn load_templates(assets: &plank_mojang::Assets) -> Result<()> {
    let tables = plank_data::worldgen::current_tables();
    let templates = assets.templates(&plank_mojang::TemplateSelection {
        features: tables.features,
        template_pools: tables.template_pools,
        structures: tables.structures,
    })?;
    plank_data::worldgen::install_structure_templates(templates);
    Ok(())
}

/// Reads one release's synchronized registry data, dimension types, providers,
/// villager trades, worldgen tables, recipes, advancements, loot tables and trial
/// spawner configs from its jar and installs them (the dimension types only for the
/// canonical release, whose tables the engine runs on; the recipes, advancements and
/// loot only for the running release, `game_tables`).
fn install_registries(
    assets: &plank_mojang::Assets,
    version: plank_data::GameVersion,
    game_tables: bool,
) -> Result<()> {
    let loaded = assets.registry_data_with_game_tables(game_tables)?;
    plank_data::registry::install_synced_registries(version, loaded.synced);
    plank_data::tags::install_tags(version, loaded.tags);
    plank_data::providers::install_context_providers(
        version,
        loaded.providers.int_providers,
        loaded.providers.float_providers,
        loaded.providers.predicates,
    );
    plank_data::enchantment_providers::install_enchantment_providers(
        version,
        loaded.providers.enchantment_providers,
    );
    plank_data::trades::install_trades(version, loaded.trades.trades, loaded.trades.trade_sets);
    plank_data::worldgen::install_worldgen(version, loaded.worldgen);
    if game_tables {
        plank_data::recipes::install_recipes(version, loaded.recipes);
        plank_data::advancements::install_advancements(version, loaded.advancements);
    }
    if let Some(loot) = loaded.loot {
        plank_data::loot::BLOCK_TABLES.install(version, loot.block_tables);
        plank_data::loot::OTHER_TABLES.install(version, loot.other_tables);
        plank_data::loot::TRIAL_SPAWNERS.install(version, loot.trial_spawners);
    }
    if version == plank_data::translation::canonical_version() {
        plank_data::dimension::install_dimension_types(loaded.dimension_types);
    }
    Ok(())
}

/// Makes `plank` the source of the game settings it configures, so a [`LaunchConfig`] built in
/// code starts like one loaded from `plank.toml`: the `[light]` table replaces
/// `settings.light` and the `[ticks]` table the tick caps (the file loader fills both from the
/// file). `[levels] allow-end` off also switches the end off in `world`.
fn apply_plank_settings(mut config: LaunchConfig) -> LaunchConfig {
    config.settings.light = light_settings(&config.plank);
    config.settings.max_block_ticks = tick_cap(config.plank.ticks.max_block_ticks);
    config.settings.max_fluid_ticks = tick_cap(config.plank.ticks.max_fluid_ticks);
    config.settings.command_block_permissions_level =
        command_block_level(config.plank.command_blocks.permissions_level);
    config.world.allow_end &= config.plank.levels.allow_end;
    config.settings.game_version = config.plank.world.game_version;
    config.net.game_version = config.plank.world.game_version;
    config
}

/// The login throttle of `[network] connection-throttle`. Behind a proxy every player comes
/// from its address, so Paper turns the throttle off.
fn connection_throttle(plank: &PlankConfig) -> Duration {
    if plank.effective_velocity_enabled() || plank.effective_bungee_enabled() {
        return Duration::ZERO;
    }
    Duration::from_millis(u64::try_from(plank.network.connection_throttle).unwrap_or(0))
}

/// Warns, once, about what the files of the server ask for that is not done.
fn report_ignored_settings(config: &LaunchConfig) {
    let ours = EffectiveSettings {
        allow_nether: config.world.allow_nether,
        allow_end: config.world.allow_end,
        view_distance: u32::from(config.settings.view_distance),
        simulation_distance: u32::from(config.settings.simulation_distance),
        max_tick_time_ms: config.settings.max_tick_time_ms,
    };
    let mut report = ignored_settings(&config.server_dir, &config.world.dir, &config.plank, &ours);
    // An unreadable `server-port` is warned about as 25565, which is not so when the command
    // line names another port.
    if config.net.bind.port() != 25565 {
        report
            .warnings
            .retain(|line| !line.starts_with("server.properties: server-port:"));
    }
    if !report.settings.is_empty() {
        warn!("{report}");
    }
    for warning in &report.warnings {
        warn!("{warning}");
    }
    for unread in &report.unread {
        warn!("Could not check {unread}");
    }
    // The start went on because the server folder holds a world.
    if config.world_container.is_none()
        && let Ok(found) = world_containers(&config.server_dir, config.plank.world.game_version)
        && let WorldContainer::Unknown { file, problem } = found.counting
    {
        warn!(
            "{} cannot be read ({problem}): the world in {} is opened, although the file may \
             name another folder for the worlds",
            shown(&config.server_dir.join(file)),
            shown(&config.world.dir)
        );
    }
}

/// The network settings from `server.properties` and `plank.toml`: the compression
/// threshold, the connection caps, and the login throttle in milliseconds (Paper's
/// `bukkit.yml` semantics: zero or negative disables it).
fn net_settings(props: &ServerProperties, ip: IpAddr, plank: &PlankConfig) -> NetSettings {
    NetSettings {
        bind: SocketAddr::new(ip, props.server_port),
        compression_threshold: usize::try_from(props.network_compression_threshold).ok(),
        prevent_proxy_connections: props.prevent_proxy_connections,
        accepts_transfers: props.accepts_transfers,
        proxy_protocol: plank.proxies.proxy_protocol,
        login_timeout: DEFAULT_LOGIN_TIMEOUT,
        connection_throttle: connection_throttle(plank),
        max_connections: usize::try_from(props.max_connections).unwrap_or(usize::MAX),
        max_connections_per_ip: usize::try_from(props.max_connections_per_ip).unwrap_or(usize::MAX),
        max_pending_connections: usize::try_from(props.max_pending_connections)
            .unwrap_or(usize::MAX),
        max_pending_connections_per_ip: usize::try_from(props.max_pending_connections_per_ip)
            .unwrap_or(usize::MAX),
        game_version: plank.world.game_version,
        allowed_connection_ids: props.allowed_connection_ids.clone(),
        log_ips: props.log_ips,
        enable_status: props.enable_status,
    }
}

/// `status-contact-details`, nothing when empty.
fn contact_details(props: &ServerProperties) -> Option<String> {
    Some(props.status_contact_details.clone()).filter(|text| !text.is_empty())
}

/// A `[ticks]` cap of `plank.toml` as the game's per-tick cap (M9 D4).
fn tick_cap(cap: std::num::NonZeroU32) -> usize {
    usize::try_from(cap.get()).unwrap_or(usize::MAX)
}

/// `[command-blocks] permissions-level` clamped to a permission level (vanilla's
/// `PermissionLevel.byId` clamps out-of-range ids the same way).
fn command_block_level(level: i32) -> u8 {
    u8::try_from(level.clamp(0, 4)).unwrap_or(0)
}

/// A `[portals]` radius of `plank.toml` as the game's `i32` radius, saturating.
fn radius(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// The `[portals]` ceiling of `plank.toml` as the game's optional height.
fn ceiling_height(plank: &PlankConfig) -> Option<i32> {
    match plank.portals.nether_ceiling_void_damage_height {
        plank_config::NetherCeilingHeight::Disabled => None,
        plank_config::NetherCeilingHeight::Height(height) => {
            Some(i32::try_from(height).unwrap_or(i32::MAX))
        }
    }
}

/// The `[light]` table of `plank.toml` as the game's light settings (M8 D34, D36).
fn light_settings(plank: &PlankConfig) -> LightSettings {
    LightSettings {
        chunks_per_tick: usize::try_from(plank.light.chunks_per_tick).unwrap_or(usize::MAX),
        write_trusted: plank.light.write_trusted,
    }
}

/// Maps `plank.toml`'s `[auth]` section onto the auth adapter's settings.
fn auth_settings(plank: &PlankConfig) -> AuthSettings {
    AuthSettings {
        discovery_url: plank.auth.discovery_url.clone(),
        profile_lookup_url: None,
    }
}

/// Maps `plank.toml`'s proxy sections onto the forwarding adapter's settings.
///
/// Velocity is passed with its **effective** switch (`enabled && !secret.is_empty()`), matching
/// the `proxy_online_mode` computation in `plank-config` (design D5).
fn proxy_settings(plank: &PlankConfig) -> ProxySettings {
    ProxySettings {
        velocity: VelocitySettings {
            enabled: plank.effective_velocity_enabled(),
            online_mode: plank.proxies.velocity.online_mode,
            secret: plank.proxies.velocity.secret.clone(),
        },
        bungee: BungeeSettings {
            enabled: plank.effective_bungee_enabled(),
            online_mode: plank.proxies.bungee_cord.online_mode,
        },
    }
}

/// Starts a server: opens the world, pregenerates a new one, binds the socket, starts the
/// game thread and the network runtime. Equivalent to [`launch_cancellable`] with a cancel
/// flag that is never set.
pub fn launch(config: LaunchConfig) -> Result<RunningServer> {
    launch_cancellable(config, Arc::new(AtomicBool::new(false)))?
        .ok_or_else(|| anyhow!("the server start was cancelled"))
}

/// The application's driven ports: the auth adapters, and no plugin host until M14 (ADR 0022:
/// the hooks allow everything and build no event).
fn app_ports(
    profile_keys: Arc<dyn ProfileKeyAuthority>,
    user_cache: Arc<dyn UserCache>,
    profile_resolver: Arc<dyn ProfileLookup>,
) -> AppPorts {
    AppPorts {
        profile_keys,
        user_cache,
        hooks: Arc::new(plank_game::hooks::NoHooks),
        plugins: Arc::new(plank_ports::NoPlugins),
        profile_resolver,
    }
}

/// Refuses an address the network cannot bind, so that a busy port is found before the long
/// work of a first start. The listener is closed at once: nobody connects to a server that
/// cannot answer yet, and the world is guarded by its `session.lock` as before.
pub fn check_port(bind: SocketAddr) -> Result<()> {
    drop(std::net::TcpListener::bind(bind).with_context(|| {
        format!("starting the network on {bind} (is a server already running on that port?)")
    })?);
    Ok(())
}

/// Starts a server like [`launch`], but stops early when `cancel` is set (Ctrl-C or `stop`
/// while starting).
///
/// An address the network cannot bind (a port in use) is refused at once, and the start
/// binds it for good only when it is ready for players.
///
/// Returns `Ok(None)` when `cancel` was set before the network bound (during the download of
/// the server jar, which then keeps no file and opens no world, or normally during
/// pregeneration: the chunks already submitted are written, storage is shut down cleanly
/// and the world's lock is released before this returns). Pregeneration never resumes on a
/// later start (R83).
///
/// Any reason to refuse the world (held lock, refused or unreadable `level.dat`, orphaned
/// data, a storage failure during pregeneration) is an error, and so is a start whose EULA is
/// not accepted ([`eula::EulaNotAccepted`], returned before anything is downloaded or opened).
#[allow(clippy::too_many_lines, reason = "the startup sequence in order")]
pub fn launch_cancellable(
    config: LaunchConfig,
    cancel: Arc<AtomicBool>,
) -> Result<Option<RunningServer>> {
    // The official server's EULA gate comes first: no world is opened and, on a first
    // start, the official server jar is not downloaded before the agreement.
    if !eula::check(server_dir(&config)) {
        return Err(anyhow::Error::new(eula::EulaNotAccepted));
    }
    let mut config = apply_plank_settings(config);
    config.follow_world_container()?;
    let version = config.settings.game_version;
    // The protocol boundary needs the item-stack translation hook for non-canonical sessions.
    plank_app::install_protocol_hooks();
    // One version per server process: every versioned data lookup reads this version.
    plank_data::game_data::install(version);
    // The install above is first-call-wins, which a production process (one server) never
    // notices. Tests run several in-process servers in one process, so every thread this
    // start owns selects its own version through the thread-local override instead.
    let _version = plank_data::game_data::select_version(version);
    let started = Instant::now();
    info!(
        "Starting minecraft server version {}",
        config.settings.game_version.release_name()
    );
    info!(
        "Default game type: {}",
        config.settings.game_mode.name().to_uppercase()
    );
    if !config.settings.online_mode {
        warn!("**** SERVER IS RUNNING IN OFFLINE/INSECURE MODE!");
        warn!("The server will make no attempt to authenticate usernames. Beware.");
    }
    // Paper's message and behaviour: an enabled Velocity without a secret is effectively
    // disabled, so forwarding is skipped and `proxy_online_mode` uses the false value.
    if config.plank.proxies.velocity.enabled && !config.plank.effective_velocity_enabled() {
        error!(
            "Velocity is enabled, but no secret key was specified. A secret key is required. \
             Disabling velocity..."
        );
    }
    // Paper's message when 26.4 has both forwardings switched on.
    if config.plank.bungee_yields_to_velocity() {
        error!(
            "Both BungeeCord and Velocity forwarding are enabled, but only one can be used. \
             Disabling BungeeCord..."
        );
    }
    report_ignored_settings(&config);
    // Paper's message when `proxies.proxy-protocol` is on.
    if config.plank.proxies.proxy_protocol {
        warn!("Using HAProxy, please ensure the server port is adequately firewalled.");
    }

    check_port(config.net.bind)?;

    let inbox = GameInbox::new();
    // Before a world is opened or made: a list that cannot be read may stop the start.
    let (admin_store, lists) = load_admin_lists(&config, inbox.io_sink())?;
    let assets = match load_jar_and_registries(&config, true, &cancel) {
        Err(e) if plank_mojang::cache::cancelled(&e) => return Ok(None),
        loaded => loaded?,
    };
    // The ring positions of a world this start creates are known already now (their
    // seed, settings and biome source are in the configuration, and the registries
    // the biome source reads were installed above): starting them here lets the
    // template conversion overlap the stronghold searches instead of the first
    // terrain chunk joining them. The generator itself is still built at open time,
    // as before: its feature and structure tables are compiled from the templates.
    let early_rings = early_ring_prefetch(&config);
    load_templates(&assets)?;
    let Some(world) = prepare_world(&config, inbox.io_sink(), cancel, early_rings)? else {
        return Ok(None);
    };
    // The M5 driven adapters: Mojang session checks, the services key set and the name cache.
    // The admin name resolution needs the cache and the profile client, so both come first.
    let profile_keys: Arc<dyn ProfileKeyAuthority> =
        ServicesKeys::start(auth_settings(&config.plank));
    let user_cache: Arc<dyn UserCache> = UserCacheFile::open(user_cache_dir(&config));
    let auth_client = Arc::new(
        AuthClient::new(auth_settings(&config.plank))
            .with_offline_fallback(!config.settings.online_mode),
    );
    let admin = admin_setup(
        &config,
        lists,
        Arc::clone(&admin_store),
        Arc::clone(&user_cache),
        Arc::clone(&auth_client),
    );
    warn_velocity_with_online_mode(&config);

    let authenticator: Arc<dyn Authenticator> = auth_client.clone();
    let profile_resolver: Arc<dyn ProfileLookup> = auth_client;
    let forwarding: Arc<dyn ProxyForwarding> =
        Arc::new(ProxyForwarder::new(proxy_settings(&config.plank)));
    let (server, game) = Server::with_admin(
        config.settings,
        world,
        admin,
        inbox,
        app_ports(profile_keys, user_cache, profile_resolver),
    );
    let frontend = Arc::new(server.frontend());
    let rcon_gateway: Arc<dyn RconGateway> = frontend.clone();
    let ports = NetPorts {
        status: frontend.clone(),
        login: frontend.clone(),
        configuration: frontend.clone(),
        game: frontend,
        authenticator,
        forwarding,
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("Netty Server IO")
        // The network threads encode packets with version-selected item and registry data:
        // they read this server's version, not another in-process server's.
        .on_thread_start(move || plank_data::game_data::keep_version(version))
        .build()
        .context("creating the network runtime")?;
    let net = runtime
        .block_on(NetServer::bind(config.net.clone(), ports))
        .with_context(|| format!("starting the network on {}", config.net.bind))?;
    let addr = net.local_addr()?;
    let dropped_packets = net.dropped_packets();
    let (net_stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let net_task = runtime.spawn(net.run(async {
        let _ = stopped.await;
    }));

    // The game thread logs to the caller's subscriber, so an in-process test that captures
    // the logs of its server sees the shutdown lines too.
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    let game_thread = std::thread::Builder::new()
        .name("Server thread".into())
        .stack_size(LARGE_STACK)
        .spawn(move || {
            plank_data::game_data::with_version(version, || {
                tracing::dispatcher::with_default(&dispatch, || game.run());
            });
        })
        .context("spawning the server thread")?;

    info!(
        "Done ({:.3}s)! For help, type \"help\"",
        started.elapsed().as_secs_f64()
    );
    let (rcon_addr, rcon_stop, rcon_task) = match config.rcon.clone() {
        Some(settings) => start_rcon(&runtime, settings, rcon_gateway),
        None => (None, None, None),
    };
    Ok(Some(RunningServer {
        addr,
        rcon_addr,
        server,
        admin_store,
        game_thread: Some(game_thread),
        net_stop: Some(net_stop),
        net_task: Some(net_task),
        rcon_stop,
        rcon_task,
        runtime: Some(runtime),
        dropped_packets,
    }))
}

/// The admin lists' runtime setup: name resolution through the user cache and the profile
/// lookup (`CachedUserNameToIdResolver` with Paper's policy) and the `server.properties`
/// writer. Proxy online mode is online mode or an authenticating proxy, as the login
/// pipeline computes it.
fn admin_setup(
    config: &LaunchConfig,
    lists: AdminLists,
    store: Arc<dyn AdminListStore>,
    user_cache: Arc<dyn UserCache>,
    auth_client: Arc<AuthClient>,
) -> AdminSetup {
    let proxy_online = config.settings.online_mode || config.settings.proxy_online_mode;
    let profiles: Arc<dyn ProfileResolver> = Arc::new(plank_auth::CachedProfileResolver::new(
        user_cache,
        auth_client,
        proxy_online,
    ));
    let properties: Arc<dyn ServerPropertiesStore> = match &config.admin_dir {
        Some(dir) => Arc::new(PropertiesWriter::new(dir.join("server.properties"))),
        None => Arc::new(NullServerPropertiesStore),
    };
    AdminSetup {
        lists,
        store,
        zone: plank_userfiles::system_time_zone(),
        profiles,
        properties,
    }
}

/// Paper silently ignores the forwarded identity and kicks after Mojang auth; Plank
/// authenticates normally and says so at startup (M5 design D9).
fn warn_velocity_with_online_mode(config: &LaunchConfig) {
    if config.plank.effective_velocity_enabled() && config.settings.online_mode {
        warn!(
            "Velocity modern forwarding is enabled while online-mode=true; players are \
             authenticated with Mojang and the forwarded identity is ignored"
        );
    }
}

/// A list file that cannot be read and that the start cannot do without.
#[derive(Debug)]
pub struct UnreadList {
    /// The list.
    pub kind: plank_ports::AdminListKind,
    /// The file.
    pub path: PathBuf,
    /// Why it cannot be read.
    pub error: std::io::Error,
}

/// The lists that stop this start: the ban lists, and the white list while it is on, whose
/// file cannot be read and that were not left out ([`LaunchConfig::lists_left_out`]).
pub fn unread_lists(config: &LaunchConfig) -> Vec<UnreadList> {
    let Some(dir) = &config.admin_dir else {
        return Vec::new();
    };
    plank_userfiles::unreadable_lists(dir, config.settings.white_list)
        .into_iter()
        .filter(|(kind, _)| !config.lists_left_out.contains(kind))
        .map(|(kind, error)| UnreadList {
            kind,
            path: dir.join(plank_userfiles::file_name(kind)),
            error,
        })
        .collect()
}

/// Fails, changing nothing, when an admin list the server must not start without cannot be
/// read. A launcher calls it before it copies or upgrades a world; [`launch`] loads the
/// lists before it opens one.
pub fn check_admin_lists(config: &LaunchConfig) -> Result<()> {
    let Some(dir) = &config.admin_dir else {
        return Ok(());
    };
    let unread = unread_lists(config);
    let Some(first) = unread.first() else {
        return Ok(());
    };
    Err(plank_userfiles::refusal(&first.path, &first.error))
        .with_context(|| format!("loading the admin lists in {}", dir.display()))
}

/// Loads the admin lists from the server folder (step 5); without a folder they are empty
/// and never written.
fn load_admin_lists(
    config: &LaunchConfig,
    sink: Arc<dyn IoCompletionSink>,
) -> Result<(Arc<dyn AdminListStore>, AdminLists)> {
    let Some(dir) = &config.admin_dir else {
        return Ok((Arc::new(NullAdminListStore::new()), AdminLists::default()));
    };
    let store = Arc::new(
        UserFiles::open(dir.clone(), sink)
            .white_list(config.settings.white_list)
            .without(&config.lists_left_out),
    );
    let lists = store
        .load_all()
        .with_context(|| format!("loading the admin lists in {}", dir.display()))?;
    Ok((store, lists))
}

/// The handles of a running RCON listener: its address, its stop signal and its task.
type RconHandles = (
    Option<SocketAddr>,
    Option<tokio::sync::oneshot::Sender<()>>,
    Option<tokio::task::JoinHandle<()>>,
);

/// Starts the remote console (vanilla logs a failure and runs on without it).
fn start_rcon(
    runtime: &tokio::runtime::Runtime,
    settings: RconSettings,
    gateway: Arc<dyn RconGateway>,
) -> RconHandles {
    info!("Starting remote control listener");
    let bind = settings.bind;
    let rcon = match runtime.block_on(RconServer::bind(settings, gateway)) {
        Ok(Some(rcon)) => rcon,
        Ok(None) => return (None, None, None),
        Err(e) => {
            warn!(
                "Unable to initialise RCON on {}:{}: {e}",
                bind.ip(),
                bind.port()
            );
            return (None, None, None);
        }
    };
    let addr = rcon.local_addr().ok();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = runtime.spawn(rcon.run(async {
        let _ = stopped.await;
    }));
    (addr, Some(stop), Some(task))
}

/// Steps 1-4 of the startup on a dedicated 8 MiB thread that is joined before the network
/// binds. The thread logs to the caller's subscriber.
///
/// A panic on that thread unwinds through the storage handle, whose drop shuts storage down
/// and releases the lock; it is reported as an error.
fn prepare_world(
    config: &LaunchConfig,
    sink: Arc<dyn IoCompletionSink>,
    cancel: Arc<AtomicBool>,
    early_rings: Option<(StoredGenerator, PrefetchedRings)>,
) -> Result<Option<WorldSetup>> {
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("Plank world setup".into())
            .stack_size(LARGE_STACK)
            .spawn_scoped(scope, move || {
                plank_data::game_data::with_version(config.settings.game_version, || {
                    tracing::dispatcher::with_default(&dispatch, || {
                        open_and_pregenerate(config, sink, &cancel, early_rings)
                    })
                })
            })
            .context("spawning the world setup thread")?;
        handle.join().unwrap_or_else(|panic| {
            Err(anyhow!(
                "the world setup thread panicked: {}",
                panic_message(panic.as_ref())
            ))
        })
    })
}

/// [`parse_level_type`] for the world about to be opened, logging vanilla's warning for an
/// unrecognised value when the world is about to be created. A created `flat` world also
/// takes its settings from `generator-settings` (decoded by
/// [`parse_flat_settings_json`]): a value the flat codec cannot read is logged and keeps
/// the preset's classic settings. An existing world keeps its stored generator, whatever
/// the property now says.
fn parse_level_type_for(
    level_type: &str,
    generator_settings: &str,
    created: bool,
) -> ParsedLevelType {
    let mut parsed = parse_level_type(level_type);
    if created && !parsed.recognized {
        warn!(
            "Failed to parse level-type {level_type}, defaulting to {}",
            WorldPreset::Normal.id()
        );
    }
    if created && matches!(parsed.preset, WorldPreset::Flat(_)) {
        let preset = parsed.preset.clone();
        parsed.preset = match parse_flat_settings_json(generator_settings) {
            Ok(settings) => WorldPreset::Flat(settings),
            Err(why) => {
                error!(
                    "Failed to parse generator-settings for level-type {level_type}: {why}, \
                     defaulting to {}",
                    preset.id()
                );
                preset
            }
        };
    }
    parsed
}

/// Whether a prefetch made for `stored` belongs to the world that was just opened: a
/// world this start created, with that stored generator.
fn computed_for(stored: &StoredGenerator, created: bool, world: &StoredGenerator) -> bool {
    created && stored == world
}

/// Opens the world, chooses its generator, starts storage and pregenerates a new world.
fn open_and_pregenerate(
    config: &LaunchConfig,
    sink: Arc<dyn IoCompletionSink>,
    cancel: &Arc<AtomicBool>,
    early_rings: Option<(StoredGenerator, PrefetchedRings)>,
) -> Result<Option<WorldSetup>> {
    let world = &config.world;
    let overworld = dimension_type("minecraft:overworld")
        .context("the generated data lacks the overworld dimension type")?;
    let settings = &config.settings;
    let created = !world.dir.join("level.dat").exists();
    let parsed = parse_level_type_for(&world.level_type, &world.generator_settings, created);
    // A placeholder for a new world, written before its generator exists, with the world
    // marked not initialised. The spawn search below replaces it (generators that serve
    // empty chunks keep it, and the mark).
    let spawn_y = if created {
        new_world_spawn_y(&parsed.preset, settings.seed, overworld)
    } else {
        FlatGenerator::classic().spawn_height(overworld)
    };
    let new_world = NewWorldOptions {
        seed: settings.seed,
        game_mode: settings.game_mode,
        difficulty: settings.difficulty,
        hardcore: settings.hardcore,
        preset: parsed.preset.clone(),
        generate_structures: world.generate_structures,
        spawn_y,
    };
    let io_threads = world.io_threads.max(1);
    let options = AnvilOptions {
        compression: world.compression,
        io_threads,
        region_cache_per_worker: (256 / io_threads).max(8),
        ..AnvilOptions::new(world.dir.clone(), world.level_name.clone(), new_world)
    };
    // The open error's own text is the operator message (R50, R51, R55), so it is the error.
    let opened = open_world(options).map_err(anyhow::Error::new)?;
    // Vanilla's level load listener: its clock starts at the first stage (the spawn search of
    // a new world, else the persistent chunks) and "Time elapsed" ends the last one.
    let prepare_started = Instant::now();
    let mut info = opened.info().clone();
    // Ring positions prefetched before the assets were prepared belong to this world
    // exactly when it was just created with the stored settings they were computed
    // from; any other case (or none) computes them at first use, started in the
    // background by the choice below as before.
    let prefetched = match early_rings {
        Some((stored, prefetched)) if computed_for(&stored, info.created, info.generator()) => {
            Some(prefetched)
        }
        _ => None,
    };
    let ring_file: Arc<dyn RingStore> = Arc::new(RingFile::in_cache(&cache_dir(config)));
    let generator = choose_generator_with_prefetched(
        info.generator(),
        overworld,
        info.seed,
        generation_radius(config, info.created),
        prefetched,
        Some(ring_file),
    );
    let storage: Arc<dyn WorldStorage> = Arc::new(opened.start(sink));
    #[cfg(test)]
    if STOP_BEFORE_SPAWN_SEARCH.take() {
        stop_storage(storage.as_ref());
        return Ok(None);
    }
    search_world_spawn(
        &mut info,
        generator.as_ref(),
        storage.as_ref(),
        overworld,
        settings.game_mode,
    );

    // Vanilla then loads the chunks of persistent tickets (forced chunks): the game state
    // restores them when it opens each level, so they load and tick before `Done`.
    let persistent_chunks = info.forced_chunks.len()
        + info
            .levels
            .iter()
            .map(|level| level.forced_chunks.len())
            .sum::<usize>();
    info!("Loading {persistent_chunks} persistent chunks...");
    // R80: only a world created by this start, with a generator whose chunks may be saved,
    // and only when `plank-pregen-radius` asks for it.
    if info.created && world.pregen_radius > 0 && generator.persistent() {
        pregenerate_new_world(config, &info, generator.as_ref(), storage.as_ref(), cancel)?;
    }
    if cancel.load(Ordering::SeqCst) {
        stop_storage(storage.as_ref());
        return Ok(None);
    }
    info!("Time elapsed: {} ms", prepare_started.elapsed().as_millis());
    let other_levels =
        other_level_generators(&info, world, u32::from(config.settings.view_distance));
    Ok(Some(WorldSetup {
        info,
        generator,
        other_levels,
        storage,
        features: match plank_worldgen::live::LiveFeatures::shared() {
            Ok(features) => Some(features),
            Err(cause) => {
                // Gameplay then grows no features: every tree fails as if obstructed.
                error!("The world-generation features could not be compiled: {cause}");
                None
            }
        },
    }))
}

/// Whether this start searches the world spawn: a world it created, or one that is not
/// initialised and still holds a spawn nobody has set or searched. That is `(0, y, 0)` in the
/// overworld with `y` as a creation writes it: 0 (the official server and Paper) or Plank's
/// placeholder for the generator. Any other spawn may be in use and is never moved, even
/// where the official server would search again.
fn needs_spawn_search(info: &WorldInfo, overworld: &'static DimensionType) -> bool {
    if info.created {
        return true;
    }
    let spawn = info.spawn;
    !info.initialized
        && spawn.level == LevelId::OVERWORLD
        && (spawn.pos.x, spawn.pos.z) == (0, 0)
        && (spawn.pos.y == 0
            || spawn.pos.y == placeholder_spawn_y(Some(info.generator()), info.seed, overworld))
}

/// Searches the spawn of a world that needs it and stores it, with the world marked
/// initialised in the same save. A generator that serves no real terrain has nothing to
/// search: the stored spawn and mark stay, and a later start tries again.
fn search_world_spawn(
    info: &mut WorldInfo,
    generator: &dyn ChunkGenerator,
    storage: &dyn WorldStorage,
    overworld: &'static DimensionType,
    game_mode: GameMode,
) {
    if !needs_spawn_search(info, overworld) {
        return;
    }
    if !matches!(info.generator(), StoredGenerator::Debug) {
        info!("Selecting global world spawn...");
    }
    let Some(pos) = initial_world_spawn(info, generator, overworld) else {
        return;
    };
    info.spawn = SpawnPoint {
        pos,
        ..Default::default()
    };
    info.initialized = true;
    storage.save_level(LevelSave {
        spawn: Some(info.spawn),
        initialized: Some(true),
        ..LevelSave::new(
            info.game_time,
            info.clocks.clone(),
            new_world_game_mode(info.generator(), game_mode),
        )
    });
}

/// Pregenerates the overworld of a world created by this start around its spawn (D18, opt-in
/// with `plank-pregen-radius`). A cancelled run returns normally (the caller sees the cancel
/// flag and stops storage); a storage failure stops storage and is an error.
fn pregenerate_new_world(
    config: &LaunchConfig,
    info: &WorldInfo,
    generator: &dyn ChunkGenerator,
    storage: &dyn WorldStorage,
    cancel: &Arc<AtomicBool>,
) -> Result<()> {
    let world = &config.world;
    let settings = &config.settings;
    let request = PregenRequest {
        level: LevelId::OVERWORLD,
        dimension: dimension_type("minecraft:overworld")
            .context("the generated data lacks the overworld dimension type")?,
        center: ChunkPos::new(info.spawn.pos.x >> 4, info.spawn.pos.z >> 4),
        radius: world.pregen_radius,
        threads: world.pregen_threads.max(1),
        max_pending_writes: settings.storage.max_pending_writes,
        cancel: Arc::clone(cancel),
        creatures: plank_app::pregen::PregenLevel::of(info, generator),
    };
    let report = pregenerate_with_light(&request, settings.light, generator, storage);
    match report.outcome {
        PregenOutcome::Completed => Ok(()),
        PregenOutcome::Cancelled => {
            // The run stopped because the flag is set; make sure the caller sees it.
            cancel.store(true, Ordering::SeqCst);
            Ok(())
        }
        PregenOutcome::StorageFailed => {
            stop_storage(storage);
            bail!(
                "Pregeneration of world '{}' failed after {}/{} chunks: chunk storage \
                 stopped working; refusing to start",
                info.level_name,
                report.submitted,
                report.total
            );
        }
    }
}

/// The spawn of a world that is not initialised yet (vanilla `setInitialSpawn`, run synchronously
/// as vanilla does): `(0, 80, 0)` in a debug world; otherwise the generator's origin chunk (the
/// noise spawn finder for noise settings with spawn targets, else chunk (0, 0)) and spawn
/// height, then the 11×11 chunk spiral over generated chunks. `None` keeps the stored spawn,
/// for a generator whose chunks are not real terrain.
fn initial_world_spawn(
    info: &WorldInfo,
    generator: &dyn ChunkGenerator,
    overworld: &'static DimensionType,
) -> Option<BlockPos> {
    if matches!(info.generator(), StoredGenerator::Debug) {
        return Some(BlockPos::new(0, 80, 0));
    }
    if !generator.persistent() {
        return None;
    }
    let (origin, height) = match info.generator() {
        StoredGenerator::Noise { settings, .. } => {
            let origin = settings.as_deref().map_or(Ok(ChunkPos::new(0, 0)), |id| {
                noise_spawn_origin(info.seed, id)
            });
            let origin = origin.unwrap_or_else(|cause| {
                warn!("The spawn search could not read the noise settings: {cause}");
                ChunkPos::new(0, 0)
            });
            (origin, NOISE_SPAWN_HEIGHT)
        }
        _ => (ChunkPos::new(0, 0), generator.spawn_height(overworld)),
    };
    Some(initial_spawn(
        origin,
        height,
        overworld.min_y,
        overworld.has_ceiling,
        |pos| generator.generate(pos, overworld),
    ))
}

/// Shuts storage down before the server ever ran (cancelled or failed startup), so every
/// accepted write lands and the lock is released before the caller returns (G6).
fn stop_storage(storage: &dyn WorldStorage) {
    let report = storage.shutdown();
    if report.failures > 0 || report.lost_writes > 0 {
        error!(
            "Saving finished with {} failures ({} writes were lost)",
            report.failures, report.lost_writes
        );
    }
}

/// The generator for a level stem's stored generator settings (§5 step 2).
///
/// * Flat settings build a [`FlatGenerator`] for `seed`, with the structures, features and
///   lakes they enable; its warnings are logged once. An unknown block gives an
///   [`EmptyGenerator`] instead: never `classic()` for an existing world, which would invent
///   terrain the world never had.
/// * Noise settings build vanilla's noise generator ([`NoiseChunkGenerator`]) for `seed`
///   from the stored noise settings id and biome source: the overworld, amplified and
///   large-biomes settings with the overworld multi-noise preset, a fixed biome
///   (`single_biome_surface`), and the nether and end stems. `dimension` is the dimension
///   type of the level the stem belongs to. Settings or biome sources Plank cannot build
///   (inline settings, other biome sources) give an [`EmptyGenerator`]: chunks on disk are
///   served, missing ones are served empty and never saved.
/// * The debug generator lays out the debug world's block states.
/// * Anything else gives an [`EmptyGenerator`] too.
///
/// Every generator is built `unlit()`: the light engine lights each chunk from scratch when
/// it is loaded and pregeneration writes chunks unlit (or lights them itself with
/// `write-trusted`), so the simple light a generator could fill in would be thrown away.
///
/// `generation_radius` is how far around a centre chunks get generated (the view distance,
/// or a pregeneration radius): a noise generator keeps the terrain that square's decorations
/// read ([`terrain_cache_for_radius`]). It only changes how much work is reused, never the
/// chunks.
pub fn choose_generator(
    stored: &StoredGenerator,
    dimension: &'static DimensionType,
    seed: i64,
    generation_radius: u32,
) -> Arc<dyn ChunkGenerator> {
    choose_generator_with_prefetched(stored, dimension, seed, generation_radius, None, None)
}

/// [`choose_generator`] with ring positions prefetched in the background from the
/// same seed, settings and biome source ([`prefetch_rings`]): a noise generator built
/// here installs them and joins them on first use instead of starting its own
/// background searches. `None` (every caller but the fresh-world start) keeps the
/// usual background start at build time.
///
/// With `ring_store` a noise generator reads the ring positions an earlier start stored
/// there, and stores the ones it gets otherwise; either on the thread that first asks for
/// them, which is the background thread for every world that already exists.
fn choose_generator_with_prefetched(
    stored: &StoredGenerator,
    dimension: &'static DimensionType,
    seed: i64,
    generation_radius: u32,
    prefetched: Option<PrefetchedRings>,
    ring_store: Option<Arc<dyn RingStore>>,
) -> Arc<dyn ChunkGenerator> {
    match stored {
        StoredGenerator::Flat(settings) => {
            match FlatGenerator::from_settings(settings, dimension, seed) {
                Ok((generator, warnings)) => {
                    for warning in &warnings {
                        warn!("{warning}");
                    }
                    let generator = Arc::new(generator.unlit());
                    generator.start_rings_in_background();
                    generator
                }
                Err(FlatSettingsError::UnknownBlock(block)) => {
                    error!(
                        "The stored flat settings use an unknown block '{block}'; chunks missing                      from disk are served empty and never saved"
                    );
                    Arc::new(EmptyGenerator::new(true, -63, plains_biome_id()).unlit())
                }
            }
        }
        StoredGenerator::Noise {
            settings,
            biome_source,
            generate_structures,
        } => match noise_generator(
            seed,
            settings.as_deref(),
            biome_source,
            dimension,
            prefetched.as_ref().map(PrefetchedRings::biome_source),
        ) {
            Ok(generator) => {
                // Prefetched positions are joined where they are first needed: for a new
                // world the spawn search, on the setup thread, which also stores them. A
                // thread of its own for that would change what the start allocates.
                let join_now = prefetched.is_none();
                let generator = generator
                    .with_structures(*generate_structures)
                    .with_terrain_cache(terrain_cache_for_radius(generation_radius))
                    .unlit();
                let generator = match prefetched {
                    Some(prefetched) => generator.with_prefetched_rings(prefetched),
                    None => generator,
                };
                let generator = match ring_store {
                    Some(store) => generator.with_ring_store(store),
                    None => generator,
                };
                let generator = Arc::new(generator);
                if join_now {
                    generator.start_rings_in_background();
                }
                generator
            }
            Err(cause) => {
                error!("The noise generator could not be built: {cause}");
                let kind = settings.as_deref().map_or_else(
                    || "minecraft:noise with inline settings".to_owned(),
                    |id| format!("minecraft:noise, {id}"),
                );
                Arc::new(unsupported_generator(&kind))
            }
        },
        StoredGenerator::Debug => Arc::new(DebugGenerator::new().unlit()),
        StoredGenerator::Other { kind } => Arc::new(unsupported_generator(kind)),
    }
}

/// The generators of the levels other than the overworld that the world stores (M12), in
/// vanilla's order: the game loop loads, ticks and saves each of them. A level switched off
/// (`allow-nether`, `[levels] allow-end`) is left out, as Paper's world loader skips it.
fn other_level_generators(
    info: &WorldInfo,
    world: &WorldConfig,
    generation_radius: u32,
) -> Vec<(LevelId, Arc<dyn ChunkGenerator>)> {
    info.dimensions
        .iter()
        .filter(|(level, _)| level_enabled(*level, world))
        .filter_map(|(level, stored)| {
            let dimension = dimension_type(level.name()?)?;
            Some((
                *level,
                choose_level_generator(*level, stored, dimension, info.seed, generation_radius),
            ))
        })
        .collect()
}

/// Whether `level` is loaded (Paper's `PaperWorldLoader.getWorldInfo`): the nether only with
/// `allow-nether`, the end only with `allow-end`. The overworld is handled on its own and any
/// other stem is always on.
fn level_enabled(level: LevelId, world: &WorldConfig) -> bool {
    match level {
        LevelId::OVERWORLD => false,
        LevelId::NETHER => world.allow_nether,
        LevelId::END => world.allow_end,
        _ => true,
    }
}

/// The generator of a level other than the overworld (M12): the same choice as the
/// overworld's ([`choose_generator`]), in the level's own dimension type, so the vanilla
/// nether and end noise stems build their noise generators and flat stems a flat one.
pub fn choose_level_generator(
    _level: LevelId,
    stored: &StoredGenerator,
    dimension: &'static DimensionType,
    seed: i64,
    generation_radius: u32,
) -> Arc<dyn ChunkGenerator> {
    choose_generator(stored, dimension, seed, generation_radius)
}

/// How far around a centre the overworld generates chunks, which sizes its terrain cache:
/// the view distance, or the pregeneration radius of a world this start creates and
/// pregenerates when that is larger.
fn generation_radius(config: &LaunchConfig, created: bool) -> u32 {
    let view = u32::from(config.settings.view_distance);
    if created && config.world.pregen_radius > 0 {
        view.max(config.world.pregen_radius)
    } else {
        view
    }
}

/// The biome source a stored stem names, built from the built-in presets.
fn stored_biome_source(biome_source: &StoredBiomeSource) -> Result<BiomeSource, String> {
    match biome_source {
        StoredBiomeSource::MultiNoise {
            preset: Some(preset),
        } => BiomeSource::multi_noise(preset).map_err(|cause| cause.to_string()),
        StoredBiomeSource::Fixed { biome } => {
            BiomeSource::fixed(biome).map_err(|cause| cause.to_string())
        }
        StoredBiomeSource::TheEnd => BiomeSource::the_end().map_err(|cause| cause.to_string()),
        StoredBiomeSource::MultiNoise { preset: None } => {
            Err("the multi-noise biomes are listed inline".to_owned())
        }
        StoredBiomeSource::Other { kind } => Err(format!("the biome source is {kind}")),
    }
}

/// Vanilla's noise generator for a stored noise stem: its settings id and biome source in
/// the level of `dimension`. `built` is the stem's biome source when the caller has it
/// already; otherwise it is built here.
fn noise_generator(
    seed: i64,
    settings: Option<&str>,
    biome_source: &StoredBiomeSource,
    dimension: &'static DimensionType,
    built: Option<&BiomeSource>,
) -> Result<NoiseChunkGenerator, String> {
    let settings = settings.ok_or("the noise settings are inline")?;
    let spec = GeneratorSpec {
        settings: settings.to_owned(),
        biome_source: match built {
            Some(source) => source.clone(),
            None => stored_biome_source(biome_source)?,
        },
        dimension,
    };
    let generator = NoiseChunkGenerator::new(seed, spec).map_err(|cause| cause.to_string())?;
    #[cfg(test)]
    BUILT_BIOMES.with_borrow_mut(|built| built.push(generator.biome_source().clone()));
    Ok(generator)
}

#[cfg(test)]
thread_local! {
    /// Makes the next [`open_and_pregenerate`] on this thread end where a killed first
    /// start would: the world created and its spawn not searched.
    static STOP_BEFORE_SPAWN_SEARCH: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    /// The biome sources of the generators [`noise_generator`] built on this thread, in
    /// order: it counts them, and the chosen generator is a trait object that does not
    /// give its source out.
    static BUILT_BIOMES: std::cell::RefCell<Vec<BiomeSource>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The default game mode a new world saves: spectator in a debug world (vanilla's
/// `setupDebugLevel`), the configured one in any other.
fn new_world_game_mode(generator: &StoredGenerator, configured: GameMode) -> GameMode {
    if matches!(generator, StoredGenerator::Debug) {
        GameMode::Spectator
    } else {
        configured
    }
}

/// The stored generator of the overworld a new world of `preset` gets (the overworld
/// stem of its preset settings), before the world exists.
fn stored_overworld_generator(preset: &WorldPreset, seed: i64) -> Option<StoredGenerator> {
    let data = world_gen_settings_for_preset(seed, preset, true);
    parse_world_gen_settings(&data).ok().and_then(|(_, stems)| {
        stems
            .into_iter()
            .find(|(level, _)| *level == LevelId::OVERWORLD)
            .map(|(_, generator)| generator)
    })
}

/// The ring positions of the world this start is about to create, started in the
/// background before the game assets are prepared so the stronghold searches (the
/// largest single cost of a fresh start) overlap the template conversion on the main
/// thread. Only the searches' own inputs are needed for this (seed, settings id,
/// biome source); the generator itself is built at open time as before. The world
/// open installs the result only when the stored generator it read back is the same
/// one the searches were computed from; anything else (a world that already exists,
/// whose seed and generator are only known once opened, a preset without a noise
/// overworld with structures, unbuildable inputs) returns `None` and the rings are
/// started at generator choice instead, as every other start does. A prefetch that
/// turns out unusable is discarded silently: the open-time choice is what logs a
/// generator it cannot build.
fn early_ring_prefetch(config: &LaunchConfig) -> Option<(StoredGenerator, PrefetchedRings)> {
    if !config.world.generate_structures || config.world.dir.join("level.dat").exists() {
        return None;
    }
    let seed = config.settings.seed;
    let preset = parse_level_type(&config.world.level_type).preset;
    let StoredGenerator::Noise {
        settings,
        biome_source,
        ..
    } = stored_overworld_generator(&preset, seed)?
    else {
        return None;
    };
    let settings = settings?;
    let biomes = stored_biome_source(&biome_source).ok()?;
    let prefetched = prefetch_rings(seed, &settings, biomes).ok()?;
    let stored = StoredGenerator::Noise {
        settings: Some(settings),
        biome_source,
        generate_structures: config.world.generate_structures,
    };
    Some((stored, prefetched))
}

/// The Y a new world of `preset` is created with, until the spawn search replaces it: the
/// [`placeholder_spawn_y`] of the overworld its stored generator makes.
fn new_world_spawn_y(preset: &WorldPreset, seed: i64, overworld: &'static DimensionType) -> i32 {
    let stored = stored_overworld_generator(preset, seed);
    placeholder_spawn_y(stored.as_ref(), seed, overworld)
}

/// The unsearched spawn height of an overworld with the `stored` generator: a flat
/// overworld's spawn height, the debug world's fixed one, and for noise the official noise
/// spawn height. A noise surface is not looked up: that would take a second generator and a
/// terrain chunk for a value the search overwrites.
fn placeholder_spawn_y(
    stored: Option<&StoredGenerator>,
    seed: i64,
    overworld: &'static DimensionType,
) -> i32 {
    match stored {
        Some(StoredGenerator::Flat(flat)) => FlatGenerator::from_settings(flat, overworld, seed)
            .map_or_else(
                |_| FlatGenerator::classic().spawn_height(overworld),
                |(generator, _)| generator.spawn_height(overworld),
            ),
        Some(StoredGenerator::Noise { .. }) => NOISE_SPAWN_HEIGHT,
        Some(StoredGenerator::Debug) => DebugGenerator::new().spawn_height(overworld),
        _ => FlatGenerator::classic().spawn_height(overworld),
    }
}

/// The stand-in for a generator Plank cannot run: clients see a normal (not flat) sky with
/// sea level 63, as for vanilla's noise overworld.
fn unsupported_generator(kind: &str) -> EmptyGenerator {
    warn!(
        "The generator ({kind}) cannot run in Plank: chunks missing from disk are \
         served empty and never saved. Pregenerate the world with Paper."
    );
    EmptyGenerator::new(false, 63, plains_biome_id()).unlit()
}

fn panic_message(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned())
}

#[cfg(test)]
mod tests {
    use std::net::TcpStream;

    use plank_config::{BungeeConfig, PlankConfig, Properties, ProxiesConfig, VelocityConfig};
    use plank_ports::{FlatLayerSpec, FlatSettings};

    use super::*;

    fn config(dir: &Path) -> LaunchConfig {
        let mut plank = PlankConfig::default();
        // Keep launch tests offline: the key refresher asks this dead endpoint and backs off.
        plank.auth.discovery_url = Some("http://127.0.0.1:1/minecraft/client".to_owned());
        LaunchConfig {
            settings: ServerSettings {
                online_mode: false,
                ..ServerSettings::default()
            },
            net: NetSettings {
                bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                compression_threshold: None,
                prevent_proxy_connections: false,
                accepts_transfers: false,
                proxy_protocol: false,
                login_timeout: DEFAULT_LOGIN_TIMEOUT,
                connection_throttle: Duration::ZERO,
                max_connections: plank_net::DEFAULT_MAX_CONNECTIONS,
                max_connections_per_ip: plank_net::DEFAULT_MAX_CONNECTIONS_PER_IP,
                max_pending_connections: plank_net::DEFAULT_MAX_PENDING_CONNECTIONS,
                max_pending_connections_per_ip: plank_net::DEFAULT_MAX_PENDING_CONNECTIONS_PER_IP,
                game_version: plank_data::GameVersion::default(),
                allowed_connection_ids: String::new(),
                log_ips: true,
                enable_status: true,
            },
            plank,
            world: WorldConfig {
                level_type: "minecraft:flat".to_owned(),
                pregen_radius: 0,
                ..WorldConfig::new(dir.join("world"))
            },
            server_dir: dir.to_path_buf(),
            world_container: None,
            level_name_from_cli: false,
            admin_dir: Some(dir.to_path_buf()),
            lists_left_out: Vec::new(),
            rcon: None,
            mojang_cache: Some(plank_mojang::testing::cache_dir()),
        }
    }

    /// With no verified jar in an empty cache and no download allowed, the start-up asset
    /// load fails naming the expected SHA-1 and jar path, before the world opens: the
    /// launch sequence calls it before the world is prepared, and this call leaves the
    /// world folder untouched.
    #[test]
    fn startup_without_a_cached_jar_fails_before_the_world_opens() {
        let dir = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let mut config = config(dir.path());
        config.mojang_cache = Some(cache.path().to_path_buf());
        plank_data::game_data::install(config.settings.game_version);
        let release = plank_mojang::current();
        let error = load_game_assets_with(&config, false).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains(release.server_sha1), "{message}");
        assert!(
            message.contains(&format!("mojang_{}.jar", release.id)),
            "{message}"
        );
        assert!(
            !config.world.dir.join("level.dat").exists(),
            "the world was opened"
        );
    }

    /// A port in use is reported before the server jar is loaded and before the world opens.
    #[test]
    fn a_busy_port_is_refused_before_the_world_opens() {
        let dir = tempfile::tempdir().unwrap();
        let held = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut config = accepted_config(dir.path());
        config.net.bind = held.local_addr().unwrap();
        let error = launch(config.clone()).err().expect("the port is in use");
        let message = format!("{error:#}");
        assert!(message.contains("starting the network on"), "{message}");
        assert!(!config.world.dir.exists(), "the world was opened");
    }

    /// [`config`] with the EULA accepted in its server folder, for tests that start a server.
    fn accepted_config(dir: &Path) -> LaunchConfig {
        std::fs::write(dir.join("eula.txt"), "eula=true\n").unwrap();
        config(dir)
    }

    /// One RCON request and its single response packet.
    fn rcon_request(stream: &mut TcpStream, id: i32, kind: i32, body: &str) -> (i32, String) {
        use std::io::{Read, Write};
        stream
            .write_all(&plank_net::rcon::encode(id, kind, body))
            .unwrap();
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).unwrap();
        let mut rest = vec![0u8; usize::try_from(i32::from_le_bytes(header)).unwrap()];
        stream.read_exact(&mut rest).unwrap();
        let reply_id = i32::from_le_bytes(rest[0..4].try_into().unwrap());
        let text = String::from_utf8(rest[8..rest.len() - 2].to_vec()).unwrap();
        (reply_id, text)
    }

    #[test]
    fn a_list_that_cannot_be_read_stops_the_start_before_a_world_is_made() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("banned-ips.json")).unwrap();
        let Err(error) = launch(accepted_config(dir.path())) else {
            panic!("started without its bans");
        };
        assert!(
            format!("{error:#}").contains("banned-ips.json"),
            "{error:#}"
        );
        assert!(!dir.path().join("world").exists());
    }

    #[test]
    fn rcon_commands_reach_the_game_and_admin_files_are_written() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let config = LaunchConfig {
            rcon: Some(RconSettings {
                bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                password: "pw".to_owned(),
            }),
            ..accepted_config(dir.path())
        };
        let running = launch(config).expect("launch");
        let addr = running.rcon_addr().expect("RCON runs");
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        assert_eq!(rcon_request(&mut stream, 1, 3, "pw"), (1, String::new()));
        let (id, text) = rcon_request(&mut stream, 2, 2, "list");
        assert_eq!(id, 2);
        assert!(!text.is_empty(), "the game loop answers every command");
        running.shutdown();
        for name in [
            "ops.json",
            "whitelist.json",
            "banned-players.json",
            "banned-ips.json",
        ] {
            let text = std::fs::read_to_string(dir.path().join(name)).unwrap();
            assert_eq!(text, "[]", "{name}");
        }
    }

    /// Drops every storage completion.
    struct DropCompletions;

    impl IoCompletionSink for DropCompletions {
        fn complete(&self, _completion: plank_ports::IoCompletion) {}
    }

    /// Opens the world of `config` without pregeneration and shuts storage down again,
    /// returning the world values the server would start with.
    fn open_world_info(config: &LaunchConfig) -> WorldInfo {
        let cancel = Arc::new(AtomicBool::new(false));
        let setup = open_and_pregenerate(config, Arc::new(DropCompletions), &cancel, None)
            .unwrap()
            .unwrap();
        stop_storage(setup.storage.as_ref());
        setup.info
    }

    /// The setup of a new world hands the ring file of its cache folder to the generator,
    /// and the spawn search joins the prefetched positions and stores them: the file is
    /// there before any game tick or player.
    #[test]
    fn a_new_world_stores_its_ring_positions_during_setup() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let mut config = config(dir.path());
        config.mojang_cache = Some(cache.path().to_path_buf());
        config.world.level_type = "minecraft:single_biome_surface".to_owned();
        let early_rings = early_ring_prefetch(&config);
        assert!(early_rings.is_some());
        let cancel = Arc::new(AtomicBool::new(false));
        let setup = open_and_pregenerate(&config, Arc::new(DropCompletions), &cancel, early_rings)
            .unwrap()
            .unwrap();
        let stored = cache.path().join("ring_positions.bin").is_file();
        stop_storage(setup.storage.as_ref());
        assert!(stored, "no ring file after the world setup");
    }

    /// A generator given prefetched positions starts no ring thread of its own (the thread
    /// would hold a second reference to it); without them it starts one, which stores what
    /// it finds with nothing generated.
    #[test]
    fn only_a_generator_without_prefetched_rings_starts_the_ring_thread() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn RingStore> = Arc::new(RingFile::in_cache(dir.path()));
        let noise = |biome_source| StoredGenerator::Noise {
            settings: Some("minecraft:overworld".to_owned()),
            biome_source,
            generate_structures: true,
        };

        // The multi-noise search takes long in a test build: a thread joining it would
        // still be alive when the references are counted.
        let preset = StoredBiomeSource::MultiNoise {
            preset: Some("minecraft:overworld".to_owned()),
        };
        let biomes = stored_biome_source(&preset).unwrap();
        let prefetched = prefetch_rings(1, "minecraft:overworld", biomes).unwrap();
        let generator = choose_generator_with_prefetched(
            &noise(preset),
            overworld,
            1,
            0,
            Some(prefetched),
            Some(Arc::clone(&store)),
        );
        assert_eq!(
            Arc::strong_count(&generator),
            1,
            "a ring thread was started"
        );

        let plains = StoredBiomeSource::Fixed {
            biome: "minecraft:plains".to_owned(),
        };
        let _generator =
            choose_generator_with_prefetched(&noise(plains), overworld, 1, 0, None, Some(store));
        let file = dir.path().join("ring_positions.bin");
        let deadline = Instant::now() + Duration::from_secs(120);
        while !file.is_file() {
            assert!(Instant::now() < deadline, "no ring thread stored the file");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_new_world_takes_the_searched_spawn_and_keeps_it() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(dir.path());
        config.settings.seed = 1_234_567_890;
        config.world.level_type = "minecraft:normal".to_owned();
        let created = open_world_info(&config);
        assert!(created.created);
        // The jar's spawn for this seed (the spiral's first chunk is the origin chunk).
        assert_eq!(created.spawn.pos, BlockPos::new(0, 71, 0));
        let reopened = open_world_info(&config);
        assert!(!reopened.created);
        assert_eq!(reopened.spawn.pos, BlockPos::new(0, 71, 0));

        // A superflat world keeps vanilla's spawn on its top layer at the origin.
        let flat = tempfile::tempdir().unwrap();
        let flat = open_world_info(&super::tests::config(flat.path()));
        assert_eq!(flat.spawn.pos, BlockPos::new(0, -60, 0));
    }

    /// The seeds of [`SPAWNS`].
    const SPAWN_SEEDS: [i64; 3] = [0, 1_234_567_890, -777];

    /// The stored spawn of every preset for [`SPAWN_SEEDS`], the same in both versions,
    /// recorded from the server that built a throwaway generator for the placeholder.
    const SPAWNS: [(&str, [[i32; 3]; 3]); 7] = [
        ("minecraft:normal", [[-32, 69, 0], [0, 71, 0], [0, 81, 16]]),
        (
            "minecraft:large_biomes",
            [[-112, 73, -1040], [0, 125, 0], [0, 73, 0]],
        ),
        (
            "minecraft:amplified",
            [[-32, 72, 0], [11, 70, 15], [0, 90, 16]],
        ),
        (
            "minecraft:single_biome_surface",
            [[-32, 65, 0], [0, 64, 0], [0, 72, 16]],
        ),
        ("minecraft:flat", [[0, -60, 0]; 3]),
        ("minecraft:flat_all_dimensions", [[0, 4, 0]; 3]),
        ("minecraft:debug_all_block_states", [[0, 80, 0]; 3]),
    ];

    fn overrides_path(config: &LaunchConfig) -> std::path::PathBuf {
        config
            .world
            .dir
            .join("dimensions/minecraft/overworld/data/paper/level_overrides.dat")
    }

    /// The `initialized` flag and spawn of `level.dat` (`backup`: `level.dat_old`).
    fn level_mark(config: &LaunchConfig, backup: bool) -> (bool, Vec<i32>) {
        let name = if backup { "level.dat_old" } else { "level.dat" };
        let root = plank_anvil::nbt_file::read_gzip_nbt(&config.world.dir.join(name))
            .unwrap()
            .unwrap();
        let data = root.compound("Data").unwrap();
        let pos = data.compound("spawn").and_then(|s| s.int_array("pos"));
        (data.boolean("initialized").unwrap(), pos.unwrap().to_vec())
    }

    /// The same of the overworld's `paper/level_overrides`.
    fn overrides_mark(config: &LaunchConfig) -> (bool, Vec<i32>) {
        let root = plank_anvil::nbt_file::read_gzip_nbt(&overrides_path(config))
            .unwrap()
            .unwrap();
        let data = root.compound("data").unwrap();
        let pos = data.compound("spawn").and_then(|s| s.int_array("pos"));
        (data.boolean("initialized").unwrap(), pos.unwrap().to_vec())
    }

    /// Sets the flag and spawn of one stored file, as a hand edit would.
    macro_rules! set_mark {
        ($path:expr, $section:literal, $initialized:expr, $pos:expr) => {{
            let path = $path;
            let mut root = plank_anvil::nbt_file::read_gzip_nbt(&path)
                .unwrap()
                .unwrap();
            let data = root.compound_entry($section);
            data.insert("initialized", $initialized);
            data.compound_entry("spawn").insert("pos", $pos.to_vec());
            let bytes = plank_anvil::nbt_file::encode_gzip_nbt(&root).unwrap();
            std::fs::write(&path, bytes).unwrap();
        }};
    }

    fn spawn_config(
        dir: &Path,
        version: plank_data::GameVersion,
        level_type: &str,
        seed: i64,
    ) -> LaunchConfig {
        let mut config = config(dir);
        config.settings.game_version = version;
        config.settings.seed = seed;
        config.world.level_type = level_type.to_owned();
        config
    }

    /// A first start that ends where a killed one would: before the spawn search.
    fn stop_before_search(config: &LaunchConfig) {
        STOP_BEFORE_SPAWN_SEARCH.set(true);
        let cancel = Arc::new(AtomicBool::new(false));
        let setup = open_and_pregenerate(config, Arc::new(DropCompletions), &cancel, None);
        assert!(setup.unwrap().is_none());
    }

    /// The spawn a finished start of a new world stores: in the values the server starts
    /// with, in both stored files with the world marked initialised, and as a second start
    /// reads it back.
    fn stored_spawn(version: plank_data::GameVersion, level_type: &str, seed: i64) -> [i32; 3] {
        plank_data::game_data::with_version(version, || {
            let dir = tempfile::tempdir().unwrap();
            let config = spawn_config(dir.path(), version, level_type, seed);
            let created = open_world_info(&config);
            assert!(created.created && created.initialized);
            let pos = created.spawn.pos;
            let stored = (true, vec![pos.x, pos.y, pos.z]);
            assert_eq!(level_mark(&config, false), stored, "{level_type} {seed}");
            assert_eq!(overrides_mark(&config), stored, "{level_type} {seed}");
            let reopened = open_world_info(&config);
            assert!(!reopened.created && reopened.initialized);
            assert_eq!(reopened.spawn.pos, pos, "{level_type} {seed}");
            [pos.x, pos.y, pos.z]
        })
    }

    fn assert_stored_spawns(version: plank_data::GameVersion) {
        plank_mojang::testing::install_templates().expect("official server jar");
        let actual = SPAWNS.map(|(level_type, _)| {
            let spawns = SPAWN_SEEDS.map(|seed| stored_spawn(version, level_type, seed));
            (level_type, spawns)
        });
        assert_eq!(actual, SPAWNS);
    }

    #[test]
    fn new_worlds_store_the_same_spawn_in_26_3() {
        assert_stored_spawns(plank_data::GameVersion::V26_3);
    }

    #[test]
    fn new_worlds_store_the_same_spawn_in_26_4() {
        assert_stored_spawns(plank_data::GameVersion::V26_4);
    }

    /// A start killed before its spawn search: the next start searches and stores what an
    /// undisturbed first start stores.
    fn assert_resumed_spawns(version: plank_data::GameVersion) {
        plank_mojang::testing::install_templates().expect("official server jar");
        // Preset, index into SPAWN_SEEDS, placeholder height.
        for (level_type, seed, placeholder) in [
            ("minecraft:normal", 0, 64),
            ("minecraft:normal", 1, 64),
            ("minecraft:large_biomes", 2, 64),
            ("minecraft:amplified", 2, 64),
            ("minecraft:flat", 1, -60),
            ("minecraft:debug_all_block_states", 1, 80),
        ] {
            let expected = SPAWNS.iter().find(|(id, _)| *id == level_type).unwrap().1[seed];
            let seed = SPAWN_SEEDS[seed];
            plank_data::game_data::with_version(version, || {
                let dir = tempfile::tempdir().unwrap();
                let config = spawn_config(dir.path(), version, level_type, seed);
                stop_before_search(&config);
                let half_made = (false, vec![0, placeholder, 0]);
                assert_eq!(level_mark(&config, false), half_made, "{level_type} {seed}");
                assert_eq!(overrides_mark(&config), half_made, "{level_type} {seed}");
                // An existing world: no ring prefetch from the launch settings.
                assert!(early_ring_prefetch(&config).is_none());

                let resumed = open_world_info(&config);
                assert!(!resumed.created && resumed.initialized);
                let pos = resumed.spawn.pos;
                assert_eq!([pos.x, pos.y, pos.z], expected, "{level_type} {seed}");
                let found = (true, expected.to_vec());
                assert_eq!(level_mark(&config, false), found);
                assert_eq!(overrides_mark(&config), found);
                assert_eq!(level_mark(&config, true), half_made);
            });
        }
    }

    #[test]
    fn a_killed_first_start_finds_the_same_spawn_later_in_26_3() {
        assert_resumed_spawns(plank_data::GameVersion::V26_3);
    }

    #[test]
    fn a_killed_first_start_finds_the_same_spawn_later_in_26_4() {
        assert_resumed_spawns(plank_data::GameVersion::V26_4);
    }

    /// The ring file of the cache folder `cache`, once it is there: a background thread
    /// may still be writing it.
    fn ring_file_of(cache: &Path) -> Vec<u8> {
        let file = cache.join("ring_positions.bin");
        let deadline = Instant::now() + Duration::from_secs(300);
        while !file.is_file() {
            assert!(Instant::now() < deadline, "no ring file in {cache:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::read(file).unwrap()
    }

    /// A first start killed before the spawn search is followed by the start of an existing
    /// world: no prefetch, the ring thread searches or reads the stored file, and the spawn
    /// search runs beside it. With and without a stored file, spawn and ring positions are
    /// those of an undisturbed first start.
    fn assert_resumed_rings(version: plank_data::GameVersion) {
        plank_mojang::testing::install_templates().expect("official server jar");
        let seed = SPAWN_SEEDS[1];
        let expected = SPAWNS[0].1[1];
        assert_eq!(SPAWNS[0].0, "minecraft:normal");
        plank_data::game_data::with_version(version, || {
            // Every start gets its own cache folder, so no thread of an earlier one writes
            // into it.
            let caches: [tempfile::TempDir; 4] =
                std::array::from_fn(|_| tempfile::tempdir().unwrap());
            let config_in = |dir: &Path, cache: &tempfile::TempDir| {
                let mut config = spawn_config(dir, version, "minecraft:normal", seed);
                config.mojang_cache = Some(cache.path().to_path_buf());
                config
            };

            let undisturbed = tempfile::tempdir().unwrap();
            let config = config_in(undisturbed.path(), &caches[0]);
            let early_rings = early_ring_prefetch(&config);
            assert!(early_rings.is_some());
            let cancel = Arc::new(AtomicBool::new(false));
            let setup =
                open_and_pregenerate(&config, Arc::new(DropCompletions), &cancel, early_rings)
                    .unwrap()
                    .unwrap();
            stop_storage(setup.storage.as_ref());
            let pos = setup.info.spawn.pos;
            assert_eq!([pos.x, pos.y, pos.z], expected);
            let rings = ring_file_of(caches[0].path());

            for stored in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                stop_before_search(&config_in(dir.path(), &caches[1]));
                let cache = &caches[if stored { 3 } else { 2 }];
                if stored {
                    std::fs::write(cache.path().join("ring_positions.bin"), &rings).unwrap();
                }
                let config = config_in(dir.path(), cache);
                assert!(early_ring_prefetch(&config).is_none());
                let resumed = open_world_info(&config);
                assert!(!resumed.created && resumed.initialized);
                let pos = resumed.spawn.pos;
                assert_eq!([pos.x, pos.y, pos.z], expected, "stored file: {stored}");
                assert_eq!(ring_file_of(cache.path()), rings, "stored file: {stored}");
            }
        });
    }

    #[test]
    fn a_killed_first_start_finds_the_same_rings_later_in_26_3() {
        assert_resumed_rings(plank_data::GameVersion::V26_3);
    }

    #[test]
    fn a_killed_first_start_finds_the_same_rings_later_in_26_4() {
        assert_resumed_rings(plank_data::GameVersion::V26_4);
    }

    #[test]
    fn only_an_uninitialized_world_with_an_unsearched_spawn_is_searched() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let dir = tempfile::tempdir().unwrap();
                let config = spawn_config(dir.path(), version, "minecraft:flat", 1);
                open_world_info(&config);
                let start = |initialized: bool, pos: [i32; 3]| {
                    set_mark!(config.world.dir.join("level.dat"), "Data", initialized, pos);
                    set_mark!(overrides_path(&config), "data", initialized, pos);
                    let spawn = open_world_info(&config).spawn.pos;
                    ([spawn.x, spawn.y, spawn.z], overrides_mark(&config))
                };
                let kept = |initialized: bool, pos: [i32; 3]| (pos, (initialized, pos.to_vec()));
                let searched = ([0, -60, 0], (true, vec![0, -60, 0]));

                // Initialised: whatever the spawn.
                assert_eq!(start(true, [5, 90, 5]), kept(true, [5, 90, 5]));
                assert_eq!(start(true, [0, 0, 0]), kept(true, [0, 0, 0]));
                // Not initialised, but a spawn that may be in use (the official server
                // would search these again; Plank never moves them).
                for by_hand in [[5, -60, 0], [0, -60, 5], [0, 90, 0]] {
                    assert_eq!(start(false, by_hand), kept(false, by_hand));
                }
                // Not initialised and unsearched: as the official server and Paper write
                // it, and as Plank does.
                assert_eq!(start(false, [0, 0, 0]), searched);
                assert_eq!(start(false, [0, -60, 0]), searched);
            });
        }
    }

    /// Turns a world this test created into a vanilla-layout one: the generator settings at
    /// the root, no Paper data, and `level.dat` with the given spawn and flag.
    fn make_vanilla(config: &LaunchConfig, dimension: &str, pos: [i32; 3], initialized: bool) {
        let world = &config.world.dir;
        let settings = "data/minecraft/world_gen_settings.dat";
        std::fs::create_dir_all(world.join("data/minecraft")).unwrap();
        std::fs::copy(
            world.join("dimensions/minecraft/overworld").join(settings),
            world.join(settings),
        )
        .unwrap();
        std::fs::remove_dir_all(world.join("dimensions")).unwrap();
        let path = world.join("level.dat");
        let mut root = plank_anvil::nbt_file::read_gzip_nbt(&path)
            .unwrap()
            .unwrap();
        let data = root.compound_entry("Data");
        // A vanilla world has no key of Paper's; a created Plank world does.
        data.remove("paperSpawnDimension");
        data.insert("initialized", initialized);
        let spawn = data.compound_entry("spawn");
        spawn.insert("dimension", dimension);
        spawn.insert("pos", pos.to_vec());
        let bytes = plank_anvil::nbt_file::encode_gzip_nbt(&root).unwrap();
        std::fs::write(&path, bytes).unwrap();
    }

    /// Runs `check` on a new flat world folder turned into a vanilla-layout one, in both
    /// versions.
    fn with_vanilla_world(
        dimension: &str,
        pos: [i32; 3],
        initialized: bool,
        check: impl Fn(&LaunchConfig),
    ) {
        plank_mojang::testing::install_templates().expect("official server jar");
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let dir = tempfile::tempdir().unwrap();
                let config = spawn_config(dir.path(), version, "minecraft:flat", 1);
                stop_before_search(&config);
                make_vanilla(&config, dimension, pos, initialized);
                check(&config);
            });
        }
    }

    /// Official server and Paper: the server spawn stays in the nether or the end (Paper
    /// searches the other levels' own spawns, which leaves the server spawn alone). Plank
    /// searches nothing.
    ///
    /// Only the coordinates and the flag are pinned: the level Plank reads for such a spawn
    /// is a separate, known fault of the import.
    #[test]
    fn an_imported_world_with_a_spawn_outside_the_overworld_keeps_it() {
        for dimension in ["minecraft:the_nether", "minecraft:the_end"] {
            // The second position is also the value an unsearched flat world holds.
            for pos in [[10, 70, 10], [0, -60, 0]] {
                with_vanilla_world(dimension, pos, true, |config| {
                    for _ in 0..2 {
                        let spawn = open_world_info(config).spawn.pos;
                        assert_eq!([spawn.x, spawn.y, spawn.z], pos, "{dimension}");
                        assert!(!overrides_mark(config).0, "{dimension}");
                    }
                });
            }
        }
    }

    /// Starts a server on `config`, runs one console command and stops it.
    fn run_server_command(mut config: LaunchConfig, command: &str) {
        let dir = config.admin_dir.clone().unwrap();
        std::fs::write(dir.join("eula.txt"), "eula=true\n").unwrap();
        // `launch` takes the game version from `plank.toml`'s settings.
        config.plank.world.game_version = config.settings.game_version;
        config.rcon = Some(RconSettings {
            bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            password: "pw".to_owned(),
        });
        let running = launch(config).expect("launch");
        let addr = running.rcon_addr().expect("RCON runs");
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        rcon_request(&mut stream, 1, 3, "pw");
        rcon_request(&mut stream, 2, 2, command);
        running.shutdown();
    }

    /// An imported world whose administrator moves the spawn to the overworld before the
    /// second start; the console's own level is the spawn's, so the command names the
    /// overworld. The save marks the overworld initialised: Paper would otherwise search it
    /// when it opens the world and replace the place just set.
    /// One version per test: a launched server fixes the process's game version.
    fn assert_setworldspawn_is_kept(version: plank_data::GameVersion) {
        plank_mojang::testing::install_templates().expect("official server jar");
        for admin in [[100, 80, 100], [0, 80, 0]] {
            plank_data::game_data::with_version(version, || {
                let dir = tempfile::tempdir().unwrap();
                let fresh = || spawn_config(dir.path(), version, "minecraft:flat", 1);
                let config = fresh();
                stop_before_search(&config);
                make_vanilla(&config, "minecraft:the_nether", [10, 70, 10], true);
                let [x, y, z] = admin;
                let command =
                    format!("execute in minecraft:overworld run setworldspawn {x} {y} {z}");
                run_server_command(fresh(), &command);
                assert_eq!(overrides_mark(&config), (true, admin.to_vec()));

                let spawn = open_world_info(&config).spawn.pos;
                assert_eq!([spawn.x, spawn.y, spawn.z], admin);
                assert_eq!(overrides_mark(&config), (true, admin.to_vec()));
            });
        }
    }

    #[test]
    fn a_spawn_moved_by_setworldspawn_is_kept_by_the_next_start_in_26_3() {
        assert_setworldspawn_is_kept(plank_data::GameVersion::V26_3);
    }

    #[test]
    fn a_spawn_moved_by_setworldspawn_is_kept_by_the_next_start_in_26_4() {
        assert_setworldspawn_is_kept(plank_data::GameVersion::V26_4);
    }

    /// A world that arrives not initialised but with a real spawn. The official server and
    /// Paper search it again and replace the spawn; Plank keeps it.
    #[test]
    fn an_uninitialized_world_with_a_real_spawn_keeps_it() {
        with_vanilla_world("minecraft:overworld", [200, 70, -30], false, |config| {
            let spawn = open_world_info(config).spawn.pos;
            assert_eq!(spawn, BlockPos::new(200, 70, -30));
            assert_eq!(overrides_mark(config), (false, vec![200, 70, -30]));
        });
    }

    /// A first start of the official server or Paper that never finished: `(0, 0, 0)` and
    /// false. All three search.
    #[test]
    fn a_half_made_vanilla_or_paper_world_is_searched() {
        with_vanilla_world("minecraft:overworld", [0, 0, 0], false, |config| {
            let spawn = open_world_info(config).spawn.pos;
            assert_eq!(spawn, BlockPos::new(0, -60, 0));
            assert_eq!(overrides_mark(config), (true, vec![0, -60, 0]));
        });
    }

    #[test]
    fn a_world_that_cannot_be_searched_keeps_its_spawn_and_its_mark() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let config = spawn_config(
            dir.path(),
            plank_data::GameVersion::default(),
            "minecraft:flat",
            1,
        );
        stop_before_search(&config);
        let settings = config
            .world
            .dir
            .join("dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat");
        let mut root = plank_anvil::nbt_file::read_gzip_nbt(&settings)
            .unwrap()
            .unwrap();
        root.compound_entry("data")
            .compound_entry("dimensions")
            .compound_entry("minecraft:overworld")
            .compound_entry("generator")
            .insert("type", "example:unknown");
        let bytes = plank_anvil::nbt_file::encode_gzip_nbt(&root).unwrap();
        std::fs::write(&settings, bytes).unwrap();
        let by_hand = [5, 90, 5];
        set_mark!(config.world.dir.join("level.dat"), "Data", false, by_hand);
        set_mark!(overrides_path(&config), "data", false, by_hand);

        let info = open_world_info(&config);
        assert!(!info.initialized);
        assert_eq!(info.spawn.pos, BlockPos::new(5, 90, 5));
        assert_eq!(overrides_mark(&config), (false, by_hand.to_vec()));
        assert_eq!(level_mark(&config, false), (false, by_hand.to_vec()));
    }

    /// A new noise world builds one generator per dimension and none for the placeholder.
    #[test]
    fn a_new_noise_world_builds_no_second_generator() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for level_type in [
            "minecraft:normal",
            "minecraft:large_biomes",
            "minecraft:amplified",
            "minecraft:single_biome_surface",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut config = config(dir.path());
            config.world.level_type = level_type.to_owned();
            BUILT_BIOMES.take();
            open_world_info(&config);
            // The overworld, the nether and the end.
            assert_eq!(BUILT_BIOMES.take().len(), 3, "{level_type}");
        }
    }

    #[test]
    fn server_ip_hostname_binds_the_resolved_loopback_not_every_interface() {
        // Vanilla resolves `server-ip` as a host name (`InetAddress.getByName`): `localhost`
        // binds loopback only, never every interface.
        let mut props = Properties::default();
        props.set("server-ip", "localhost");
        let config = LaunchConfig::from_properties(
            &ServerProperties::from_properties(&props).unwrap(),
            None,
            Path::new("srv"),
        )
        .unwrap();
        assert!(
            config.net.bind.ip().is_loopback(),
            "server-ip=localhost must bind loopback, got {}",
            config.net.bind.ip()
        );
    }

    #[test]
    fn bind_ip_resolution_matches_the_host_name_lookup() {
        let no_dns = |_: &str, _: u16| {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no such host",
            ))
        };
        let one = |_: &str, port: u16| {
            Ok(vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))].into_iter())
        };
        // Empty is every interface; a literal is itself (the resolver is not consulted).
        assert_eq!(
            resolve_bind_ip_with("", no_dns).unwrap(),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        );
        assert_eq!(
            resolve_bind_ip_with("192.0.2.7", no_dns).unwrap(),
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7))
        );
        // A host name takes the resolver's first answer.
        assert_eq!(
            resolve_bind_ip_with("localhost", one).unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        assert!(resolve_bind_ip_with("256.256.256.256", no_dns).is_err());
    }

    #[test]
    fn host_name_resolution_prefers_ipv4_like_java() {
        use std::net::Ipv6Addr;
        // Java's InetAddress.getByName prefers IPv4 by default
        // (`java.net.preferIPv6Addresses=false`): when a name has both families, the first
        // IPv4 address wins, not the resolver's first answer.
        let both_v6_first = |_: &str, port: u16| {
            Ok(vec![
                SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            ]
            .into_iter())
        };
        assert_eq!(
            resolve_bind_ip_with("localhost", both_v6_first).unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            "a name with both families binds IPv4, as Java does by default"
        );
        let both_v4_first = |_: &str, port: u16| {
            Ok(vec![
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
                SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
            ]
            .into_iter())
        };
        assert_eq!(
            resolve_bind_ip_with("localhost", both_v4_first).unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        let only_v6 = |_: &str, port: u16| {
            Ok(vec![SocketAddr::from((Ipv6Addr::LOCALHOST, port))].into_iter())
        };
        assert_eq!(
            resolve_bind_ip_with("localhost", only_v6).unwrap(),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            "an IPv6-only name still resolves to its address"
        );
    }

    #[test]
    fn unresolvable_server_ip_refuses_the_start() {
        let mut props = Properties::default();
        props.set("server-ip", "256.256.256.256");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        assert!(LaunchConfig::from_properties(&parsed, None, Path::new("srv")).is_err());
    }

    #[test]
    fn unresolvable_rcon_ip_only_disables_rcon() {
        let mut props = Properties::default();
        props.set("enable-rcon", "true");
        props.set("rcon.password", "pw");
        props.set("rcon.ip", "256.256.256.256");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        let config = LaunchConfig::from_properties(&parsed, None, Path::new("srv")).unwrap();
        assert!(
            config.rcon.is_none(),
            "RCON alone is disabled, the server starts"
        );
    }

    #[test]
    fn rcon_properties() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut props = Properties::default();
        let parse = |props: &Properties| {
            LaunchConfig::from_properties(
                &ServerProperties::from_properties(props).unwrap(),
                None,
                Path::new("srv"),
            )
            .unwrap()
        };
        assert!(parse(&props).rcon.is_none());
        assert_eq!(parse(&props).admin_dir.as_deref(), Some(Path::new("srv")));
        props.set("enable-rcon", "true");
        props.set("rcon.password", "pw");
        props.set("rcon.port", "25580");
        let rcon = parse(&props).rcon.expect("enabled");
        assert_eq!(rcon.bind, SocketAddr::from((Ipv4Addr::UNSPECIFIED, 25580)));
        assert_eq!(rcon.password, "pw");
        // Without `rcon.ip` the remote console follows `server-ip`.
        props.set("server-ip", "127.0.0.1");
        assert_eq!(
            parse(&props).rcon.expect("enabled").bind,
            SocketAddr::from((Ipv4Addr::LOCALHOST, 25580))
        );
        // `rcon.ip` decides the RCON address, independently of `server-ip`.
        props.set("rcon.ip", "0.0.0.0");
        assert_eq!(
            parse(&props).rcon.expect("enabled").bind,
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 25580))
        );
        // An empty `rcon.ip` is all interfaces, not `server-ip`.
        props.set("rcon.ip", "");
        assert_eq!(
            parse(&props).rcon.expect("enabled").bind,
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 25580))
        );
        props.set("rcon.port", "0");
        assert!(parse(&props).rcon.is_none());
    }

    /// A free TCP port on the loopback interface (RCON refuses port 0).
    fn free_port() -> u16 {
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[test]
    fn rcon_listens_on_the_configured_address() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (rcon_ip, expected) in [
            ("127.0.0.1", IpAddr::V4(Ipv4Addr::LOCALHOST)),
            ("0.0.0.0", IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut props = Properties::default();
            props.set("enable-rcon", "true");
            props.set("rcon.password", "pw");
            props.set("rcon.port", &free_port().to_string());
            props.set("rcon.ip", rcon_ip);
            let rcon = LaunchConfig::from_properties(
                &ServerProperties::from_properties(&props).unwrap(),
                None,
                dir.path(),
            )
            .unwrap()
            .rcon
            .expect("RCON enabled");
            assert_eq!(rcon.bind.ip(), expected, "rcon.ip={rcon_ip}");
            let running = launch(LaunchConfig {
                rcon: Some(rcon),
                ..accepted_config(dir.path())
            })
            .expect("launch");
            let addr = running.rcon_addr().expect("RCON runs");
            assert_eq!(addr.ip(), expected, "rcon.ip={rcon_ip}");
            running.shutdown();
        }
    }

    fn overworld() -> &'static DimensionType {
        dimension_type("minecraft:overworld").unwrap()
    }

    #[test]
    fn stop_closes_the_listener_before_stopping_the_game() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let mut running = launch(accepted_config(dir.path())).expect("launch");
        let addr = running.local_addr();
        assert!(TcpStream::connect_timeout(&addr, Duration::from_secs(5)).is_ok());

        running.stop_accepting();
        // The accept loop has ended and dropped the listener, while the game still runs and
        // is not stopping yet: step 1 completes before step 2.
        assert!(
            TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_err(),
            "the listener must be closed once the accept loop stopped"
        );
        assert!(!running.server.is_stopping());
        assert!(
            running
                .game_thread
                .as_ref()
                .is_some_and(|game| !game.is_finished())
        );

        running.shutdown();
    }

    #[test]
    fn a_cancelled_start_returns_none_and_releases_the_lock() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let config = accepted_config(dir.path());
        let world_dir = config.world.dir.clone();
        let cancel = Arc::new(AtomicBool::new(true));
        assert!(launch_cancellable(config, cancel).unwrap().is_none());
        // The world was created (and is valid), and nothing holds its lock any more.
        assert!(world_dir.join("level.dat").is_file());
        drop(plank_anvil::SessionLock::acquire(&world_dir).expect("lock released"));
    }

    #[test]
    fn a_start_without_an_accepted_eula_downloads_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let config = LaunchConfig {
            mojang_cache: Some(cache.path().to_path_buf()),
            ..config(dir.path())
        };
        let error = launch(config).err().expect("the server must not start");
        assert!(eula::not_accepted(&error), "{error:#}");
        assert!(!dir.path().join("world").exists(), "the world was opened");
        assert_eq!(
            std::fs::read_dir(cache.path()).unwrap().count(),
            0,
            "the official server jar was requested before the EULA was accepted"
        );
    }

    #[test]
    fn a_start_without_an_accepted_eula_opens_no_world() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let error = launch(config(dir.path()))
            .err()
            .expect("the server must not start");
        assert!(eula::not_accepted(&error), "{error:#}");
        assert!(!dir.path().join("world").exists(), "the world was opened");
    }

    /// The log of the warnings about a server folder holding `files`, loaded as a start does.
    fn ignored_log(files: &[(&str, &str)]) -> String {
        ignored_log_on(files, None)
    }

    /// [`ignored_log`] of a start that may name a port on the command line.
    fn ignored_log_on(files: &[(&str, &str)], port: Option<u16>) -> String {
        #[derive(Clone, Default)]
        struct Text(Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Text {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let mut config = LaunchConfig::load(dir.path()).unwrap();
        if let Some(port) = port {
            config.net.bind.set_port(port);
        }
        let log = Text::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || report_ignored_settings(&config));
        let bytes = log.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    /// New files, and the two that Paper writes and Plank does not, say nothing.
    #[test]
    fn a_default_server_folder_warns_about_nothing() {
        let commands = "command-block-overrides: []\nignore-vanilla-permissions: false\n\
                        aliases:\n  icanhasbukkit:\n    - \"version $1-\"\n";
        let help = "# command-topics-in-master-index: true\n# general-topics:\n";
        assert_eq!(ignored_log(&[]), "");
        assert_eq!(
            ignored_log(&[("commands.yml", commands), ("help.yml", help)]),
            ""
        );
        let index = "command-topics-in-master-index: true\n";
        assert_eq!(ignored_log(&[("help.yml", index)]), "");
    }

    #[test]
    fn a_help_index_without_the_command_topics_is_named() {
        let text = "command-topics-in-master-index: false\n";
        let log = ignored_log(&[("help.yml", text)]);
        assert!(
            log.contains("help.yml: command-topics-in-master-index: /help does not use it"),
            "{log}"
        );
    }

    #[test]
    fn an_empty_allow_nether_is_warned_about() {
        let log = ignored_log(&[("server.properties", "allow-nether=\n")]);
        assert!(
            log.contains("allow-nether: \"\" is not true or false, so it counts as false"),
            "{log}"
        );
    }

    #[test]
    fn a_value_that_may_be_a_secret_is_not_quoted() {
        let log = ignored_log(&[(
            "server.properties",
            "rcon.port=25575\\\nrcon.password=hunter2\nmax-players=Token-hunter2\n\
             view-distance=mySECRET-hunter2\n",
        )]);
        for key in ["rcon.port", "max-players", "view-distance"] {
            let line = format!("{key}: the value is not a whole number");
            assert!(log.contains(&line), "{line}: {log}");
        }
        assert!(!log.contains("hunter2"), "{log}");
    }

    #[test]
    fn a_port_of_the_command_line_is_not_contradicted() {
        let files = [("server.properties", "server-port=here\n")];
        let log = ignored_log(&files);
        assert!(log.contains("server-port: \"here\""), "{log}");
        assert_eq!(ignored_log_on(&files, Some(25570)), "");
    }

    #[test]
    fn a_number_past_64_bits_is_out_of_range() {
        let text = "max-players=99999999999999999999\n";
        let log = ignored_log(&[("server.properties", text)]);
        assert!(
            log.contains("\"99999999999999999999\" is out of range, so 20 is used"),
            "{log}"
        );
    }

    #[test]
    fn only_the_first_twenty_keys_of_a_file_are_named() {
        let aliases = (0..23).map(|number| format!("  alias{number}:\n    - \"help\"\n"));
        let text = format!("aliases:\n{}", aliases.collect::<String>());
        let log = ignored_log(&[("commands.yml", &text)]);
        assert!(
            log.contains("aliases.alias19 and 3 more: the alias is an unknown command"),
            "{log}"
        );
        assert!(!log.contains("alias20"), "{log}");
    }

    #[test]
    fn keys_of_server_properties_without_effect_are_named_without_values() {
        let log = ignored_log(&[(
            "server.properties",
            "enable-query=true\nquery.port=25570\nrate-limit=300\n\
             enable-code-of-conduct=true\ntext-filtering-config=hunter2-config\n\
             text-filtering-version=1\nmanagement-server-enabled=true\n\
             management-server-port=8080\nmanagement-server-secret=hunter2-secret\n\
             management-server-tls-keystore-password=hunter2-password\n\
             status-heartbeat-interval=5\nenable-jmx-monitoring=true\n\
             initial-disabled-packs=hunter2-packs\ndebug=true\n\
             announce-player-achievements=false\n",
        )]);
        for key in [
            "enable-query",
            "query.port",
            "rate-limit",
            "enable-code-of-conduct",
            "text-filtering-config",
            "text-filtering-version",
            "management-server-enabled",
            "management-server-port",
            "management-server-tls-keystore-password",
            "status-heartbeat-interval",
            "enable-jmx-monitoring",
            "initial-disabled-packs",
            "debug",
            "announce-player-achievements",
        ] {
            assert!(log.contains(key), "{key}: {log}");
        }
        assert!(log.contains("PLANK_LOG"), "{log}");
        assert!(!log.contains("hunter2"), "a value was printed: {log}");
        // One line for the file, after the heading.
        assert_eq!(log.matches("server.properties").count(), 1, "{log}");
    }

    /// A key that only matters with another one says nothing while that one is off.
    #[test]
    fn keys_of_a_function_that_is_off_say_nothing() {
        let text = "query.port=25570\nmanagement-server-port=8080\ntext-filtering-version=1\n\
                    use-native-transport=false\nsync-chunk-writes=false\n\
                    function-permission-level=4\nenable-legacy-status=false\n";
        assert_eq!(ignored_log(&[("server.properties", text)]), "");
    }

    #[test]
    fn values_of_server_properties_that_are_not_taken_as_written_are_warned_about() {
        let log = ignored_log(&[(
            "server.properties",
            "white-list=yes\nmax-players=5O\nview-distance=64\nsimulation-distance=1\n\
             op-permission-level=9\ngamemode=creativ\ndifficulty=7\n\
             motd=unchanged\nallow-nether=TRUE\nspawn-protection=\\u001b[31m\n",
        )]);
        for line in [
            "white-list: \"yes\" is not true or false, so it counts as false",
            "max-players: \"5O\" is not a whole number, so 20 is used",
            "view-distance: \"64\" is out of range, so 32 is used",
            "simulation-distance: \"1\" is out of range, so 2 is used",
            "op-permission-level: \"9\" is out of range, so 4 is used",
            "gamemode: \"creativ\" is not a game mode, so survival is used",
            "difficulty: \"7\" is not a difficulty, so",
            "allow-nether: \"TRUE\" is not true or false",
            "spawn-protection: \" [31m\" is not a whole number, so 16 is used",
        ] {
            assert!(log.contains(line), "{line}: {log}");
        }
        assert!(!log.contains('\u{1b}'), "{log:?}");
        assert_eq!(log.lines().count(), 9, "{log}");
    }

    #[test]
    fn the_other_files_that_are_not_read_are_named() {
        let log = ignored_log(&[
            (
                "commands.yml",
                "command-block-overrides: [\"*\"]\nignore-vanilla-permissions: true\n\
                 aliases:\n  spawn:\n    - \"tp $1-\"\n  icanhasbukkit:\n    - \"version $1-\"\n",
            ),
            (
                "help.yml",
                "general-topics:\n  Rules:\n    shortText: Rules\n",
            ),
            (
                "paper.yml",
                "config-version: 20\nsettings:\n  unsupported-settings:\n    \
                 allow-headless-pistons: true\n",
            ),
            (
                "bukkit.yml",
                "settings:\n  compatibility:\n    enum-compatibility-mode: true\n",
            ),
            ("plugins/a.jar", ""),
            ("plugins/b.jar", ""),
            ("plugins/readme.txt", ""),
        ]);
        for part in [
            "commands.yml: aliases.spawn: the alias is an unknown command; \
             command-block-overrides, ignore-vanilla-permissions: not applied",
            "help.yml: general-topics",
            "paper.yml: every setting but the proxy settings: not applied",
            "bukkit.yml: settings.compatibility.enum-compatibility-mode",
            "Plank runs no plugins yet: 2 jar file(s)",
        ] {
            assert!(log.contains(part), "{part}: {log}");
        }
        assert!(!log.contains("icanhasbukkit"), "{log}");
    }

    /// A hang check switched off, and Paper's key for it.
    #[test]
    fn the_hang_check_says_which_key_counts() {
        let off = ignored_log(&[("server.properties", "max-tick-time=-1\n")]);
        assert!(off.contains("max-tick-time is 0 or less"), "{off}");
        let spigot = "settings:\n  timeout-time: 120\n";
        let changed = ignored_log(&[("spigot.yml", spigot)]);
        assert!(
            changed.contains("settings.timeout-time: set max-tick-time in server.properties"),
            "{changed}"
        );
        let followed = ignored_log(&[
            ("spigot.yml", spigot),
            ("server.properties", "max-tick-time=120000\n"),
        ]);
        assert_eq!(followed, "");
    }

    /// A server moved from Paper with a tuned `spigot.yml` gets one line for the file.
    #[test]
    fn a_tuned_spigot_file_is_one_line() {
        let log = ignored_log(&[(
            "spigot.yml",
            "settings:\n  timeout-time: 120\n  restart-on-crash: false\n  \
             netty-threads: 8\nworld-settings:\n  default:\n    mob-spawn-range: 6\n    \
             view-distance: 6\n    merge-radius:\n      item: 4.0\n      exp: 6.0\n    \
             entity-activation-range:\n      animals: 16\n      monsters: 24\n    \
             hopper-amount: 3\n",
        )]);
        assert_eq!(log.lines().count(), 2, "{log}");
        let line = "  spigot.yml: \
                    settings.timeout-time: set max-tick-time in server.properties, the key that \
                    counts; settings.restart-on-crash, settings.netty-threads, \
                    world-settings.default.mob-spawn-range, \
                    world-settings.default.merge-radius.item, \
                    world-settings.default.merge-radius.exp, \
                    world-settings.default.entity-activation-range.animals, \
                    world-settings.default.entity-activation-range.monsters, \
                    world-settings.default.hopper-amount: not applied; \
                    world-settings.default.view-distance: every world uses view-distance of \
                    server.properties";
        assert_eq!(log.lines().nth(1), Some(line), "{log}");
    }

    #[test]
    fn properties_map_onto_the_world_config() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let server_dir = Path::new("srv");
        let mut props = Properties::default();
        props.set("level-name", "my world");
        props.set("level-type", "minecraft:flat");
        props.set("generator-settings", r#"{"layers":[]}"#);
        props.set("region-file-compression", "lz4");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        let config = LaunchConfig::from_properties(&parsed, None, server_dir).unwrap();
        assert_eq!(config.world.dir, server_dir.join("my world"));
        assert_eq!(config.world.level_name, "my world");
        assert_eq!(config.world.level_type, "minecraft:flat");
        assert_eq!(config.world.generator_settings, r#"{"layers":[]}"#);
        assert_eq!(config.world.compression, RegionCompression::Lz4);
        // Vanilla prepares no spawn chunks: pregeneration is off unless asked for.
        assert_eq!(config.world.pregen_radius, 0);
        assert_eq!(config.world.io_threads, default_io_threads());
        assert_eq!(config.world.pregen_threads, default_pregen_threads());

        props.set("plank-pregen-radius", "4");
        props.set("region-file-compression", "bogus");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        let config = LaunchConfig::from_properties(&parsed, None, server_dir).unwrap();
        assert_eq!(config.world.pregen_radius, 4);
        assert_eq!(config.world.compression, RegionCompression::Zlib);
    }

    /// The MOTD goes through the legacy section parser like Paper's `setMotd`: a colour code
    /// becomes a component style, not literal text.
    #[test]
    fn the_motd_is_parsed_as_legacy_section_text() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut props = Properties::default();
        props.set("motd", "§aHello §lWorld");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        let config = LaunchConfig::from_properties(&parsed, None, Path::new("srv")).unwrap();
        let motd = &config.settings.motd;
        assert_eq!(motd.to_plain_string(), "Hello World");
        let json = motd.to_json().to_string();
        assert!(json.contains("\"color\":\"green\""), "{json}");
        assert!(json.contains("\"bold\":true"), "{json}");
    }

    fn plank_config(velocity: (bool, bool, &str), bungee: (bool, bool)) -> PlankConfig {
        PlankConfig {
            proxies: ProxiesConfig {
                proxy_protocol: false,
                velocity: VelocityConfig {
                    enabled: velocity.0,
                    online_mode: velocity.1,
                    secret: velocity.2.to_owned(),
                },
                bungee_cord: BungeeConfig {
                    enabled: bungee.0,
                    online_mode: bungee.1,
                },
            },
            auth: plank_config::AuthConfig::default(),
            light: plank_config::LightConfig::default(),
            ticks: plank_config::TicksConfig::default(),
            levels: plank_config::LevelsConfig::default(),
            ..PlankConfig::default()
        }
    }

    #[test]
    fn from_properties_uses_the_default_plank_config() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let parsed = ServerProperties::from_properties(&Properties::default()).unwrap();
        let config = LaunchConfig::from_properties(&parsed, None, Path::new("srv")).unwrap();
        assert_eq!(config.plank, PlankConfig::default());
        assert_eq!(config.settings.proxy_online_mode, parsed.online_mode);
    }

    #[test]
    fn from_parts_maps_plank_transfer_keys_and_login_timeout() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut props = Properties::default();
        props.set("prevent-proxy-connections", "true");
        props.set("accepts-transfers", "TRUE");
        props.set("plank-max-connections", "7");
        props.set("plank-max-connections-per-ip", "3");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        let plank = plank_config((true, false, "secret"), (true, false));
        let config =
            LaunchConfig::from_parts(&parsed, None, Path::new("srv"), plank.clone()).unwrap();
        assert_eq!(config.plank, plank);
        assert!(config.net.prevent_proxy_connections);
        assert!(config.net.accepts_transfers);
        assert_eq!(config.net.login_timeout, Duration::from_secs(30));
        assert_eq!(config.net.login_timeout, DEFAULT_LOGIN_TIMEOUT);
        assert_eq!(config.net.max_connections, 7);
        assert_eq!(config.net.max_connections_per_ip, 3);
        let defaults = ServerProperties::from_properties(&Properties::default()).unwrap();
        let config = LaunchConfig::from_parts(&defaults, None, Path::new("srv"), plank).unwrap();
        assert_eq!(
            config.net.max_connections,
            plank_net::DEFAULT_MAX_CONNECTIONS
        );
        assert_eq!(
            config.net.max_connections_per_ip,
            plank_net::DEFAULT_MAX_CONNECTIONS_PER_IP
        );
        assert_eq!(config.settings.online_mode, parsed.online_mode);
        assert!(config.settings.proxy_online_mode);
    }

    #[test]
    fn proxy_online_mode_covers_online_and_proxy_combinations() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for online_mode in [false, true] {
            for bungee_enabled in [false, true] {
                for bungee_online in [false, true] {
                    for velocity_enabled in [false, true] {
                        for velocity_online in [false, true] {
                            for secret in ["", "secret"] {
                                let mut props = Properties::default();
                                props
                                    .set("online-mode", if online_mode { "true" } else { "false" });
                                let parsed = ServerProperties::from_properties(&props).unwrap();
                                let plank = plank_config(
                                    (velocity_enabled, velocity_online, secret),
                                    (bungee_enabled, bungee_online),
                                );
                                let config = LaunchConfig::from_parts(
                                    &parsed,
                                    None,
                                    Path::new("srv"),
                                    plank,
                                )
                                .unwrap();
                                let effective_velocity = velocity_enabled && !secret.is_empty();
                                let expected = online_mode
                                    || (bungee_enabled && bungee_online)
                                    || (effective_velocity && velocity_online);
                                assert_eq!(
                                    config.settings.proxy_online_mode,
                                    expected,
                                    "online={online_mode} bungee=({bungee_enabled},{bungee_online}) \
                                     velocity=({velocity_enabled},{velocity_online},secret={})",
                                    !secret.is_empty()
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn plank_toml_light_table_reaches_the_server_settings() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let config = LaunchConfig::load(dir.path()).unwrap();
        assert_eq!(config.settings.light, LightSettings::default());
        std::fs::write(
            dir.path().join("plank.toml"),
            "[light]\nchunks-per-tick = 8\nwrite-trusted = false\n",
        )
        .unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert_eq!(
            config.settings.light,
            LightSettings {
                chunks_per_tick: 8,
                write_trusted: false,
            }
        );
    }

    #[test]
    fn plank_toml_ticks_table_reaches_the_server_settings() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let config = LaunchConfig::load(dir.path()).unwrap();
        assert_eq!(config.settings.max_block_ticks, 65_536);
        assert_eq!(config.settings.max_fluid_ticks, 65_536);
        std::fs::write(
            dir.path().join("plank.toml"),
            "[ticks]
max-block-ticks = 9
max-fluid-ticks = 2
[command-blocks]
permissions-level = 1
",
        )
        .unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert_eq!(config.settings.max_block_ticks, 9);
        assert_eq!(config.settings.max_fluid_ticks, 2);
        assert_eq!(config.settings.command_block_permissions_level, 1);
        // Out-of-range levels clamp like `PermissionLevel.byId`.
        assert_eq!(command_block_level(-3), 0);
        assert_eq!(command_block_level(9), 4);
        // A config built in code that sets only `plank.ticks` starts like a loaded one.
        let mut config = LaunchConfig::load(dir.path()).unwrap();
        config.plank.ticks.max_block_ticks = std::num::NonZeroU32::new(5).unwrap();
        let config = apply_plank_settings(config);
        assert_eq!(config.settings.max_block_ticks, 5);
    }

    /// M12: `allow-nether` comes from `server.properties` and `allow-end` from `plank.toml`;
    /// either one off leaves its level out, as Paper's world loader does.
    #[test]
    fn the_level_switches_come_from_both_files() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let config = LaunchConfig::load(dir.path()).unwrap();
        assert!(config.world.allow_nether && config.world.allow_end);
        std::fs::write(dir.path().join("server.properties"), "allow-nether=false\n").unwrap();
        std::fs::write(
            dir.path().join("plank.toml"),
            "[levels]\nallow-end = false\n",
        )
        .unwrap();
        let config = LaunchConfig::load(dir.path()).unwrap();
        assert!(!config.world.allow_nether);
        assert!(!config.world.allow_end);
        assert!(!level_enabled(LevelId::NETHER, &config.world));
        assert!(!level_enabled(LevelId::END, &config.world));
        assert!(!level_enabled(LevelId::OVERWORLD, &config.world));
        assert!(level_enabled(LevelId(7), &config.world));
        // A config built in code that turns only `plank.levels.allow_end` off starts like a
        // loaded one.
        let mut config = LaunchConfig::load(tempfile::tempdir().unwrap().path()).unwrap();
        config.plank.levels.allow_end = false;
        let config = apply_plank_settings(config);
        assert!(!config.world.allow_end);
        assert!(config.world.allow_nether);
    }

    #[test]
    fn launch_takes_the_light_settings_from_the_plank_config() {
        plank_mojang::testing::install_templates().expect("official server jar");
        // A config built in code that sets only `plank.light` starts like a loaded one.
        let dir = tempfile::tempdir().unwrap();
        let mut config = LaunchConfig::load(dir.path()).unwrap();
        config.plank.light.write_trusted = false;
        config.plank.light.chunks_per_tick = 3;
        assert_eq!(config.settings.light, LightSettings::default());
        let config = apply_plank_settings(config);
        assert_eq!(
            config.settings.light,
            LightSettings {
                chunks_per_tick: 3,
                write_trusted: false,
            }
        );
    }

    #[test]
    fn load_reads_plank_toml_and_refuses_a_malformed_one() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let config = LaunchConfig::load(dir.path()).unwrap();
        assert_eq!(config.plank, PlankConfig::default());
        assert!(
            !dir.path().join("plank.toml").exists(),
            "a missing plank.toml must stay missing"
        );

        std::fs::write(
            dir.path().join("plank.toml"),
            "[proxies.velocity]\nenabled = true\nsecret = \"file-secret\"\n[auth]\n\
             discovery-url = \"https://example.invalid/discovery\"\n",
        )
        .unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert!(config.plank.proxies.velocity.enabled);
        assert_eq!(config.plank.proxies.velocity.secret, "file-secret");
        assert_eq!(
            config.plank.auth.discovery_url.as_deref(),
            Some("https://example.invalid/discovery")
        );

        std::fs::write(
            dir.path().join("plank.toml"),
            "[proxies.velocity]\nsurprise = true\n",
        )
        .unwrap();
        assert!(LaunchConfig::load_with_env(dir.path(), None, |_| None).is_err());
    }

    /// A PNG header: the signature, an IHDR chunk whose length field is `length` (13 in a
    /// real PNG), the type, the dimensions and the five remaining IHDR bytes (bit depth 8,
    /// truecolour with alpha, no compression, filter or interlace).
    fn png_header(length: u32, width: u32, height: u32) -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        bytes
    }

    #[test]
    fn only_a_64x64_icon_is_used_and_the_world_icon_is_the_fallback() {
        let dir = tempfile::tempdir().unwrap();
        // Neither file: no icon.
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert!(config.settings.favicon.is_none());
        // The world's icon.png is the fallback; a wrong size is refused.
        std::fs::create_dir_all(dir.path().join("world")).unwrap();
        std::fs::write(dir.path().join("world/icon.png"), png_header(13, 32, 32)).unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert!(
            config.settings.favicon.is_none(),
            "32x32 is not a server icon"
        );
        std::fs::write(dir.path().join("world/icon.png"), png_header(13, 64, 64)).unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert!(config.settings.favicon.is_some(), "the world icon is used");
        // server-icon.png wins over the world icon.
        std::fs::write(dir.path().join("server-icon.png"), png_header(13, 64, 64)).unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert!(config.settings.favicon.is_some());
        // A malformed server icon is refused, with no fallback to the world icon.
        std::fs::write(dir.path().join("server-icon.png"), b"not a png").unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert!(config.settings.favicon.is_none());
        // The dimension reader itself.
        assert_eq!(png_info(&png_header(13, 64, 64)), Ok((64, 64)));
        assert!(png_info(b"short").is_err());
    }

    #[test]
    fn a_malformed_png_header_is_not_advertised() {
        let dir = tempfile::tempdir().unwrap();
        // 64x64, but the IHDR chunk declares 12 payload bytes instead of the required 13.
        std::fs::write(dir.path().join("server-icon.png"), png_header(12, 64, 64)).unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert!(
            config.settings.favicon.is_none(),
            "the official parser refuses a 12-byte IHDR"
        );
    }

    #[test]
    fn only_a_64x64_png_is_advertised() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("server-icon.png"), png_header(13, 64, 64)).unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert!(config.settings.favicon.is_some());
        std::fs::write(dir.path().join("server-icon.png"), png_header(13, 32, 64)).unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert!(config.settings.favicon.is_none(), "32x64 is not an icon");
        std::fs::write(dir.path().join("server-icon.png"), b"not a png").unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert!(config.settings.favicon.is_none());
    }

    #[test]
    fn the_world_icon_is_the_fallback() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("world")).unwrap();
        std::fs::write(dir.path().join("world/icon.png"), png_header(13, 64, 64)).unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert!(config.settings.favicon.is_some(), "the world icon is used");
        // A bad server-icon.png is refused; it does not fall back to the world icon.
        std::fs::write(dir.path().join("server-icon.png"), png_header(12, 64, 64)).unwrap();
        let config = LaunchConfig::load_with_env(dir.path(), None, |_| None).unwrap();
        assert!(config.settings.favicon.is_none());
    }

    #[test]
    fn a_malformed_plank_toml_never_reaches_the_startup_log_chain() {
        const MARKER: &str = "W0-6-SECRET-MARKER-12345";
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("plank.toml"),
            format!("[proxies.velocity]\nsecret = \"{MARKER}\n"),
        )
        .unwrap();
        let error = LaunchConfig::load(dir.path()).unwrap_err();
        // `main` logs `{e:#}`; debug output is checked too so a future handler cannot expose it.
        for rendered in [
            format!("{error}"),
            format!("{error:#}"),
            format!("{error:?}"),
        ] {
            assert!(
                !rendered.contains(MARKER),
                "the startup error chain leaked the secret: {rendered}"
            );
            assert!(
                rendered.contains("plank.toml"),
                "the file must stay diagnosable: {rendered}"
            );
            assert!(
                rendered.contains("line 2"),
                "the location must stay diagnosable: {rendered}"
            );
        }
    }

    #[test]
    fn default_thread_counts() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert!((1..=4).contains(&default_io_threads()));
        assert!(default_pregen_threads() >= 1);
        assert_eq!(WorldConfig::new(PathBuf::from("w")).level_name, "world");
    }

    #[test]
    fn flat_level_types() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for flat in ["flat", "FLAT", "minecraft:flat", " minecraft:FLAT "] {
            assert!(is_flat_level_type(flat), "{flat}");
        }
        for other in [
            "minecraft:normal",
            "normal",
            "default",
            "largebiomes",
            "flatter",
            "",
        ] {
            assert!(!is_flat_level_type(other), "{other}");
        }
    }

    #[test]
    fn flat_settings_choose_a_flat_generator() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = choose_generator(
            &StoredGenerator::Flat(FlatSettings::classic()),
            overworld(),
            0,
            0,
        );
        assert!(generator.is_flat());
        assert!(generator.persistent());
        assert_eq!(generator.spawn_height(overworld()), -60);
    }

    #[test]
    fn an_unknown_flat_block_gives_an_empty_flat_generator() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut settings = FlatSettings::classic();
        settings
            .layers
            .push(FlatLayerSpec::new("minecraft:no_such_block", 1));
        let generator = choose_generator(&StoredGenerator::Flat(settings), overworld(), 0, 0);
        assert!(generator.is_flat());
        assert!(!generator.persistent());
        assert_eq!(generator.sea_level(), -63);
    }

    fn multi_noise() -> StoredBiomeSource {
        StoredBiomeSource::MultiNoise {
            preset: Some("minecraft:overworld".to_owned()),
        }
    }

    fn noise(settings: &str, biome_source: StoredBiomeSource) -> StoredGenerator {
        StoredGenerator::Noise {
            settings: Some(settings.to_owned()),
            biome_source,
            generate_structures: true,
        }
    }

    #[test]
    fn the_overworld_noise_settings_give_the_overworld_generator() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for generate_structures in [true, false] {
            let stored = StoredGenerator::Noise {
                settings: Some("minecraft:overworld".to_owned()),
                biome_source: multi_noise(),
                generate_structures,
            };
            let generator = choose_generator(&stored, overworld(), 1, 0);
            assert!(!generator.is_flat());
            assert!(generator.persistent());
            assert_eq!(generator.sea_level(), 63);
        }
    }

    #[test]
    fn every_level_type_stem_gives_a_persistent_noise_generator() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for stored in [
            noise("minecraft:amplified", multi_noise()),
            noise("minecraft:large_biomes", multi_noise()),
            noise(
                "minecraft:overworld",
                StoredBiomeSource::Fixed {
                    biome: "minecraft:plains".to_owned(),
                },
            ),
        ] {
            let generator = choose_generator(&stored, overworld(), 1, 0);
            assert!(!generator.is_flat(), "{stored:?}");
            assert!(generator.persistent(), "{stored:?}");
            assert_eq!(generator.sea_level(), 63, "{stored:?}");
        }
    }

    #[test]
    fn the_nether_and_end_stems_build_their_generators() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let nether_type = dimension_type("minecraft:the_nether").unwrap();
        let nether = noise(
            "minecraft:nether",
            StoredBiomeSource::MultiNoise {
                preset: Some("minecraft:nether".to_owned()),
            },
        );
        let generator = choose_generator(&nether, nether_type, 1, 0);
        assert!(generator.persistent());
        assert_eq!(generator.sea_level(), 32);
        let end_type = dimension_type("minecraft:the_end").unwrap();
        let generator = choose_generator(
            &noise("minecraft:end", StoredBiomeSource::TheEnd),
            end_type,
            1,
            0,
        );
        assert!(generator.persistent());
    }

    #[test]
    fn the_debug_stem_gives_the_debug_generator() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = choose_generator(&StoredGenerator::Debug, overworld(), 1, 0);
        assert!(!generator.is_flat());
        assert!(generator.persistent());
        assert_eq!(generator.spawn_height(overworld()), 80);
        let chunk = generator.generate(ChunkPos::new(0, 0), overworld());
        assert_ne!(chunk.block(0, 60, 0), 0);
        assert_ne!(chunk.block(1, 70, 3), 0);
        assert!(generator.debug_blocks().is_some());
        // No other world is a debug world.
        let flat = StoredGenerator::Flat(plank_ports::FlatSettings::classic());
        let flat = choose_generator(&flat, overworld(), 1, 0);
        assert!(flat.debug_blocks().is_none());
    }

    #[test]
    fn only_a_debug_world_saves_spectator_as_its_default_game_mode() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let flat = StoredGenerator::Flat(plank_ports::FlatSettings::classic());
        assert_eq!(
            new_world_game_mode(&StoredGenerator::Debug, GameMode::Creative),
            GameMode::Spectator
        );
        assert_eq!(
            new_world_game_mode(&flat, GameMode::Creative),
            GameMode::Creative
        );
    }

    #[test]
    fn unbuildable_noise_and_other_generators_give_an_empty_generator() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for stored in [
            StoredGenerator::Noise {
                settings: None,
                biome_source: StoredBiomeSource::TheEnd,
                generate_structures: true,
            },
            noise("minecraft:no_such_settings", multi_noise()),
            noise(
                "minecraft:overworld",
                StoredBiomeSource::Fixed {
                    biome: "minecraft:no_such_biome".to_owned(),
                },
            ),
            noise(
                "minecraft:overworld",
                StoredBiomeSource::Other {
                    kind: "minecraft:checkerboard".to_owned(),
                },
            ),
            noise(
                "minecraft:overworld",
                StoredBiomeSource::MultiNoise { preset: None },
            ),
            StoredGenerator::Other {
                kind: "terra:terra".to_owned(),
            },
        ] {
            let generator = choose_generator(&stored, overworld(), 0, 0);
            assert!(!generator.is_flat(), "{stored:?}");
            assert!(!generator.persistent(), "{stored:?}");
            assert_eq!(generator.sea_level(), 63, "{stored:?}");
        }
    }

    #[test]
    fn level_types_resolve_like_vanilla() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for (value, preset) in [
            ("minecraft:normal", WorldPreset::Normal),
            ("normal", WorldPreset::Normal),
            ("NORMAL", WorldPreset::Normal),
            ("flat", WorldPreset::Flat(FlatSettings::classic())),
            ("Minecraft:Flat", WorldPreset::Flat(FlatSettings::classic())),
            ("amplified", WorldPreset::Amplified),
            ("minecraft:large_biomes", WorldPreset::LargeBiomes),
            ("single_biome_surface", WorldPreset::SingleBiomeSurface),
            ("debug_all_block_states", WorldPreset::Debug),
            ("FLAT_ALL_DIMENSIONS", WorldPreset::FlatAllDimensions),
        ] {
            let parsed = parse_level_type(value);
            assert_eq!(parsed.preset, preset, "{value}");
            assert!(parsed.recognized, "{value}");
        }
        // Unknown values, including the legacy names (vanilla never reaches its legacy map
        // for a valid identifier) and invalid identifiers, fall back to normal.
        for value in [
            "default",
            "largebiomes",
            "",
            "terra:world",
            "debug",
            "not a preset",
        ] {
            let parsed = parse_level_type(value);
            assert_eq!(parsed.preset, WorldPreset::Normal, "{value}");
            assert!(!parsed.recognized, "{value}");
        }
    }

    #[test]
    fn generator_settings_apply_only_to_a_new_flat_world() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let custom =
            r#"{"layers":[{"block":"minecraft:stone","height":7}],"biome":"minecraft:desert"}"#;
        let parsed = parse_level_type_for("minecraft:flat", custom, true);
        assert!(parsed.recognized);
        assert_eq!(
            parsed.preset,
            WorldPreset::Flat(FlatSettings {
                layers: vec![FlatLayerSpec::new("minecraft:stone", 7)],
                biome: "minecraft:desert".to_owned(),
                features: false,
                lakes: false,
                structure_overrides: None,
                generate_structures: false,
            })
        );
        // A value with no partial settings keeps the preset's classic settings.
        for invalid in ["{}", r#"{"layers":"stone"}"#] {
            let parsed = parse_level_type_for("minecraft:flat", invalid, true);
            assert_eq!(
                parsed.preset,
                WorldPreset::Flat(FlatSettings::classic()),
                "{invalid}"
            );
        }
        // A partial codec result is used as written (measured on Paper 26.3 and 26.4): the
        // one bad layer drops out, leaving a void world.
        let parsed = parse_level_type_for(
            "minecraft:flat",
            r#"{"layers":[{"block":"minecraft:nope","height":1}]}"#,
            true,
        );
        assert_eq!(
            parsed.preset,
            WorldPreset::Flat(FlatSettings {
                layers: Vec::new(),
                biome: "minecraft:plains".to_owned(),
                features: false,
                lakes: false,
                structure_overrides: None,
                generate_structures: false,
            })
        );
        // An existing world keeps its stored generator, whatever the property now says.
        let parsed = parse_level_type_for("minecraft:flat", custom, false);
        assert_eq!(parsed.preset, WorldPreset::Flat(FlatSettings::classic()));
        // Only the flat preset reads the property: `flat_all_dimensions` keeps its own
        // superflat levels, and the noise presets ignore it entirely.
        let parsed = parse_level_type_for("minecraft:flat_all_dimensions", custom, true);
        assert_eq!(parsed.preset, WorldPreset::FlatAllDimensions);
        let parsed = parse_level_type_for("minecraft:normal", custom, true);
        assert_eq!(parsed.preset, WorldPreset::Normal);
    }

    #[test]
    fn a_new_flat_world_stores_generator_settings_and_reopening_keeps_them() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(dir.path());
        config.settings.seed = 42;
        config.world.generate_structures = false;
        config.world.generator_settings = r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:stone","height":10}],"biome":"minecraft:desert","structure_overrides":[]}"#.to_owned();
        let created = open_world_info(&config);
        assert!(created.created);
        let custom = FlatSettings {
            layers: vec![
                FlatLayerSpec::new("minecraft:bedrock", 1),
                FlatLayerSpec::new("minecraft:stone", 10),
            ],
            biome: "minecraft:desert".to_owned(),
            features: false,
            lakes: false,
            structure_overrides: Some(Vec::new()),
            generate_structures: false,
        };
        assert_eq!(created.generator(), &StoredGenerator::Flat(custom.clone()));
        // Bedrock at -64 under ten stone: the surface is -54, the spawn above it.
        assert_eq!(created.spawn.pos, BlockPos::new(0, -53, 0));

        config.world.generator_settings = r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:grass_block","height":1}],"biome":"minecraft:plains"}"#.to_owned();
        let reopened = open_world_info(&config);
        assert!(!reopened.created);
        assert_eq!(reopened.generator(), &StoredGenerator::Flat(custom));
        assert_eq!(reopened.spawn.pos, BlockPos::new(0, -53, 0));
    }

    /// The ring prefetch starts only for a world this start creates, with a noise
    /// overworld and structures on: an existing world (its stored seed and generator
    /// are only known at open), structures off, and the flat/debug presets return
    /// `None`, so a prefetch computed for another stored generator is never
    /// installed. No templates are installed here: the prefetch runs before them.
    #[test]
    fn early_ring_prefetch_only_for_a_fresh_noise_world_with_structures() {
        // The biome source the prefetch builds reads the synchronized registries
        // (installed at start-up before the prefetch, with the jar phase); the
        // templates it overlaps are not installed here.
        plank_mojang::testing::install_registries().expect("official server jar");
        for level_type in [
            "minecraft:normal",
            "minecraft:large_biomes",
            "minecraft:amplified",
            "minecraft:single_biome_surface",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = config(dir.path());
            cfg.world.level_type = level_type.to_owned();
            cfg.settings.seed = 42;
            let (stored, _prefetched) =
                early_ring_prefetch(&cfg).expect("fresh noise world prefetches");
            let StoredGenerator::Noise {
                settings,
                generate_structures,
                ..
            } = &stored
            else {
                panic!("{level_type}: prefetch stored generator is not noise: {stored:?}");
            };
            assert!(settings.is_some(), "{level_type}: settings id present");
            assert!(generate_structures, "{level_type}: structures on");

            // The same world, now existing: no prefetch.
            std::fs::create_dir_all(&cfg.world.dir).unwrap();
            std::fs::write(cfg.world.dir.join("level.dat"), b"").unwrap();
            assert!(
                early_ring_prefetch(&cfg).is_none(),
                "{level_type}: existing world must not prefetch"
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.world.level_type = "minecraft:normal".to_owned();
        cfg.world.generate_structures = false;
        assert!(
            early_ring_prefetch(&cfg).is_none(),
            "structures off must not prefetch"
        );

        for level_type in [
            "minecraft:flat",
            "minecraft:flat_all_dimensions",
            "minecraft:debug_all_block_states",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut cfg = config(dir.path());
            cfg.world.level_type = level_type.to_owned();
            assert!(
                early_ring_prefetch(&cfg).is_none(),
                "{level_type}: no noise overworld, no prefetch"
            );
        }
    }

    /// A prefetch for the world just created hands its biome source to the generator;
    /// for any other world it is dropped and the generator builds its own. Positions and
    /// biomes are the same both ways.
    #[test]
    fn the_prefetched_biome_source_is_used_only_for_the_world_it_was_computed_for() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.world.level_type = "minecraft:normal".to_owned();
        cfg.settings.seed = 42;
        let (stored, prefetched) = early_ring_prefetch(&cfg).expect("fresh noise world");
        let StoredGenerator::Noise {
            settings,
            biome_source,
            generate_structures,
        } = &stored
        else {
            panic!("not a noise generator: {stored:?}");
        };
        let other = StoredGenerator::Noise {
            settings: Some("minecraft:large_biomes".to_owned()),
            biome_source: biome_source.clone(),
            generate_structures: *generate_structures,
        };
        assert!(!computed_for(&stored, false, &stored));
        assert!(!computed_for(&stored, true, &other));
        assert!(computed_for(&stored, true, &stored));

        let build = |built: Option<&BiomeSource>| {
            noise_generator(42, settings.as_deref(), biome_source, overworld(), built)
                .expect("a noise generator")
                .with_structures(true)
        };
        let shared =
            build(Some(prefetched.biome_source())).with_prefetched_rings(prefetched.clone());
        let own = build(None);
        assert!(
            shared
                .biome_source()
                .shares_tables_with(prefetched.biome_source())
        );
        assert!(
            !own.biome_source()
                .shares_tables_with(prefetched.biome_source())
        );

        let observed = |generator: &NoiseChunkGenerator| {
            let env = generator.structure_env();
            let rings: Vec<_> = env
                .registry
                .sets()
                .iter()
                .filter_map(|set| generator.structure_starts().rings().positions(&env, set))
                .map(|rings| rings.positions().to_vec())
                .collect();
            let router = env.router.expect("a noise router");
            let BiomeSource::MultiNoise(source) = env.biomes else {
                panic!("not a multi-noise source");
            };
            let biomes: Vec<_> = (-8..8)
                .flat_map(|x| (-8..8).map(move |z| (x * 97, z * 89)))
                .map(|(x, z)| source.biome_at(router, x, 16, z))
                .collect();
            assert!(!rings.is_empty(), "no ring set");
            (rings, biomes)
        };
        assert_eq!(observed(&shared), observed(&own));
    }

    /// The generator chosen for a fresh world holds the prefetch's biome tables, not a
    /// second copy of them.
    #[test]
    fn the_chosen_generator_shares_the_prefetch_biome_tables() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.world.level_type = "minecraft:normal".to_owned();
        let (stored, prefetched) = early_ring_prefetch(&cfg).expect("fresh noise world");
        let source = prefetched.biome_source().clone();
        BUILT_BIOMES.take();
        let store: Arc<dyn RingStore> = Arc::new(RingFile::in_cache(dir.path()));
        choose_generator_with_prefetched(
            &stored,
            overworld(),
            cfg.settings.seed,
            0,
            Some(prefetched),
            Some(store),
        );
        let chosen = BUILT_BIOMES.take().pop().expect("a noise generator");
        assert!(chosen.shares_tables_with(&source));
    }

    #[test]
    fn new_world_placeholder_heights_follow_the_preset() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let overworld = overworld();
        assert_eq!(new_world_spawn_y(&WorldPreset::Debug, 0, overworld), 80);
        assert_eq!(
            new_world_spawn_y(&WorldPreset::Flat(FlatSettings::classic()), 0, overworld),
            -60
        );
        // Bedrock and 67 sandstone from y -64: 68 layers.
        assert_eq!(
            new_world_spawn_y(&WorldPreset::FlatAllDimensions, 0, overworld),
            4
        );
        // Noise presets no longer compute a surface height: the spawn search stores it.
        for preset in [
            WorldPreset::Normal,
            WorldPreset::Amplified,
            WorldPreset::LargeBiomes,
            WorldPreset::SingleBiomeSurface,
        ] {
            let y = new_world_spawn_y(&preset, 1_234_567_890, overworld);
            assert_eq!(y, 64, "{preset:?}");
        }
    }

    #[test]
    fn panic_messages() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(panic_message(&"boom"), "boom");
        assert_eq!(panic_message(&String::from("bang")), "bang");
        assert_eq!(panic_message(&3_u8), "unknown panic");
    }

    #[test]
    fn auth_and_proxy_settings_map_plank_toml() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut plank = PlankConfig::default();
        plank.auth.discovery_url = Some("https://example.invalid/discovery".to_owned());
        plank.proxies.velocity.enabled = true;
        plank.proxies.velocity.secret = "forwarding-secret".to_owned();
        plank.proxies.velocity.online_mode = false;
        plank.proxies.bungee_cord.enabled = true;
        plank.proxies.bungee_cord.online_mode = false;

        assert_eq!(
            auth_settings(&plank),
            AuthSettings {
                discovery_url: Some("https://example.invalid/discovery".to_owned()),
                profile_lookup_url: None,
            }
        );
        let proxy = proxy_settings(&plank);
        assert!(proxy.velocity.enabled);
        assert!(!proxy.velocity.online_mode);
        assert_eq!(proxy.velocity.secret, "forwarding-secret");
        assert!(proxy.bungee.enabled);
        assert!(!proxy.bungee.online_mode);

        // Debug is redacted through the auth adapter's settings.
        assert!(!format!("{proxy:?}").contains("forwarding-secret"));

        // An empty secret effectively disables Velocity for forwarding and proxy online mode.
        plank.proxies.velocity.secret.clear();
        assert!(!proxy_settings(&plank).velocity.enabled);
        assert!(!plank.proxy_online_mode(false));
    }

    #[test]
    fn the_user_cache_lives_in_the_server_directory() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let config = config(Path::new("srv"));
        assert_eq!(server_dir(&config), Path::new("srv"));
        assert_eq!(
            config.world.dir,
            Path::new("srv").join("world"),
            "the world folder stays server-dir/level-name"
        );

        let bare = LaunchConfig {
            server_dir: PathBuf::from("."),
            world: WorldConfig::new(PathBuf::from("world")),
            ..config
        };
        assert_eq!(server_dir(&bare), Path::new("."));
    }

    /// A `level-name` with a folder prefix (`maps/world`) puts the world in
    /// `server-dir/maps/world`, but `eula.txt` and `usercache.json` stay next to
    /// `server.properties`: both the official server and Paper anchor them at the working
    /// directory, never at the level folder's parent.
    #[test]
    fn a_nested_level_name_does_not_move_the_server_files() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut props = Properties::default();
        props.set("level-name", "maps/world");
        let parsed = ServerProperties::from_properties(&props).unwrap();
        let config = LaunchConfig::from_properties(&parsed, None, Path::new("srv")).unwrap();

        assert_eq!(
            config.world.dir,
            Path::new("srv").join("maps").join("world")
        );
        assert_eq!(
            server_dir(&config),
            Path::new("srv"),
            "eula.txt and usercache.json stay in the server directory"
        );
    }

    /// A server folder with `level-name=world` and the given files.
    fn server_folder(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    fn bukkit(value: &str) -> String {
        format!("settings:\n  world-container: {value}\n")
    }

    /// What follows the container: the configuration after it, or the refusal.
    fn followed(dir: &Path, version: Option<plank_data::GameVersion>) -> Result<LaunchConfig> {
        let mut config = LaunchConfig::load_for(dir, version)?;
        config.follow_world_container()?;
        // `launch` calls it again.
        let once = config.world.clone();
        config.follow_world_container()?;
        assert_eq!(config.world, once);
        Ok(config)
    }

    fn holds_world(folder: &Path) {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("level.dat"), b"").unwrap();
    }

    #[test]
    fn no_container_leaves_the_world_where_it_was() {
        let same = [".", "''", "~", "./", "'.'"].map(bukkit);
        let mut files = vec![None, Some("settings:\n  allow-end: true\n".to_owned())];
        files.extend(same.map(Some));
        for text in files {
            let dir = server_folder(&[]);
            if let Some(text) = &text {
                std::fs::write(dir.path().join("bukkit.yml"), text).unwrap();
            }
            holds_world(&dir.path().join("world"));
            let config = followed(dir.path(), None).unwrap();
            assert_eq!(
                config.world.dir.as_os_str(),
                dir.path().join("world").as_os_str(),
                "{text:?}"
            );
            assert_eq!(config.world_container, None, "{text:?}");
        }
    }

    #[test]
    fn a_container_of_bukkit_yml_holds_the_world() {
        let absolute = tempfile::tempdir().unwrap();
        for value in ["worlds", &absolute.path().display().to_string()] {
            let dir = server_folder(&[("bukkit.yml", &bukkit(value))]);
            std::fs::create_dir_all(dir.path().join(value)).unwrap();
            // Neither folder holds a world: a new one is made in the container.
            let config = followed(dir.path(), None).unwrap();
            assert_eq!(config.world.dir, dir.path().join(value).join("world"));
            // As on Paper, the user cache stays in the server folder.
            assert_eq!(user_cache_dir(&config), dir.path());
        }
    }

    #[test]
    fn a_level_name_with_folders_and_an_absolute_one_work_with_a_container() {
        let elsewhere = tempfile::tempdir().unwrap();
        let absolute = elsewhere.path().join("w");
        for name in ["a/b", &absolute.display().to_string()] {
            let dir = server_folder(&[
                ("bukkit.yml", &bukkit("worlds")),
                // A backslash escapes there.
                (
                    "server.properties",
                    &format!("level-name={}\n", name.replace('\\', "\\\\")),
                ),
            ]);
            std::fs::create_dir(dir.path().join("worlds")).unwrap();
            let config = followed(dir.path(), None).unwrap();
            assert_eq!(config.world.dir, dir.path().join("worlds").join(name));
        }
    }

    /// Paper takes the text of a number or a boolean as the folder name.
    #[test]
    fn a_container_that_is_a_number_or_a_boolean_names_that_folder() {
        for (written, folder) in [("5", "5"), ("yes", "true")] {
            let dir = server_folder(&[("bukkit.yml", &bukkit(written))]);
            std::fs::create_dir(dir.path().join(folder)).unwrap();
            let config = followed(dir.path(), None).unwrap();
            assert_eq!(config.world.dir, dir.path().join(folder).join("world"));
        }
    }

    const MERGED: &str = "_version: 32\nmisc:\n  world-container: merged\n";

    fn refusal(dir: &Path, version: plank_data::GameVersion) -> String {
        followed(dir, Some(version)).unwrap_err().to_string()
    }

    /// A folder Paper 26.4 converted has no bukkit.yml: a 26.3 start must not make a new
    /// world beside the one `paper-global.yml` names.
    #[test]
    fn a_converted_folder_started_as_26_3_stops() {
        let dir = server_folder(&[("config/paper-global.yml", MERGED)]);
        holds_world(&dir.path().join("merged/world"));
        let error = refusal(dir.path(), plank_data::GameVersion::V26_3);
        for part in [
            "settings.world-container in bukkit.yml",
            "misc.world-container in config/paper-global.yml",
            "--world-dir",
            "--game-version 26.4",
            &dir.path().join("merged").display().to_string(),
        ] {
            assert!(error.contains(part), "{part}: {error}");
        }
        assert!(!dir.path().join("world").exists());
    }

    #[test]
    fn a_left_over_bukkit_yml_with_the_world_stops_a_26_4_start() {
        let global = "_version: 32\nmisc:\n  world-container: .\n";
        let dir = server_folder(&[
            ("bukkit.yml", &bukkit("worlds")),
            ("config/paper-global.yml", global),
        ]);
        holds_world(&dir.path().join("worlds/world"));
        let error = refusal(dir.path(), plank_data::GameVersion::V26_4);
        assert!(
            error.contains("settings.world-container in bukkit.yml, which does not count here")
                && !error.contains("--game-version"),
            "{error}"
        );
        assert!(!dir.path().join("world").exists());
    }

    /// The server folder is one of the places looked at, in both releases.
    #[test]
    fn a_world_in_the_server_folder_stops_a_26_4_start_with_an_empty_container() {
        let dir = server_folder(&[("config/paper-global.yml", MERGED)]);
        std::fs::create_dir(dir.path().join("merged")).unwrap();
        holds_world(&dir.path().join("world"));
        let error = refusal(dir.path(), plank_data::GameVersion::V26_4);
        assert!(error.contains("(the server folder)"), "{error}");
        assert!(!dir.path().join("merged/world").exists());
    }

    #[test]
    fn a_world_in_the_chosen_container_is_opened_whatever_the_other_file_says() {
        let dir = server_folder(&[("config/paper-global.yml", MERGED)]);
        holds_world(&dir.path().join("world"));
        holds_world(&dir.path().join("merged/world"));
        let config = followed(dir.path(), Some(plank_data::GameVersion::V26_3)).unwrap();
        assert_eq!(config.world.dir, dir.path().join("world"));
    }

    #[test]
    fn an_empty_quoted_or_null_value_is_read_as_paper_reads_it() {
        for (written, folder) in [("\"\"", ""), ("~", ""), ("\"~\"", "~")] {
            let dir = server_folder(&[(
                "config/paper-global.yml",
                &format!("_version: 32\nmisc:\n  world-container: {written}\n"),
            )]);
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
            let config = followed(dir.path(), Some(plank_data::GameVersion::V26_4)).unwrap();
            assert_eq!(
                config.world.dir,
                dir.path().join(folder).join("world"),
                "{written}"
            );
            assert_eq!(config.world_container, None);
        }
    }

    /// A place this start does not use must not stop it because it cannot be looked into.
    #[test]
    fn another_place_that_is_no_folder_does_not_stop_a_first_start() {
        let dir = server_folder(&[("config/paper-global.yml", MERGED), ("merged", "")]);
        let config = followed(dir.path(), Some(plank_data::GameVersion::V26_3)).unwrap();
        assert_eq!(config.world.dir, dir.path().join("world"));
    }

    #[test]
    fn the_command_line_wins_over_the_container_of_the_files() {
        let dir = server_folder(&[("bukkit.yml", &bukkit("nowhere"))]);
        let mut config = LaunchConfig::load(dir.path()).unwrap();
        config.set_world_location(Some(dir.path().join("maps")), None);
        config.follow_world_container().unwrap();
        assert_eq!(config.world.dir, dir.path().join("maps").join("world"));
    }

    #[test]
    fn a_container_that_is_no_folder_stops_the_start_and_creates_nothing() {
        for (value, expected) in [("nowhere", "cannot be opened"), ("a-file", "not a folder")] {
            let dir = server_folder(&[("bukkit.yml", &bukkit(value)), ("a-file", "")]);
            let error = followed(dir.path(), None).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
            assert!(
                error.contains("settings.world-container in bukkit.yml"),
                "{error}"
            );
            assert!(!dir.path().join("nowhere").exists());
            assert!(!dir.path().join("world").exists());
        }
    }

    #[test]
    fn an_empty_container_beside_a_world_stops_the_start() {
        let dir = server_folder(&[("bukkit.yml", &bukkit("worlds"))]);
        std::fs::create_dir(dir.path().join("worlds")).unwrap();
        holds_world(&dir.path().join("world"));
        let error = followed(dir.path(), None).unwrap_err().to_string();
        assert!(
            error.contains(&dir.path().join("worlds").display().to_string())
                && error.contains(&dir.path().join("world").display().to_string()),
            "{error}"
        );
        assert!(!dir.path().join("worlds/world").exists());
        // With a world in both, the container's is opened, as on Paper.
        holds_world(&dir.path().join("worlds/world"));
        let config = followed(dir.path(), None).unwrap();
        assert_eq!(config.world.dir, dir.path().join("worlds/world"));
    }

    #[test]
    fn a_broken_bukkit_yml_stops_the_start_only_when_it_names_a_container() {
        let broken = server_folder(&[("bukkit.yml", "settings:\n\tworld-container: worlds\n")]);
        let error = followed(broken.path(), None).unwrap_err().to_string();
        assert!(error.contains("where the worlds are"), "{error}");
        let other = server_folder(&[("bukkit.yml", "settings:\n\tallow-end: true\n")]);
        let config = followed(other.path(), None).unwrap();
        assert_eq!(config.world.dir, other.path().join("world"));
    }

    /// A link to nothing is a file the system refuses, for any user.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_bukkit_yml_stops_a_start_that_would_create_a_world() {
        let dir = server_folder(&[]);
        std::os::unix::fs::symlink("gone", dir.path().join("bukkit.yml")).unwrap();
        let error = followed(dir.path(), None).unwrap_err().to_string();
        assert!(error.contains("bukkit.yml cannot be read"), "{error}");
        holds_world(&dir.path().join("world"));
        let config = followed(dir.path(), None).unwrap();
        assert_eq!(config.world.dir, dir.path().join("world"));
    }

    #[test]
    fn from_26_4_the_merged_paper_global_names_the_container() {
        let global = "_version: 32\nmisc:\n  world-container: merged\n";
        let dir = server_folder(&[
            ("bukkit.yml", &bukkit("worlds")),
            ("config/paper-global.yml", global),
        ]);
        std::fs::create_dir(dir.path().join("merged")).unwrap();
        std::fs::create_dir(dir.path().join("worlds")).unwrap();
        let new = followed(dir.path(), Some(plank_data::GameVersion::V26_4)).unwrap();
        assert_eq!(new.world.dir, dir.path().join("merged").join("world"));
        let old = followed(dir.path(), Some(plank_data::GameVersion::V26_3)).unwrap();
        assert_eq!(old.world.dir, dir.path().join("worlds").join("world"));

        // Not merged yet: bukkit.yml still holds it.
        std::fs::write(dir.path().join("config/paper-global.yml"), "_version: 31\n").unwrap();
        let unmerged = followed(dir.path(), Some(plank_data::GameVersion::V26_4)).unwrap();
        assert_eq!(unmerged.world.dir, dir.path().join("worlds").join("world"));
    }

    /// Paper's launcher world options select the world folder; an explicit world container
    /// also takes the user cache, as both the official server and Paper keep it with the
    /// worlds then.
    #[test]
    fn launcher_world_options_move_the_world_folder() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut config = config(Path::new("srv"));

        config.set_world_location(None, Some("survival".to_owned()));
        assert_eq!(config.world.dir, Path::new("srv").join("survival"));
        assert_eq!(config.world.level_name, "survival");
        assert_eq!(user_cache_dir(&config), Path::new("srv"));

        config.set_world_location(Some(Path::new("srv").join("maps")), None);
        assert_eq!(
            config.world.dir,
            Path::new("srv").join("maps").join("survival")
        );
        assert_eq!(user_cache_dir(&config), Path::new("srv").join("maps"));

        config.set_world_location(None, Some("nether".to_owned()));
        assert_eq!(
            config.world.dir,
            Path::new("srv").join("maps").join("nether"),
            "a later level name keeps the container"
        );
    }
}
