//! # plank-mojang
//!
//! **Layer:** adapter.
//!
//! The runtime copy of Mojang's official server jar, for the kinds of content Plank may not
//! redistribute and for the data-driven registry data: the English translations
//! (`assets/minecraft/lang/en_us.json`), the structure templates
//! (`data/minecraft/structure/**/*.nbt`), the synchronized registry entries, the context
//! and enchantment providers, the resolved tags, the villager trades, the worldgen
//! registries, the recipes and the advancements. The jar is
//! downloaded from Mojang's launcher manifest into `cache/mojang_<version>.jar` next to the
//! server and verified against the release's pinned SHA-1; the server jar inside it is
//! extracted, checked against its own pin at every start, and read with a zip reader (no
//! Java); see [`cache`]. [`lang`] filters the translations, [`templates`] converts the
//! templates into the dense-grid JSON the world generation layers use, and [`registry_data`]
//! reads the registry entries, the worldgen registries, the derived biome generation
//! settings, the recipes and the advancements of the built-in data pack.
//!
//! Everything else Plank needs from the game (block states, packets and loot tables)
//! are facts committed under `data/<version>/`. The translations, templates, registry
//! data, providers, tags, trades, worldgen registries, recipes and advancements are not: a server starts
//! without them only by failing, before the world opens, with a message saying which
//! jar is missing and where it belongs.
//!
//! One [`version::GameVersion`] per supported release keeps the expected checksum (and the
//! inner jar path) of each release apart: 26.3 and 26.4.

#![forbid(unsafe_code)]

pub mod cache;
pub mod lang;
pub mod registry_data;
pub mod templates;
pub mod testing;
pub mod version;

pub use cache::Assets;
pub use templates::TemplateSelection;
pub use version::{GAME_VERSIONS, GameVersion, current, game_version};
