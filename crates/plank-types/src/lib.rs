//! # plank-types
//!
//! **Layer:** foundation (pure, no I/O, no internal dependencies).
//!
//! Small value types that every other Plank crate speaks: namespaced identifiers, block and
//! chunk coordinates, vectors, game modes, player profiles and text components. Nothing in
//! here knows about the network protocol, storage formats or the game loop.

#![forbid(unsafe_code)]

mod game_mode;
mod identifier;
mod log_text;
mod pos;
mod profile;
pub mod text;
mod unsupported;
mod vec;

pub use game_mode::{Difficulty, GameMode};
pub use identifier::{Identifier, IdentifierError};
pub use log_text::{log_line, log_text};
pub use pos::{BlockPos, ChunkPos, SectionPos};
pub use profile::{
    GameProfile, ProfileBody, ProfileProperty, ResolvableProfile, SkinPatch, offline_uuid,
};
pub use text::TextComponent;
pub use unsupported::UnsupportedSettings;
pub use vec::Vec3;
