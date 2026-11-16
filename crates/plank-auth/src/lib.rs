//! # plank-auth
//!
//! **Layer:** adapter.
//!
//! Implements the driven authentication ports: Mojang session `hasJoined` and endpoint discovery,
//! the services profile-key set, the per-player name cache and Velocity/BungeeCord forwarding.
//!
//! The adapter is synchronous and blocking: it reaches the network through one `ureq` agent
//! configured by the composition root. It never uses tokio (the network layer calls the ports
//! inside `spawn_blocking`) and never depends on `plank-config` or `plank-app`; adapters do not
//! depend on each other. Secrets, keys and ciphertext are never logged.

#![forbid(unsafe_code)]
