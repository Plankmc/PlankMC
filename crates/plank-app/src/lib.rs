//! # plank-app
//!
//! **Layer:** application. Depends on domain crates, ports and the protocol contract; never on
//! adapters and never on an async runtime.
//!
//! * [`Server`] is the application core. It implements the driving ports from `plank-ports`
//!   (status, login, configuration, game gateway) through [`Frontend`], and the storage
//!   completion port through [`GameInbox::io_sink`].
//! * [`GameLoop`] owns all mutable game state and runs on one dedicated thread at 20 TPS
//!   (single-threaded driver semantics, like vanilla and Paper). The network and storage
//!   adapters talk to it only through channels, so the loop can later be replaced by a
//!   regionised driver (ADR 0004) without touching game rules.

#![forbid(unsafe_code)]

pub mod admin;
mod configuration;
mod frontend;
pub mod game;
mod inbox;
pub mod pregen;
mod settings;
pub mod start_lines;

pub use frontend::Frontend;
pub use game::light::LightSettings;
pub use game::{GameLoop, Inbound};
pub use inbox::GameInbox;
pub use settings::{ServerResourcePack, ServerSettings, StorageTuning};

/// The byte length of one component value at the start of `value` (the
/// [`plank_protocol::types::ComponentValueLength`] measure), read with the component's
/// `plank-items` stream codec. `None` for an unknown type or a value `plank-items` cannot read
/// (a type not modelled yet, or malformed bytes).
pub fn component_value_length(component_type: i32, value: &[u8]) -> Option<usize> {
    let ty = plank_items::ComponentType::from_raw(u32::try_from(component_type).ok()?)?;
    let canonical = plank_data::translation::canonical_version();
    let from = plank_protocol::types::stack_decode_version().unwrap_or(canonical);
    let mut reader = if from == canonical {
        plank_items::wire::Reader::new(value)
    } else {
        plank_items::wire::Reader::with_translation(
            value,
            plank_items::registry::IdTranslation::new(from, canonical),
        )
    };
    reader
        .nested(|r| plank_items::components::ComponentValue::read_wire(ty, r))
        .ok()?;
    Some(value.len() - reader.remaining().len())
}

/// Installs the item-stack translator and the component length measure that the protocol
/// version adapter calls to rewrite stacks between versions (26.4 canonical wire and a 26.3
/// session).
pub fn install_protocol_hooks() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        fn translate(
            form: plank_protocol::types::StackForm,
            stack: &[u8],
            from: plank_data::GameVersion,
            to: plank_data::GameVersion,
        ) -> Result<Vec<u8>, String> {
            use plank_items::translate as items;
            let result = match form {
                plank_protocol::types::StackForm::Optional => {
                    items::optional_stack(stack, from, to)
                }
                plank_protocol::types::StackForm::Template => {
                    items::stack_template(stack, from, to)
                }
                plank_protocol::types::StackForm::ItemCost => items::item_cost(stack, from, to),
                plank_protocol::types::StackForm::Delimited => {
                    items::delimited_stack(stack, from, to)
                }
            };
            result.map_err(|e| e.to_string())
        }
        let _ = plank_protocol::types::install_component_value_length(component_value_length);
        let _ = plank_protocol::types::install_stack_translate(translate);
    });
}

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use plank_game::hooks::GameHooks;
use plank_ports::{
    ChunkGenerator, LevelId, PluginHost, ProfileKeyAuthority, ProfileLookup, UserCache, WorldInfo,
    WorldStorage,
};

/// The driven adapters the application consumes: authentication and the plugin host
/// (ADR 0022).
///
/// Built by the composition root and stored by [`Server`]; the game loop uses them for signed
/// chat and renames and the frontend for the secure-chat status flag. No ambient defaults:
/// every caller supplies every port explicitly.
#[derive(Clone)]
pub struct AppPorts {
    /// The services profile-key set (chat signing).
    pub profile_keys: Arc<dyn ProfileKeyAuthority>,
    /// The per-player name cache.
    pub user_cache: Arc<dyn UserCache>,
    /// The plugin hooks every level's rules and the application ask (ADR 0022);
    /// [`plank_game::hooks::NoHooks`] without plugins.
    pub hooks: Arc<dyn GameHooks>,
    /// The plugin host's channels (ADR 0022); [`plank_ports::NoPlugins`] without plugins.
    pub plugins: Arc<dyn PluginHost>,
    /// The profile resolver `/fetchprofile` asks (models never on the game thread;
    /// [`plank_ports::NoNetworkProfileLookup`] finds nothing).
    pub profile_resolver: Arc<dyn ProfileLookup>,
}

