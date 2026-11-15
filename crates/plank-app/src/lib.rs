//! # plank-app
//!
//! **Layer:** application. Depends on domain crates, ports and the protocol contract; never on
//! adapters and never on an async runtime.
//!
//! * [`Server`] is the application core. It implements the driving ports from `plank-ports`
//!   (status, login, configuration, game gateway) through [`Frontend`].
//! * [`GameLoop`] owns all mutable game state and runs on one dedicated thread at 20 TPS
//!   (single-threaded driver semantics, like vanilla and Paper). The network adapter talks to
//!   it only through channels, so the loop can later be replaced by a regionised driver
//!   (ADR 0004) without touching game rules.

#![forbid(unsafe_code)]

mod configuration;
mod frontend;
pub mod game;
mod inbox;
pub mod pregen;
mod settings;

pub use frontend::Frontend;
pub use game::{GameLoop, Inbound};
pub use settings::ServerSettings;

use std::sync::{Arc, Mutex};

use plank_ports::ChunkGenerator;

/// Shared, read-mostly state visible outside the game thread (status pings, login checks).
#[derive(Debug, Default)]
pub struct SharedState {
    /// Online players as `(name, uuid)`, in join order.
    pub players: Mutex<Vec<(String, uuid::Uuid)>>,
}

/// The application core: settings, shared state and the channel into the game loop.
pub struct Server {
    settings: Arc<ServerSettings>,
    shared: Arc<SharedState>,
    inbox: flume::Sender<Inbound>,
}

impl Server {
    /// Creates the server and its game loop. Run the returned [`GameLoop`] on its own thread.
    pub fn new(settings: ServerSettings, generator: Box<dyn ChunkGenerator>) -> (Self, GameLoop) {
        let settings = Arc::new(settings);
        let shared = Arc::new(SharedState::default());
        let (tx, rx) = flume::unbounded();
        let game = GameLoop::new(Arc::clone(&settings), Arc::clone(&shared), generator, rx);
        (
            Self {
                settings,
                shared,
                inbox: tx,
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
        )
    }

    /// Asks the game loop to kick everyone, save and stop.
    pub fn shutdown(&self) {
        let _ = self.inbox.send(Inbound::Shutdown);
    }

    /// The settings the server runs with.
    pub fn settings(&self) -> &ServerSettings {
        &self.settings
    }
}
