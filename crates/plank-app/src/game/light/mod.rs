//! Light in the game loop (M8, design D33–D36): the lighting step that lights chunks once
//! they are loaded, the per-tick light pass over block changes, and the `light_update`
//! broadcast.
//!
//! * **Lighting step** ([`ChunkManager::run_lighting`], run by the chunk manager's tick after
//!   generation): every chunk that becomes `Ready` is queued and lit, at most
//!   `[light] chunks-per-tick` per tick, first `Ready` first. A chunk whose light was trusted
//!   from disk gets Starlight's load-time treatment (emptiness maps, the 3×3×3 nibble set,
//!   edge checks); any other chunk is lit from scratch. Like Paper's Starlight (its LIGHT step
//!   needs no lit neighbours), a chunk is lit as soon as it is loaded, with whichever neighbours
//!   are already lit; neighbours lit later write into it and check its edges. Until then a
//!   missing neighbour's light is unknown, not dark: edge checks do not lower the positions
//!   whose expected level depends on it, so the outermost loaded ring keeps the light that
//!   reached it from beyond (where Paper has its neighbours loaded with their saved light). A
//!   chunk may be sent once it and its 8 neighbours are lit ([`ChunkManager::is_sendable`]), so
//!   its light is complete when a client first sees it, and the loaded square needs no extra
//!   ring (the outermost sent chunks are one ring inside it).
//! * **Light pass** ([`pass`], tick step 6d): the light work the world outbox collected since
//!   the last pass ([`LightWork`] records, in push order) is grouped per chunk in a
//!   [`PendingLight`] (changed positions in Paper's `HashSet` order, D33; the latest emptiness
//!   value per section) and handed to the engine chunk by chunk, first changed chunk first.
//!   Work for chunks that are not lit is dropped, as Paper ignores chunks below `LIGHT`: their
//!   lighting step sees the change anyway.
//! * **Broadcast** ([`broadcast`], tick step 6a, before the block updates): each holder whose
//!   light sections changed since the last broadcast sends one `light_update` with exactly
//!   those sections (L11) to the players for whom the chunk is a border chunk, whether or not
//!   the chunk ticks (spike S6). All light packets of a tick precede its block updates, which
//!   is what S6 observed for an edited chunk and its neighbours.
//!
//! # Persistence (D36)
//!
//! A chunk's [`LightOrigin`](plank_world::LightOrigin) says how its light is saved: `Trusted`
//! light is written in Starlight form and trusted again on reload, `Computed` light is written
//! so that Paper and vanilla relight the chunk. When the engine changes a chunk's light, as
//! it is saved ([`AreaChunk::light_modified`](plank_world::light::AreaChunk::light_modified):
//! a level written and restored, or rewritten with the same value, is no change, although its
//! section still goes into the next `light_update`):
//!
//! * with `[light] write-trusted = true` (the default since the M7+M8 close) the chunk becomes
//!   `Trusted` and is marked unsaved, so its light is written in Starlight form;
//! * with `write-trusted = false` the chunk becomes `Computed`; a chunk that was `Trusted`
//!   (Paper's light) is also marked unsaved, so the stale trusted copy on disk is replaced by
//!   one Paper relights. Plank's own light is never worth saving then.
//!
//! A block change that needs light work (different light properties, or a section whose
//! emptiness flips) makes the chunk `Computed` at once (R35); one that needs none, like an
//! observer powering up, leaves the light and its origin as they are. With `write-trusted` the
//! light pass that runs a chunk's block changes makes it `Trusted` again (saved again if that
//! changes its origin), whether or not its light changed as saved: a lamp switched off and
//! back on within one tick leaves the light as it was, and it matches the blocks.

mod packets;
mod step;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;

use indexmap::IndexSet;
use plank_types::ChunkPos;
use plank_world::light::{LightEngine, SectionBits};

#[cfg(doc)]
use super::chunks::ChunkManager;
#[cfg(doc)]
use plank_game::world::events::LightWork;
#[cfg(doc)]
use plank_world::light::PendingLight;

pub(crate) use packets::broadcast;
pub use packets::{is_border_chunk, light_update};
pub use step::light_in_order;
pub(crate) use step::pass;

/// The default of `[light] chunks-per-tick` (D34).
pub const DEFAULT_CHUNKS_PER_TICK: usize = 32;

/// The `[light]` settings of `plank.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightSettings {
    /// How many chunks the lighting step may light per tick (at least one is lit).
    pub chunks_per_tick: usize,
    /// Whether light Plank computed is saved as trusted Starlight light (D36, on by default).
    pub write_trusted: bool,
}

impl LightSettings {
    /// The default budget with `write-trusted` off: computed light is saved so that Paper and
    /// vanilla relight it.
    pub const UNTRUSTED: Self = Self {
        chunks_per_tick: DEFAULT_CHUNKS_PER_TICK,
        write_trusted: false,
    };
}

impl Default for LightSettings {
    fn default() -> Self {
        Self {
            chunks_per_tick: DEFAULT_CHUNKS_PER_TICK,
            write_trusted: true,
        }
    }
}

/// The light state of one chunk holder.
#[derive(Debug, Clone, Default)]
pub(crate) struct HolderLight {
    /// The lighting step ran for the chunk (Starlight's `LIGHT` status and light-correct
    /// flag): the engine may use it as a neighbour, and it may be sent.
    pub lit: bool,
    /// Sky light sections changed since the last broadcast (vanilla's
    /// `skyChangedLightSectionFilter`).
    pub sky: SectionBits,
    /// Block light sections changed since the last broadcast.
    pub block: SectionBits,
}

/// One level's light engine and light queues, owned by its chunk manager.
#[derive(Debug, Default)]
pub(crate) struct Lighting {
    /// The engine's scratch state.
    pub engine: LightEngine,
    /// The `[light]` settings.
    pub settings: LightSettings,
    /// Chunks waiting for the lighting step, in the order they became `Ready`.
    pub queue: VecDeque<ChunkPos>,
    /// Holders with changed light sections since the last broadcast, first change first.
    pub changed: IndexSet<ChunkPos>,
}