/// Shared, read-mostly state visible outside the game thread (status pings, login checks).
#[derive(Debug, Default)]
pub struct SharedState {
    /// Online players as `(name, uuid, allows_listing)`, in join order; the flag is the
    /// client's "Allow Server Listings" choice from its client information.
    pub players: Mutex<Vec<(String, uuid::Uuid, bool)>>,
    /// Set once the server starts stopping: logins are rejected and late joins kicked, so no
    /// player enters the game after the shutdown sequence started (G12).
    pub stopping: AtomicBool,
    /// The admin lists logins are checked against, replaced by the game thread after every
    /// change (M6 D12).
    pub admin: RwLock<Arc<admin::AdminSnapshot>>,
    /// What the game calls when a command (`/stop`) asks the server to stop.
    pub stop_handler: StopHandler,
    /// What the watchdog calls when a tick is declared hung; uninstalled, the watchdog
    /// exits the process, as vanilla halts.
    pub watchdog_halt: StopHandler,
    /// Set when the game loop ended on an internal error: the process then exits with a
    /// failure status.
    pub failed: Arc<AtomicBool>,
    /// What the network adapter holds for the packets waiting in the game loop's inbox.
    pub(crate) packet_holds: inbox::PacketHolds,
}

impl SharedState {
    /// Asks the composition root to stop the server; `false` if no handler is installed.
    pub fn request_stop(&self) -> bool {
        self.stop_handler.call()
    }

    /// The game loop cannot go on: marks the failure, then asks for the stop.
    pub(crate) fn fail(&self) {
        self.failed.store(true, Ordering::SeqCst);
        self.request_stop();
    }
}

/// A stop callback installed by the composition root (vanilla's `MinecraftServer.halt`).
#[derive(Default)]
pub struct StopHandler(Mutex<Option<Box<dyn Fn() + Send>>>);

impl StopHandler {
    /// Installs the callback, replacing any previous one.
    pub fn set(&self, handler: impl Fn() + Send + 'static) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(Box::new(handler));
        }
    }

    /// Calls the callback; `false` if none is installed.
    pub fn call(&self) -> bool {
        match self.0.lock() {
            Ok(slot) => slot.as_ref().map(|handler| handler()).is_some(),
            Err(_) => false,
        }
    }
}

impl std::fmt::Debug for StopHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let installed = self.0.lock().is_ok_and(|slot| slot.is_some());
        f.debug_struct("StopHandler")
            .field("installed", &installed)
            .finish()
    }
}

/// Sends console lines into the game loop (M6 D10).
#[derive(Debug, Clone)]
pub struct ConsoleInput(flume::Sender<Inbound>);

impl ConsoleInput {
    /// Queues one console line for the game loop; `false` once the loop is gone.
    pub fn submit(&self, line: impl Into<String>) -> bool {
        self.0.send(Inbound::Console { line: line.into() }).is_ok()
    }
}

/// The world the server runs: what was opened, how missing chunks are made and where
/// everything is stored. Built by the composition root.
pub struct WorldSetup {
    /// The stored world values (seed, spawn, difficulty, ...).
    pub info: WorldInfo,
    /// Makes the overworld's chunks storage does not have.
    pub generator: Arc<dyn ChunkGenerator>,
    /// The generators of the other levels to load (M12), in any order: each level listed
    /// here whose stem the world stores (`info.dimensions`) is loaded, ticked and saved
    /// beside the overworld. A level the world stores but that is not listed here is not
    /// loaded.
    pub other_levels: Vec<(LevelId, Arc<dyn ChunkGenerator>)>,
    /// The storage adapter, already started with the inbox's [`GameInbox::io_sink`].
    pub storage: Arc<dyn WorldStorage>,
    /// The world-generation features gameplay grows (trees, huge mushrooms, bone meal
    /// vegetation; M12); `None` grows none (every tree fails as if obstructed).
    pub features: Option<Arc<dyn plank_game::world::features::FeaturePlacer>>,
}

