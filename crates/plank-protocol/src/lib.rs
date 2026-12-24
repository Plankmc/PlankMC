//! # plank-protocol
//!
//! **Layer:** contract (the "published language" between the application and the network
//! adapter, see ADR 0002). Depends on foundation crates only.
//!
//! * [`Encode`] / [`Decode`]: the wire codec traits, implemented for primitives and for the
//!   protocol types in [`types`]. Packet structs derive them field by field.
//! * [`packets`]: packet structs per connection state and direction, with ids generated from
//!   the vanilla data generator ([`ids`]).
//! * [`frame`]: length-prefixed framing and zlib compression, as a sans-IO state machine that
//!   the network adapter drives.
//! * [`crypto`]: RSA key generation/decryption, AES-128/CFB8, the signed server hash and
//!   signature verification for login, proxies and signed chat.
//!
//! Nothing here performs I/O or knows about async runtimes, so everything is unit-testable and
//! reusable by test clients.

#![forbid(unsafe_code)]

// Lets the derive macros refer to `::plank_protocol` from inside this crate too.
extern crate self as plank_protocol;

mod codec;
pub mod crypto;
pub mod frame;
pub mod game_rule_wire;
pub mod packets;
pub mod session_crypto;
pub mod text;
pub mod types;
pub mod version;
pub mod version_ids;

/// Packet ids per connection state and direction, generated from `data/<version>/packets.json`.
#[rustfmt::skip]
#[path = "generated/packet_ids.rs"]
pub mod ids;

/// 26.3 packet ids, for the protocol boundary and the 26.3-speaking test client (ADR 0030
/// amendment A1: the engine runs on the canonical tables, a 26.3 session reads this table).
#[rustfmt::skip]
#[path = "generated/packet_ids_26_3.rs"]
pub mod ids_26_3;

pub use codec::{Decode, DecodeError, Encode, EncodeError, Packet, decode_exact, encode_packet};
pub use plank_macros::{Decode, Encode, Packet};

/// The connection states of the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    /// The first packet of every connection.
    Handshake,
    /// Server list ping.
    Status,
    /// Authentication, encryption and compression setup.
    Login,
    /// Registry and resource synchronization before (or between) play sessions.
    Configuration,
    /// In game.
    Play,
}
