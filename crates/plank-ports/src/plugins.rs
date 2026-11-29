//! The plugin host port (ADR 0022): what a plugin host adapter (a WASM host, later a JVM
//! bridge, or a proxy helper such as a Floodgate backend) offers the application besides the
//! game hooks.
//!
//! The game hooks themselves (`plank_game::hooks::GameHooks`) are defined in the domain,
//! because the rules call them; a host adapter implements both that trait and
//! [`PluginHost`], and the composition root installs both. This crate does not depend on the
//! domain's game crate, so the adapters that only need the network ports keep building in
//! parallel with it.
//!
//! Plugin messages are play-state `custom_payload` packets. The application routes a message
//! by its channel to the [`ChannelHandler`] registered for it and sends the handler's answers;
//! `minecraft:register` and `minecraft:unregister` are handled by the application itself, as
//! Paper does. Messages carry the player's UUID and plain bytes, never game state.

use std::sync::Arc;

use bytes::Bytes;

/// One plugin message: the player it comes from or goes to, the channel and the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelMessage {
    /// The player's UUID.
    pub player: u128,
    /// The channel, e.g. `floodgate:skin`.
    pub channel: String,
    /// The payload (the rest of the packet).
    pub data: Bytes,
}

/// Handles the messages of the channels it is registered for.
pub trait ChannelHandler: Send + Sync {
    /// A player sent `message` on one of the handler's channels. Returns the messages to send
    /// back, each to its own player (an offline player's are dropped).
    fn on_message(&self, message: &ChannelMessage) -> Vec<ChannelMessage>;
}

/// A plugin host, as the application sees it.
pub trait PluginHost: Send + Sync {
    /// The host's name, for logs.
    fn name(&self) -> &str;

    /// The incoming channels the host listens on, each with its handler. The application
    /// registers them at startup and announces them to every joining player with
    /// `minecraft:register`, as Paper does. Defaults to none.
    fn channels(&self) -> Vec<(String, Arc<dyn ChannelHandler>)> {
        Vec::new()
    }
}

/// No plugin host: no channels.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPlugins;

impl PluginHost for NoPlugins {
    fn name(&self) -> &'static str {
        "none"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_plugins_listen_on_nothing() {
        assert_eq!(NoPlugins.name(), "none");
        assert!(NoPlugins.channels().is_empty());
    }
}
