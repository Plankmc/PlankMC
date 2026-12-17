//! Deterministically ordered bounded chunk storage for world-generation stages.

use std::collections::BTreeMap;
use std::fmt;

use plank_types::ChunkPos;
use plank_world::{BlockEntity, Chunk, ContainerKind, HeightmapKind, LocalPos};

/// A generation stage and the chunk radius whose state it may inspect or mutate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenerationStage {
    /// Noise terrain and aquifers only use the target chunk.
    BaseTerrain,
    /// Carvers may originate up to eight chunks away.
    Carvers,
    /// Features use the target and its immediate neighbours.
    Features,
}

impl GenerationStage {
    /// Required Chebyshev chunk radius, pinned to the vanilla 26.3 status pipeline.
    pub const fn radius(self) -> i32 {
        match self {
            Self::BaseTerrain => 0,
            Self::Carvers => 8,
            Self::Features => 1,
        }
    }
}

/// Stable category for a generation-region access error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionErrorKind {
    /// The owning chunk is not present in the bounded region.
    OutsideRegion,
    /// The block Y is outside the owning chunk's dimension.
    OutsideBuildHeight,
    /// More than one input chunk had the same position.
    DuplicateChunk,
    /// The target chunk is not present.
    MissingTarget,
}

/// A rejected generation-region construction or access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionError {
    kind: RegionErrorKind,
    chunk: ChunkPos,
}

impl fmt::Display for RegionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?} at chunk {:?}", self.kind, self.chunk)
    }
}

impl std::error::Error for RegionError {}

impl RegionError {
    /// The stable error category.
    pub const fn kind(self) -> RegionErrorKind {
        self.kind
    }
}

/// A bounded set of chunks in canonical `ChunkPos` order.
#[derive(Debug, Clone, PartialEq)]
pub struct GenerationRegion {
    target: ChunkPos,
    chunks: BTreeMap<ChunkPos, Chunk>,
}

impl GenerationRegion {
    /// Builds a region from chunks supplied in any order.
    pub fn new(
        _stage: GenerationStage,
        target: ChunkPos,
        chunks: Vec<Chunk>,
    ) -> Result<Self, RegionError> {
        let mut ordered = BTreeMap::new();
        for chunk in chunks {
            let pos = chunk.pos();
            if ordered.insert(pos, chunk).is_some() {
                return Err(RegionError {
                    kind: RegionErrorKind::DuplicateChunk,
                    chunk: pos,
                });
            }
        }
        if !ordered.contains_key(&target) {
            return Err(RegionError {
                kind: RegionErrorKind::MissingTarget,
                chunk: target,
            });
        }
        Ok(Self {
            target,
            chunks: ordered,
        })
    }

