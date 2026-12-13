//! # plank-mojang
//!
//! **Layer:** adapter.
//!
//! The runtime copy of Mojang's official server jar, for the two kinds of creative content
//! Plank may not redistribute: the English translations (`assets/minecraft/lang/en_us.json`)
//! and the structure templates (`data/minecraft/structure/**/*.nbt`). The jar is downloaded
//! from Mojang's launcher manifest into `cache/mojang_<version>.jar` next to the server,
//! verified against the release's pinned SHA-1, and read with a zip reader (no Java); see
//! [`cache`]. [`lang`] filters the translations and [`templates`] converts the templates into
//! the dense-grid JSON the world generation layers use.
//!
//! Everything else Plank needs from the game (registries, block states, packets, tags, loot,
//! recipes, world generation JSON) are facts committed under `data/<version>/`. The
//! translations and templates are not: a server starts without them only by failing, before
//! the world opens, with a message saying which jar is missing and where it belongs.
//!
//! One [`version::GameVersion`] per supported release keeps the expected checksum (and the
//! inner jar path) of each release apart: 26.3 today, 26.4 on its branch.

#![forbid(unsafe_code)]

pub mod cache;
pub mod lang;
pub mod templates;
pub mod testing;
pub mod version;

pub use cache::Assets;
pub use templates::TemplateSelection;
pub use version::{GAME_VERSIONS, GameVersion, current, game_version};
