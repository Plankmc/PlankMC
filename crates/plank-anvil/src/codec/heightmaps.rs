//! Heightmaps in chunk NBT (R16 on load, R26 on save).
//!
//! Paper trusts the heightmaps of a saved FULL chunk forever and sends them to clients as
//! loaded, so they are kept verbatim (padding bits included) and only recomputed where vanilla
//! recomputes them: missing FINAL kinds and arrays of the wrong length.

use plank_nbt::{Compound, Tag};
use plank_types::ChunkPos;
use plank_world::{Chunk, HeightmapKind, Heightmaps};
use tracing::warn;

use super::CodecContext;

/// The root key of the heightmaps compound.
pub(super) const HEIGHTMAPS: &str = "Heightmaps";

/// Reads the stored heightmaps of a FULL chunk (R16, V `SerializableChunkData.java:124-128`,
/// `Heightmap.java:127-137`).
///
/// Known names holding a `LongArray` of exactly the right length (37 longs for 384 or 256
/// blocks) are kept verbatim, `_WG` kinds included. A wrong length logs vanilla's warning and
/// that kind is re-primed. Values that are not long arrays count as missing, unknown names are
/// dropped, and the FINAL kinds that end up missing are primed. Returns the heightmaps and the
/// kinds the caller must prime once the chunk exists.
pub(super) fn read(
    tag: Option<Tag>,
    height: usize,
    pos: ChunkPos,
    ctx: &CodecContext<'_>,
) -> (Heightmaps, Vec<HeightmapKind>) {
    let mut heightmaps = Heightmaps::new(height);
    let mut to_prime = Vec::new();
    let stored = match tag {
        Some(Tag::Compound(stored)) => stored,
        _ => Compound::new(),
    };
    for kind in HeightmapKind::ALL {
        let Some(longs) = stored.long_array(kind.nbt_name()) else {
            continue;
        };
        let words = longs.iter().map(|v| v.cast_unsigned()).collect();
        if let Err(wrong) = heightmaps.set_raw(kind, words) {
            warn!(
                file = %ctx.source.display(),
                "Ignoring heightmap data for chunk {pos}, size does not match; expected: {}, got: {}",
                wrong.expected,
                wrong.actual
            );
            to_prime.push(kind);
        }
    }
    for kind in HeightmapKind::FINAL {
        if heightmaps.get(kind).is_none() && !to_prime.contains(&kind) {
            to_prime.push(kind);
        }
    }
    (heightmaps, to_prime)
}

/// The `Heightmaps` compound of a FULL chunk, in kind id order (R26).
///
/// Every FINAL kind is written: the stored values, or freshly primed ones when the chunk's
/// heightmaps are stale (edited through `Chunk::section_mut`) or the kind is missing. Paper
/// never recomputes saved FULL heightmaps, so Plank must never save stale ones. Stored `_WG`
/// kinds are written verbatim.
pub(super) fn write(chunk: &Chunk) -> Compound {
    let stale = chunk.heightmaps_stale();
    let mut out = Compound::new();
    for kind in HeightmapKind::ALL {
        let is_final = HeightmapKind::FINAL.contains(&kind);
        let stored = chunk.heightmaps().get(kind);
        let words = match stored {
            Some(storage) if !(is_final && stale) => storage.words().to_vec(),
            _ if is_final => chunk.primed_heightmap(kind).into_words(),
            _ => continue,
        };
        out.insert(
            kind.nbt_name(),
            Tag::LongArray(words.into_iter().map(u64::cast_signed).collect()),
        );
    }
    out
}
