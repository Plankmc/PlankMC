//! Debug subscriptions (M9 design D30): the `minecraft:neighbor_updates` order oracle served to
//! operators.
//!
//! A player's requested set from `debug_subscription_request` is stored and is effective only
//! while the player is an op (checked every tick). The updater's listener is on for a tick when
//! an effective subscriber existed at the end of the previous tick; each reported position
//! becomes a `debug/event` to the effective subscribers tracking that chunk, through the
//! outbox in order. Other subscriptions are accepted and ignored.
//!
//! W0 stub (package DTC): requests are stored and forgotten when the player leaves.

use plank_ports::ConnectionId;
use rustc_hash::FxHashMap;

/// The `minecraft:debug_subscription` registry id of `minecraft:neighbor_updates`.
pub(crate) const NEIGHBOR_UPDATES: i32 = 14;

/// Every player's requested debug subscriptions.
#[derive(Debug, Default)]
pub(crate) struct DebugSubscriptions {
    requested: FxHashMap<ConnectionId, Vec<i32>>,
}

impl DebugSubscriptions {
    /// Stores the set a player requested (`debug_subscription_request` replaces it).
    pub fn request(&mut self, connection: ConnectionId, subscriptions: Vec<i32>) {
        if subscriptions.is_empty() {
            self.requested.remove(&connection);
        } else {
            self.requested.insert(connection, subscriptions);
        }
    }

    /// The set a player requested.
    pub fn requested(&self, connection: ConnectionId) -> &[i32] {
        self.requested.get(&connection).map_or(&[], Vec::as_slice)
    }

    /// Forgets a player who left.
    pub fn player_left(&mut self, connection: ConnectionId) {
        self.requested.remove(&connection);
    }
}
