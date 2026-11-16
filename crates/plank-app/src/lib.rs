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

mod configuration;
mod frontend;
pub mod game;
mod inbox;
pub mod pregen;
mod settings;

pub use frontend::Frontend;
pub use game::{GameLoop, Inbound};
pub use inbox::GameInbox;
pub use settings::{ServerSettings, StorageTuning};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use plank_ports::{ChunkGenerator, ProfileKeyAuthority, UserCache, WorldInfo, WorldStorage};

/// The driven authentication adapters the application consumes (frozen for M5).
///
/// Built by the composition root and stored by [`Server`]; the game loop uses them for signed
/// chat and renames and the frontend for the secure-chat status flag. No ambient defaults:
/// every caller supplies both ports explicitly.
#[derive(Clone)]
pub struct AppPorts {
    /// The services profile-key set (chat signing).
    pub profile_keys: Arc<dyn ProfileKeyAuthority>,
    /// The per-player name cache.
    pub user_cache: Arc<dyn UserCache>,
}

/// Shared, read-mostly state visible outside the game thread (status pings, login checks).
#[derive(Debug, Default)]
pub struct SharedState {
    /// Online players as `(name, uuid)`, in join order.
    pub players: Mutex<Vec<(String, uuid::Uuid)>>,
    /// Set once the server starts stopping: logins are rejected and late joins kicked, so no
    /// player enters the game after the shutdown sequence started (G12).
    pub stopping: AtomicBool,
}

/// The world the server runs: what was opened, how missing chunks are made and where
/// everything is stored. Built by the composition root.
pub struct WorldSetup {
    /// The stored world values (seed, spawn, difficulty, ...).
    pub info: WorldInfo,
    /// Makes chunks storage does not have.
    pub generator: Arc<dyn ChunkGenerator>,
    /// The storage adapter, already started with the inbox's [`GameInbox::io_sink`].
    pub storage: Arc<dyn WorldStorage>,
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
        let settings = Arc::new(settings);
        let shared = Arc::new(SharedState::default());
        let GameInbox { tx, rx } = inbox;
        let game = GameLoop::new(
            Arc::clone(&settings),
            Arc::clone(&shared),
            world,
            rx,
            ports.clone(),
        );
        (
            Self {
                settings,
                shared,
                inbox: tx,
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

    /// Whether [`Server::shutdown`] was called.
    pub fn is_stopping(&self) -> bool {
        self.shared.stopping.load(Ordering::SeqCst)
    }

    /// The settings the server runs with.
    pub fn settings(&self) -> &ServerSettings {
        &self.settings
    }
}