    /// Chunk positions in canonical order.
    pub fn positions(&self) -> impl Iterator<Item = ChunkPos> + '_ {
        self.chunks.keys().copied()
    }

    /// A chunk by position.
    pub fn chunk(&self, pos: ChunkPos) -> Option<&Chunk> {
        self.chunks.get(&pos)
    }

    /// Block state at world block coordinates.
    pub fn block(&self, x: i32, y: i32, z: i32) -> Result<u16, RegionError> {
        let (chunk, local_x, local_z) = self.owner(x, z)?;
        Self::check_y(chunk, y)?;
        Ok(chunk.block(local_x, y, local_z))
    }

    /// Writes a block state at world block coordinates.
    pub fn set_block(&mut self, x: i32, y: i32, z: i32, state: u16) -> Result<(), RegionError> {
        let (pos, local_x, local_z) = owner_pos(x, z);
        let chunk = self.chunk_for_mut(pos)?;
        Self::check_y(chunk, y)?;
        chunk.set_block(local_x, y, local_z, state);
        Ok(())
    }

    /// Biome id at world block coordinates. Y clamps to the dimension like vanilla's
    /// `ChunkAccess.getBiome` (26.4) and `getNoiseBiome` (26.3). A 26.4 section answers the
    /// block; a noise section the 4×4×4 cell holding it.
    pub fn biome(&self, x: i32, y: i32, z: i32) -> Result<u32, RegionError> {
        let (chunk, local_x, local_z) = self.owner(x, z)?;
        let max_y = chunk
            .min_y()
            .saturating_add(i32::try_from(chunk.height()).unwrap_or(i32::MAX))
            .saturating_sub(1);
        let y = y.clamp(chunk.min_y(), max_y);
        let offset = usize::try_from(y - chunk.min_y()).unwrap_or_default();
        let section = &chunk.sections()[offset / 16];
        let index = match section.biome_kind() {
            ContainerKind::BlockBiomes => {
                ContainerKind::BlockBiomes.index(local_x, offset % 16, local_z)
            }
            ContainerKind::Biomes | ContainerKind::BlockStates => {
                ContainerKind::Biomes.index(local_x / 4, (offset % 16) / 4, local_z / 4)
            }
        };
        Ok(section.biomes().get(index))
    }

    /// First free world Y in a column for `kind`.
    pub fn height(&self, kind: HeightmapKind, x: i32, z: i32) -> Result<i32, RegionError> {
        let (chunk, local_x, local_z) = self.owner(x, z)?;
        let column = local_x + local_z * 16;
        let relative = if chunk.heightmaps_stale() {
            chunk.primed_heightmap(kind).get(column)
        } else if let Some(map) = chunk.heightmaps().get(kind) {
            map.get(column)
        } else {
            chunk.primed_heightmap(kind).get(column)
        };
        Ok(chunk
            .min_y()
            .saturating_add(i32::try_from(relative).unwrap_or(i32::MAX)))
    }

    /// Inserts a block entity into the chunk owning the world position.
    pub fn insert_block_entity(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        entity: BlockEntity,
    ) -> Result<Option<BlockEntity>, RegionError> {
        let (pos, _, _) = owner_pos(x, z);
        let chunk = self.chunk_for_mut(pos)?;
        Self::check_y(chunk, y)?;
        Ok(chunk
            .block_entities_mut()
            .insert(LocalPos::from_block(x, y, z), entity))
    }

    /// Marks a world position for proto-chunk post-processing.
    pub fn mark_post_processing(&mut self, x: i32, y: i32, z: i32) -> Result<(), RegionError> {
        let (pos, local_x, local_z) = owner_pos(x, z);
        let chunk = self.chunk_for_mut(pos)?;
        chunk.mark_post_processing(local_x, y, local_z);
        Ok(())
    }

    /// Removes and returns the named target chunk.
    pub fn into_target(mut self) -> Result<Chunk, RegionError> {
        self.chunks.remove(&self.target).ok_or(RegionError {
            kind: RegionErrorKind::MissingTarget,
            chunk: self.target,
        })
    }

    /// Returns every chunk in canonical order.
    pub fn into_chunks(self) -> Vec<Chunk> {
        self.chunks.into_values().collect()
    }

    fn owner(&self, x: i32, z: i32) -> Result<(&Chunk, usize, usize), RegionError> {
        let (pos, local_x, local_z) = owner_pos(x, z);
        Ok((self.chunk_for(pos)?, local_x, local_z))
    }

    fn chunk_for(&self, pos: ChunkPos) -> Result<&Chunk, RegionError> {
        self.chunks.get(&pos).ok_or(RegionError {
            kind: RegionErrorKind::OutsideRegion,
            chunk: pos,
        })
    }

    fn chunk_for_mut(&mut self, pos: ChunkPos) -> Result<&mut Chunk, RegionError> {
        self.chunks.get_mut(&pos).ok_or(RegionError {
            kind: RegionErrorKind::OutsideRegion,
            chunk: pos,
        })
    }

    fn check_y(chunk: &Chunk, y: i32) -> Result<(), RegionError> {
        let max_y = chunk
            .min_y()
            .saturating_add(i32::try_from(chunk.height()).unwrap_or(i32::MAX));
        if y < chunk.min_y() || y >= max_y {
            Err(RegionError {
                kind: RegionErrorKind::OutsideBuildHeight,
                chunk: chunk.pos(),
            })
        } else {
            Ok(())
        }
    }
}

fn owner_pos(x: i32, z: i32) -> (ChunkPos, usize, usize) {
    (
        ChunkPos::new(x.div_euclid(16), z.div_euclid(16)),
        usize::try_from(x.rem_euclid(16)).unwrap_or_default(),
        usize::try_from(z.rem_euclid(16)).unwrap_or_default(),
    )
}
