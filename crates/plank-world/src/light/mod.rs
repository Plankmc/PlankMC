// Portions ported from Starlight, part of Moonrise by Spottedleaf, as shipped in Paper 26.3
// (paper-server/patches/features/0003-Moonrise-optimisation-patches.patch).
// Copyright (c) Spottedleaf and the Paper contributors.
// Licensed under the GNU General Public License v3.0. See LICENSE and THIRD_PARTY_NOTICES.md.

//! Light: storage ([`LightLayer`], [`LightNibble`], [`ChunkLight`]) and the light engine, a
//! port of Starlight (Moonrise, by Spottedleaf) as Paper 26.3 runs it (design D32).
//!
//! # Using the engine
//!
//! A [`LightEngine`] holds only scratch state (queues, caches); chunks are lent to it per
//! operation through a [`LightArea`]: the 5×5 chunks around the chunk `C` the operation is
//! about. The caller moves in the chunks the engine may use (lit chunks, plus `C` itself when
//! [`LightEngine::light_chunk`] lights it) and moves them back afterwards; the
//! [`LightChunks`] trait with [`LightArea::gather`] / [`LightArea::scatter`] does both. The
//! engine reads blocks and writes light at radius 1 and reads emptiness maps at radius 2.
//!
//! | Entry point | Starlight | When |
//! |---|---|---|
//! | [`LightEngine::light_chunk`] | `lightChunk` → `light()` | LIGHT step of a chunk without trusted light |
//! | [`LightEngine::load_trusted_chunk`] | `forceLoadInChunk` + `checkChunkEdges` | LIGHT step of a chunk with trusted light |
//! | [`LightEngine::blocks_changed_in_chunk`] | `blocksChangedInChunk` | queued block and section-emptiness changes of one chunk |
//! | [`LightEngine::check_edge_sections`] / [`LightEngine::check_chunk_edges`] | `checkChunkEdges` | queued edge checks |
//! | [`LightEngine::relight_chunks`] | `relightChunks` | batch relight (`/paper fixlight`) |
//!
//! Every entry point runs the sky engine first, then the block engine (the sky engine only in
//! dimensions with sky light). Light sections written into or whose state changed are
//! reported in [`AreaChunk::changed_sky`] / [`AreaChunk::changed_block`] (Starlight's
//! `onLightUpdate`, which decides `light_update` packets), even when they end up as they were;
//! [`AreaChunk::light_modified`] tells whether the light really differs, as it is saved
//! (which decides whether the chunk must be saved again).
//! Block facts come from a [`LightTable`]. [`PendingLight`] collects a chunk's block and
//! section changes between light passes, in Paper's order (D33).
//!
//! The direction order, queue layout and FIFO order are Starlight's (L9), so the same
//! positions are written in the same order, which decides which nibbles become `Init`. The one
//! deviation is in edge checks: a position is not lowered when its expected level was
//! computed with a chunk missing from the area, as that chunk's light is unknown rather than
//! dark (see the `edges` module); with every neighbour present the engine is Starlight's.

mod block;
mod edges;
mod empty;
mod engine;
mod pending;
mod queue;
mod relight;
mod sky;
mod storage;
mod table;

#[cfg(test)]
mod tests;

pub use engine::{AreaChunk, LightArea, LightChunks, LightEngine, SectionBits};
pub use pending::{BlockPosSet, PendingLight, java_hash};
pub use storage::{ChunkLight, LAYER_BYTES, LightKind, LightLayer, LightNibble, LightOrigin};
pub use table::{
    Direction, FaceMask, LightProps, LightTable, SyntheticLightTable, VanillaLightTable,
    faces_occlude,
};
