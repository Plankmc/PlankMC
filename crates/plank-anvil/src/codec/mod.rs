//! The chunk NBT codec: stored chunk compounds to domain chunks and back (R10-R26).
//!
//! Stub: the signatures are final; the codec arrives with the codec work (M3). Until then
//! every stored chunk decodes as unreadable (and is therefore never overwritten).

use std::path::Path;

use plank_data::dimension::DimensionType;
use plank_nbt::Compound;
use plank_ports::ChunkLoadResult;
use plank_types::ChunkPos;
use plank_world::Chunk;

use crate::error::EncodeError;

/// Whether light computed by Plank is written as nibble arrays (concern C4, D6).
pub const WRITE_COMPUTED_LIGHT_ARRAYS: bool = true;

/// What the codec needs to know about where a chunk lives.
#[derive(Debug, Clone, Copy)]
pub struct CodecContext<'a> {
    /// The dimension of the chunk (height, sky light).
    pub dimension: &'static DimensionType,
    /// The file the chunk comes from or goes to, for log messages.
    pub source: &'a Path,
}

/// Decodes a stored chunk compound found in the slot of `slot`. Never panics.
#[allow(clippy::needless_pass_by_value)] // the codec moves carried tags out of the root
pub fn decode_chunk(root: Compound, slot: ChunkPos, ctx: &CodecContext<'_>) -> ChunkLoadResult {
    ChunkLoadResult::Corrupt {
        reason: format!(
            "chunk {slot} in {} ({} root keys): the chunk codec is not implemented yet",
            ctx.source.display(),
            root.len()
        ),
    }
}

/// Encodes a chunk as a stored chunk compound with `LastUpdate = game_time`.
pub fn encode_chunk(
    chunk: &Chunk,
    game_time: i64,
    ctx: &CodecContext<'_>,
) -> Result<Compound, EncodeError> {
    Err(EncodeError::Invalid(format!(
        "chunk {} for {} at game time {game_time}: the chunk codec is not implemented yet",
        chunk.pos(),
        ctx.source.display()
    )))
}