impl std::fmt::Debug for WorldSetup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorldSetup")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

/// The application core: settings, shared state and the channel into the game loop.
pub struct Server {
    settings: Arc<ServerSettings>,
    shared: Arc<SharedState>,
    inbox: flume::Sender<Inbound>,
    /// Network credits handed to each frontend (see [`GameInbox`]).
    credit_rx: flume::Receiver<()>,
    ports: AppPorts,
}

impl Server {
    /// Creates the server and its game loop. Run the returned [`GameLoop`] on its own thread.
    ///
    /// `inbox` must be the inbox whose [`GameInbox::io_sink`] the storage in `world` reports
    /// to: storage completions then reach this loop. The server keeps the only strong sender
    /// besides the frontends, so dropping the server and every frontend ends the loop (with
    /// its shutdown sequence). `ports` are the auth adapters the frontend hands to the game.
    pub fn new(
        settings: ServerSettings,
        world: WorldSetup,
        inbox: GameInbox,
        ports: AppPorts,
    ) -> (Self, GameLoop) {
        Self::with_admin(settings, world, admin::AdminSetup::default(), inbox, ports)
    }

    /// Like [`Server::new`], with the admin lists loaded at startup and the store that saves
    /// them.
    pub fn with_admin(
        settings: ServerSettings,
        world: WorldSetup,
        admin: admin::AdminSetup,
        inbox: GameInbox,
        ports: AppPorts,
    ) -> (Self, GameLoop) {
        let settings = Arc::new(settings);
        let shared = Arc::new(SharedState::default());
        let admin = admin::AdminState::new(&settings, Arc::clone(&shared), admin);
        let io_sink = inbox.io_sink();
        let GameInbox {
            tx,
            rx,
            credit_rx,
            credit_tx,
        } = inbox;
        let game = GameLoop::new(
            Arc::clone(&settings),
            Arc::clone(&shared),
            world,
            admin,
            rx,
            credit_tx,
            &io_sink,
            ports.clone(),
        );
        (
            Self {
                settings,
                shared,
                inbox: tx,
                credit_rx,
                ports,
            },
            game,
        )
    }

    /// The driving-port implementation handed to adapters.
    pub fn frontend(&self) -> Frontend {
        Frontend::new(
            Arc::clone(&self.settings),
            Arc::clone(&self.shared),
            self.inbox.clone(),
            self.credit_rx.clone(),
            self.ports.clone(),
        )
    }

    /// Starts stopping: from now on logins are rejected and late joins kicked, then the game
    /// loop is asked to kick everyone, save and stop.
    ///
    /// The flag is set before the message is sent (`SeqCst`), so a join the loop handles
    /// after the shutdown cannot have been accepted by the frontend after this call.
    pub fn shutdown(&self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        let _ = self.inbox.send(Inbound::Shutdown);
    }

    /// The handle that feeds console lines to the game loop.
    pub fn console_input(&self) -> ConsoleInput {
        ConsoleInput(self.inbox.clone())
    }

    /// Installs what runs when a command asks the server to stop (`/stop` from a player or
    /// RCON): the composition root then stops like for a console `stop`.
    pub fn on_stop_request(&self, handler: impl Fn() + Send + 'static) {
        self.shared.stop_handler.set(handler);
        // A failure from before there was a handler is not lost.
        if self.shared.failed.load(Ordering::SeqCst) {
            self.shared.request_stop();
        }
    }

    /// The flag of [`SharedState::failed`]; it stays readable after the server is gone.
    pub fn failure_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shared.failed)
    }

    /// Installs what runs when the watchdog declares a tick hung. Without a handler the
    /// watchdog thread exits the process (vanilla's halt), which an in-process host that
    /// prefers another unwedging action can replace through this.
    pub fn on_watchdog_halt(&self, handler: impl Fn() + Send + 'static) {
        self.shared.watchdog_halt.set(handler);
    }

    /// Whether [`Server::shutdown`] was called.
    pub fn is_stopping(&self) -> bool {
        self.shared.stopping.load(Ordering::SeqCst)
    }

    /// The settings the server runs with.
    pub fn settings(&self) -> &ServerSettings {
        &self.settings
    }
}
