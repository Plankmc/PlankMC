//! The lighting step, the light pass and lighting outside the chunk manager (see the module
//! documentation of [`super`]).

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use indexmap::{IndexMap, IndexSet};
use plank_data::dimension::DimensionType;
use plank_game::world::events::LightWork;
use plank_types::ChunkPos;
use plank_world::light::{
    AreaChunk, LightArea, LightChunks, LightEngine, PendingLight, VanillaLightTable,
};
use plank_world::{Chunk, ChunkLight, LightOrigin};
use rustc_hash::FxHashMap;

use super::super::chunks::{ChunkHolder, ChunkManager, HolderState};

/// The holders of a chunk manager as the engine's chunk source: lit `Ready` chunks, plus the
/// chunk being lit.
struct HolderSource<'a> {
    holders: &'a mut FxHashMap<ChunkPos, ChunkHolder>,
    /// The chunk the lighting step lights now (offered although it is not lit yet).
    lighting: Option<ChunkPos>,
    write_trusted: bool,
    changed: &'a mut IndexSet<ChunkPos>,
}

impl LightChunks for HolderSource<'_> {
    fn take_chunk(&mut self, pos: ChunkPos) -> Option<AreaChunk> {
        let holder = self.holders.get_mut(&pos)?;
        if !holder.light.lit && self.lighting != Some(pos) {
            return None;
        }
        let HolderState::Ready { chunk, .. } = &mut holder.state else {
            return None;
        };
        Some(AreaChunk::new(
            chunk.sections().to_vec(),
            chunk.take_light(),
        ))
    }

    fn put_chunk(&mut self, pos: ChunkPos, chunk: AreaChunk) {
        let Some(holder) = self.holders.get_mut(&pos) else {
            return;
        };
        let HolderState::Ready { chunk: stored, .. } = &mut holder.state else {
            return;
        };
        let modified = chunk.light_modified();
        let AreaChunk {
            light,
            changed_sky,
            changed_block,
            ..
        } = chunk;
        // Every section Starlight reports goes into the next `light_update`, even when its
        // light ended up as it was.
        if !changed_sky.is_empty() || !changed_block.is_empty() {
            for index in changed_sky.iter() {
                holder.light.sky.insert(index);
            }
            for index in changed_block.iter() {
                holder.light.block.insert(index);
            }
            self.changed.insert(pos);
        }
        // Only light that really changed is saved again.
        if !modified {
            stored.put_light(light);
            return;
        }
        let (light, unsaved) = light_after_change(light, self.write_trusted);
        stored.put_light(light);
        if unsaved {
            stored.mark_unsaved();
        }
    }
}

impl HolderSource<'_> {
    /// After the light pass ran the block changes of the chunk at `pos`: with `write-trusted`
    /// its light now matches its blocks, so it is trusted again even when it ended up as it
    /// was (a lamp switched off and back on within one tick made the chunk `Computed` but
    /// changed nothing as saved). The chunk is saved again when that changes its origin.
    fn ran_block_changes(&mut self, pos: ChunkPos) {
        if !self.write_trusted {
            return;
        }
        let Some(holder) = self.holders.get_mut(&pos) else {
            return;
        };
        let HolderState::Ready { chunk, .. } = &mut holder.state else {
            return;
        };
        if chunk.light().origin() != LightOrigin::Trusted {
            let light = chunk.take_light();
            chunk.put_light(light.with_origin(LightOrigin::Trusted));
            chunk.mark_unsaved();
        }
    }
}

/// The origin policy of the module documentation for light the engine just changed (as it is
/// saved, [`AreaChunk::light_modified`]): the new light, and whether the chunk must be saved
/// again.
fn light_after_change(light: ChunkLight, write_trusted: bool) -> (ChunkLight, bool) {
    if write_trusted {
        let light = if light.origin() == LightOrigin::Trusted {
            light
        } else {
            light.with_origin(LightOrigin::Trusted)
        };
        (light, true)
    } else if light.origin() == LightOrigin::Trusted {
        (light.with_origin(LightOrigin::Computed), true)
    } else {
        (light, false)
    }
}

impl ChunkManager {
    /// Queues a chunk that just became `Ready` for the lighting step.
    pub(crate) fn queue_lighting(&mut self, pos: ChunkPos) {
        self.lighting.queue.push_back(pos);
    }

    /// The lighting step (see the module documentation): lights queued chunks, at most
    /// `chunks-per-tick` (at least one). Returns how many chunks were lit.
    pub(crate) fn run_lighting(&mut self) -> u32 {
        let budget = self.lighting.settings.chunks_per_tick.max(1);
        let dimension = self.dimension();
        let mut lit = 0;
        while lit < budget {
            let Some(pos) = self.lighting.queue.pop_front() else {
                break;
            };
            // Stale entries: the holder was unloaded (and maybe re-created and lit since).
            let Some(trusted) = self
                .holders
                .get(&pos)
                .filter(|h| !h.light.lit)
                .and_then(ChunkHolder::chunk)
                .map(|chunk| chunk.light().origin() == LightOrigin::Trusted)
            else {
                continue;
            };
            let lighting = &mut self.lighting;
            let mut source = HolderSource {
                holders: &mut self.holders,
                lighting: Some(pos),
                write_trusted: lighting.settings.write_trusted,
                changed: &mut lighting.changed,
            };
            let mut area = LightArea::gather(&mut source, pos, dimension);
            if trusted {
                lighting
                    .engine
                    .load_trusted_chunk(&mut area, &VanillaLightTable);
            } else {
                lighting.engine.light_chunk(&mut area, &VanillaLightTable);
            }
            area.scatter(&mut source);
            if let Some(holder) = self.holders.get_mut(&pos) {
                holder.light.lit = true;
                self.push_transition(super::super::chunks::ChunkTransition::Lit(pos));
            }
            lit += 1;
        }
        u32::try_from(lit).unwrap_or(u32::MAX)
    }

