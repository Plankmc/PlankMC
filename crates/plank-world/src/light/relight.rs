// Portions ported from Starlight, part of Moonrise by Spottedleaf, as shipped in Paper 26.3
// (paper-server/patches/features/0003-Moonrise-optimisation-patches.patch).
// Copyright (c) Spottedleaf and the Paper contributors.
// Licensed under the GNU General Public License v3.0. See LICENSE and THIRD_PARTY_NOTICES.md.

//! Batch relighting (`relightChunks`, behind `/paper fixlight`): every chunk of a set is lit
//! from scratch together with its lit neighbours, pulling edge levels from neighbours lit
//! earlier in the batch instead of running edge checks.
//!
//! Ported from Starlight (Moonrise) by Spottedleaf, as shipped in Paper 26.3
//! (`0003-Moonrise-optimisation-patches.patch`), GPLv3.

use std::collections::{HashMap, HashSet};

use plank_data::dimension::DimensionType;
use plank_types::ChunkPos;

use super::engine::{AreaChunk, LightArea, LightChunks, LightEngine};
use super::storage::{ChunkLight, LightKind, LightNibble, LightOrigin};
use super::table::LightTable;

/// The order in which a chunk's neighbourhood is lit: the chunk, its sides, its corners.
const NEIGHBOUR_ORDER: [(i32, i32); 9] = [
    (0, 0),
    (-1, 0),
    (0, -1),
    (1, 0),
    (0, 1),
    (-1, 1),
    (1, 1),
    (-1, -1),
    (1, -1),
];

/// What the batch keeps per lit chunk: its new nibbles and emptiness map of one kind.
struct BatchChunk {
    nibbles: Vec<LightNibble>,
    emptiness: Option<Box<[bool]>>,
}

impl LightEngine {
    /// Relights `positions` (in the given order; a breadth-first order from the centre of the
    /// region is fastest), sky first, then block. Chunks that `chunks` does not offer are
    /// skipped. Every relit chunk gets new nibbles of both kinds, its emptiness maps, and all
    /// its light sections marked changed (Paper then sends it a full `light_update`);
    /// [`AreaChunk::light_modified`] tells whether its light differs from what it held.
    /// Neighbours outside the set are lit in the batch to provide light but keep their own.
    /// Returns the number of chunks relit.
    pub fn relight_chunks<W: LightChunks + ?Sized, T: LightTable + ?Sized>(
        &mut self,
        chunks: &mut W,
        dimension: &DimensionType,
        table: &T,
        positions: &[ChunkPos],
    ) -> usize {
        let mut relit = 0;
        let kinds: &[LightKind] = if dimension.has_skylight {
            &[LightKind::Sky, LightKind::Block]
        } else {
            &[LightKind::Block]
        };
        let wanted: HashSet<ChunkPos> = positions.iter().copied().collect();
        for &kind in kinds {
            relit = self.relight_kind(chunks, dimension, table, positions, &wanted, kind);
        }
        relit
    }