    /// Whether the chunk at `pos` is `Ready` and lit.
    pub(crate) fn is_lit(&self, pos: ChunkPos) -> bool {
        self.holders
            .get(&pos)
            .is_some_and(|h| h.light.lit && h.is_ready())
    }
}

/// The light pass of tick step 6d (see the module documentation): runs `work`, in push
/// order, grouped per lit chunk.
pub(crate) fn pass(chunks: &mut ChunkManager, work: Vec<LightWork>) {
    if work.is_empty() {
        return;
    }
    let dimension = chunks.dimension();
    let section_count = dimension.section_count();
    let mut tasks: IndexMap<ChunkPos, PendingLight> = IndexMap::new();
    for item in work {
        match item {
            LightWork::CheckBlock(pos) => {
                let chunk = pos.chunk();
                if chunks.is_lit(chunk) {
                    tasks.entry(chunk).or_default().block_changed(pos);
                }
            }
            LightWork::SectionEmptiness { section, empty } => {
                let chunk = ChunkPos::new(section.x, section.z);
                let index = i64::from(section.y) - i64::from(dimension.min_section_y());
                let Ok(index) = usize::try_from(index) else {
                    continue;
                };
                if chunks.is_lit(chunk) {
                    tasks
                        .entry(chunk)
                        .or_default()
                        .section_changed(index, section_count, empty);
                }
            }
        }
    }
    let lighting = &mut chunks.lighting;
    let mut source = HolderSource {
        holders: &mut chunks.holders,
        lighting: None,
        write_trusted: lighting.settings.write_trusted,
        changed: &mut lighting.changed,
    };
    for (pos, mut task) in tasks {
        let positions = task.positions();
        let mut area = LightArea::gather(&mut source, pos, dimension);
        lighting.engine.blocks_changed_in_chunk(
            &mut area,
            &VanillaLightTable,
            &positions,
            task.sections_mut(),
        );
        area.scatter(&mut source);
        source.ran_block_changes(pos);
    }
}

/// Chunks in a map as the engine's chunk source (lighting outside the chunk manager).
struct MapChunks<'a, S> {
    chunks: &'a mut HashMap<ChunkPos, Chunk, S>,
    lit: &'a HashSet<ChunkPos>,
    lighting: ChunkPos,
}

impl<S: BuildHasher> LightChunks for MapChunks<'_, S> {
    fn take_chunk(&mut self, pos: ChunkPos) -> Option<AreaChunk> {
        if pos != self.lighting && !self.lit.contains(&pos) {
            return None;
        }
        let chunk = self.chunks.get_mut(&pos)?;
        Some(AreaChunk::new(
            chunk.sections().to_vec(),
            chunk.take_light(),
        ))
    }

    fn put_chunk(&mut self, pos: ChunkPos, chunk: AreaChunk) {
        if let Some(stored) = self.chunks.get_mut(&pos) {
            stored.put_light(chunk.light);
        }
    }
}

/// Lights the chunks of `order` one after the other, like the lighting step does. The chunks
/// of `chunks` that are not in `order` count as lit already; each chunk of `order` is lit
/// with those and the chunks of `order` lit before it as its lit neighbours, trusted light
/// with Starlight's load-time treatment, any other from scratch. Positions missing from
/// `chunks` are skipped. Origins and unsaved flags are left as they are (callers decide how
/// the light is saved).
///
/// Used by pregeneration with `write-trusted` and by the fixture relight tests.
pub fn light_in_order<S: BuildHasher>(
    engine: &mut LightEngine,
    chunks: &mut HashMap<ChunkPos, Chunk, S>,
    dimension: &DimensionType,
    order: &[ChunkPos],
) {
    let pending: HashSet<ChunkPos> = order.iter().copied().collect();
    let mut lit: HashSet<ChunkPos> = chunks
        .keys()
        .copied()
        .filter(|pos| !pending.contains(pos))
        .collect();
    for &pos in order {
        let Some(chunk) = chunks.get(&pos) else {
            continue;
        };
        if lit.contains(&pos) {
            continue;
        }
        let trusted = chunk.light().origin() == LightOrigin::Trusted;
        let mut source = MapChunks {
            chunks,
            lit: &lit,
            lighting: pos,
        };
        let mut area = LightArea::gather(&mut source, pos, dimension);
        if trusted {
            engine.load_trusted_chunk(&mut area, &VanillaLightTable);
        } else {
            engine.light_chunk(&mut area, &VanillaLightTable);
        }
        area.scatter(&mut source);
        lit.insert(pos);
    }
}