    fn relight_kind<W: LightChunks + ?Sized, T: LightTable + ?Sized>(
        &mut self,
        chunks: &mut W,
        dimension: &DimensionType,
        table: &T,
        positions: &[ChunkPos],
        wanted: &HashSet<ChunkPos>,
        kind: LightKind,
    ) -> usize {
        let light_sections = dimension.section_count() + 2;
        let mut batch: HashMap<ChunkPos, BatchChunk> = HashMap::new();
        let mut relit = 0;
        for &pos in positions {
            if peek_sections(chunks, pos).is_none() {
                continue;
            }
            for (dx, dz) in NEIGHBOUR_ORDER {
                let neighbour = ChunkPos::new(pos.x + dx, pos.z + dz);
                if batch.contains_key(&neighbour) {
                    continue;
                }
                let Some(sections) = peek_sections(chunks, neighbour) else {
                    continue;
                };

                // The working set: the neighbours already lit in this batch, and the chunk.
                let mut area = LightArea::new(neighbour, dimension);
                for dz2 in -1..=1 {
                    for dx2 in -1..=1 {
                        let around = ChunkPos::new(neighbour.x + dx2, neighbour.z + dz2);
                        if around == neighbour {
                            continue;
                        }
                        let Some(lit) = batch.remove(&around) else {
                            continue;
                        };
                        let Some(around_sections) = peek_sections(chunks, around) else {
                            batch.insert(around, lit);
                            continue;
                        };
                        let light = batch_light(kind, lit, light_sections);
                        if let Err(chunk) =
                            area.insert(around, AreaChunk::new(around_sections, light))
                        {
                            batch.insert(around, unbatch(kind, chunk));
                        }
                    }
                }
                let fresh = ChunkLight::null(light_sections);
                if area
                    .insert(neighbour, AreaChunk::new(sections, fresh))
                    .is_err()
                {
                    for (around, chunk) in area.into_chunks() {
                        batch.insert(around, unbatch(kind, chunk));
                    }
                    continue;
                }

                if self.begin(&mut area, kind, false, true) {
                    let mut empty: Vec<Option<bool>> =
                        area.get(neighbour).map_or_else(Vec::new, |chunk| {
                            chunk.sections.iter().map(|s| Some(s.is_empty())).collect()
                        });
                    self.handle_empty_section_changes(&mut empty, true);
                    self.light_chunk_kind(table, false);
                    self.end(&mut area);
                }
                for (around, chunk) in area.into_chunks() {
                    let lit = unbatch(kind, chunk);
                    if around == neighbour && wanted.contains(&neighbour) {
                        set_emptiness(chunks, neighbour, kind, lit.emptiness.clone());
                    }
                    batch.insert(around, lit);
                }
            }

            // The chunk and its whole neighbourhood are lit: store its nibbles.
            let Some(lit) = batch.get(&pos) else {
                continue;
            };
            let Some(mut chunk) = chunks.take_chunk(pos) else {
                continue;
            };
            let old = chunk.light.take_nibbles(kind);
            chunk.light.put_nibbles(kind, lit.nibbles.clone());
            for (index, nibble) in old.into_iter().enumerate() {
                chunk.record_original(kind, index, nibble);
            }
            let changed = match kind {
                LightKind::Sky => &mut chunk.changed_sky,
                LightKind::Block => &mut chunk.changed_block,
            };
            for index in 0..light_sections {
                changed.insert(index);
            }
            chunks.put_chunk(pos, chunk);
            relit += 1;
        }
        relit
    }
}

/// The sections of an available chunk, without keeping it.
fn peek_sections<W: LightChunks + ?Sized>(
    chunks: &mut W,
    pos: ChunkPos,
) -> Option<Vec<std::sync::Arc<crate::Section>>> {
    let chunk = chunks.take_chunk(pos)?;
    let sections = chunk.sections.clone();
    chunks.put_chunk(pos, chunk);
    Some(sections)
}

/// Sets a chunk's emptiness map of one kind.
fn set_emptiness<W: LightChunks + ?Sized>(
    chunks: &mut W,
    pos: ChunkPos,
    kind: LightKind,
    map: Option<Box<[bool]>>,
) {
    if let Some(mut chunk) = chunks.take_chunk(pos) {
        chunk.light.put_emptiness(kind, map);
        chunks.put_chunk(pos, chunk);
    }
}

/// A batch chunk as light for the working set.
fn batch_light(kind: LightKind, lit: BatchChunk, light_sections: usize) -> ChunkLight {
    let mut light = ChunkLight::null(light_sections).with_origin(LightOrigin::Computed);
    light.put_nibbles(kind, lit.nibbles);
    light.put_emptiness(kind, lit.emptiness);
    light
}

/// The batch data of a working-set chunk.
fn unbatch(kind: LightKind, mut chunk: AreaChunk) -> BatchChunk {
    BatchChunk {
        nibbles: chunk.light.take_nibbles(kind),
        emptiness: chunk.light.take_emptiness(kind),
    }
}
