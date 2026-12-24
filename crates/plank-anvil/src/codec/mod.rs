//! The chunk NBT codec: stored chunk compounds to domain chunks and back (R10-R26, R30-R36).
//!
//! # Reading
//!
//! [`decode_chunk`] classifies a stored chunk root and, for a FULL chunk, builds the domain
//! [`Chunk`]:
//!
//! 1. the `DataVersion` gate (R10): anything outside 5016-5023 is `Refused` and nothing else is
//!    parsed, so the slot is never overwritten;
//! 2. the `Status` (R11): FULL chunks are decoded, the nine proto statuses give `NotFull` with
//!    what a replacement must adopt (R19) or, with an upgrade still to finish,
//!    `PendingUpgrade`, anything else is `Corrupt`;
//! 3. the position (R12): a chunk stored in the wrong slot is relocated, as vanilla does;
//! 4. sections, containers and counts (R13-R15), heightmaps (R16), block entities (R17,
//!    validated against their blocks, M7 D15), light (R30-R31; untrusted light is not read and
//!    the chunk comes back unlit for the server's lighting step, M8 D34), scheduled ticks read like
//!    vanilla into the chunk's tick containers (M7 D9, M9 D3, [`ticks`]) and every key
//!    Plank does not own, carried verbatim and in order (R18).
//!
//! Decoding never panics: every value comes from disk and is checked. Problems vanilla fixes
//! while loading (an unknown block, a heightmap of the wrong length, a misplaced chunk or block
//! entity) are fixed the same way and logged with vanilla's texts. A `Refused` or `Corrupt`
//! outcome is returned, not logged: the storage worker that read the record logs it once, with
//! the region file and the reason.
//!
//! # Writing
//!
//! [`encode_chunk`] writes a FULL chunk in a fixed key order (R20, R21), so Plank's output is
//! deterministic: palettes follow the Moonrise rule (R22, decided only by
//! `PalettedContainer::to_disk`), block states use 26.3's string-or-compound form (R23), block
//! entities are written live first (R24), stale heightmaps are written freshly primed (R26) and
//! light is written in Starlight form only when it is Paper's own, unchanged (R33, R36).
//! Carried keys are written back verbatim, so a chunk Plank loads and saves without changes
//! keeps everything Paper stored in it.

mod block_entities;
mod decode;
mod encode;
mod heightmaps;
mod light;
mod sections;
pub mod ticks;

use std::path::Path;

use plank_data::dimension::DimensionType;
use plank_nbt::{Compound, Tag};
use plank_ports::ChunkLoadResult;
use plank_types::ChunkPos;
use plank_world::Chunk;

use crate::error::EncodeError;

/// The `Status` of a FULL chunk (R25).
const FULL_STATUS: &str = "minecraft:full";
/// The older `Status` of the kept form, read for compatibility and written at `features`:
/// the official server never writes it (after the biomes step it jumps on from `biomes`).
const BIOMES_STATUS: &str = "minecraft:biomes";
/// The `Status` of the kept form Plank writes for that state: the official 26.4 loading
/// pyramid continues at features without running the terrain step again.
const FEATURES_STATUS: &str = "minecraft:features";
/// The `Status` of a complete chunk whose creature pass has not run (`SPAWN` is next): the
/// only other status Plank writes, for a chunk generated at runtime and saved before its
/// neighbours let the pass run, as vanilla and Paper store it (R25's exception, M11b).
const LIGHT_STATUS: &str = "minecraft:light";
/// The `Status` of a chunk whose creature pass ran but that is not FULL yet.
const SPAWN_STATUS: &str = "minecraft:spawn";

/// Root keys the codec owns (R18): it reads them into the domain chunk and writes them from
/// it. Every other root key is carried verbatim. `status` (26.4's spelling) is not owned: it
/// is read and written in 26.4 mode, and in 26.3 mode it stays a carried key like any other.
const OWNED_ROOT_KEYS: [&str; 12] = [
    "DataVersion",
    "xPos",
    "yPos",
    "zPos",
    "LastUpdate",
    "InhabitedTime",
    "Status",
    sections::SECTIONS,
    light::IS_LIGHT_ON,
    light::LIGHT_VERSION,
    block_entities::BLOCK_ENTITIES,
    heightmaps::HEIGHTMAPS,
];

/// Root keys of a proto chunk that its replacement adopts (R19): the structure starts and
/// references neighbouring protos look up, and plugin data.
const PROTO_KEEP_KEYS: [&str; 2] = ["structures", "ChunkBukkitValues"];

/// The root key of a chunk whose upgrade from 1.17 is not finished (vanilla's
/// `BelowZeroRetrogen`).
const BELOW_ZERO_RETROGEN: &str = "below_zero_retrogen";

/// The root key of what is left to do for a chunk from before 1.13 (vanilla's `UpgradeData`).
const UPGRADE_DATA: &str = "UpgradeData";

/// Whether light computed by Plank is written as nibble arrays (concern C4, D6).
///
/// The arrays are never marked as trusted (no `isLightOn`, no `starlight.*` keys), so Paper and
/// vanilla relight such chunks on load either way; writing the arrays only gives tools that read
/// raw light something to show. Turning this off writes no light at all for computed light.
pub const WRITE_COMPUTED_LIGHT_ARRAYS: bool = true;

/// What the codec needs to know about where a chunk lives.
#[derive(Debug, Clone, Copy)]
pub struct CodecContext<'a> {
    /// The dimension of the chunk (height, sky light).
    pub dimension: &'static DimensionType,
    /// The file the chunk comes from or goes to, for log messages.
    pub source: &'a Path,
}

/// Whether the 26.4 mode replaces this stored 26.4 chunk by a newly generated one.
pub(crate) fn generated_anew_in_26_4(root: &Compound) -> bool {
    decode::generated_anew(root)
}

/// Decodes a stored chunk compound found in the slot of `slot`. Never panics.
///
/// * `Refused` when the `DataVersion` is outside 5016-5023 (R10).
/// * `Corrupt` when the `Status` is missing, not a string or unknown (R11), or a container is
///   unreadable (R14). Vanilla would regenerate over such a chunk; Plank never overwrites it.
/// * `NotFull` for a proto chunk, with its status, inhabited time and the `structures` and
///   `ChunkBukkitValues` keys a replacement adopts (R19).
/// * `PendingUpgrade` for a proto chunk with a `below_zero_retrogen`, or with terrain and an
///   `UpgradeData`, readable or not: the upgrade of an old world left it there over real
///   blocks (R11).
/// * `Loaded` for a FULL chunk. The chunk is saved (`is_unsaved()` is `false`): it matches its
///   stored copy, even after the fixes decoding applies (relocation, primed heightmaps), because
///   those are recomputed identically on every load. Untrusted light comes back unlit (M8 D34).
///
/// The root is taken by value so carried tags are moved into the chunk, not copied.
pub fn decode_chunk(mut root: Compound, slot: ChunkPos, ctx: &CodecContext<'_>) -> ChunkLoadResult {
    let scheduled = ticks::load(&mut root, slot);
    match decode::decode(root, slot, ctx) {
        ChunkLoadResult::Loaded(mut chunk) => {
            block_entities::validate(&mut chunk, ctx);
            *chunk.scheduled_ticks_mut() = scheduled;
            chunk.mark_saved();
            ChunkLoadResult::Loaded(chunk)
        }
        other => other,
    }
}

/// Encodes a chunk as a stored FULL chunk compound with `LastUpdate = game_time` (R20-R26,
/// R33, R36).
///
/// Fails only when the chunk holds ids the static data does not know (a block state, biome or
/// block-entity type), which a chunk built from decoded or generated data never does. A string
/// over 65535 bytes is written empty when the compound is turned into bytes.
///
/// Carried tags and block-entity compounds are cloned into the result. They came from disk and
/// may nest up to 512 levels, and a deep clone recurses, so this runs on the storage workers'
/// large stacks (8 MiB), never on a default-stack thread.
pub fn encode_chunk(
    chunk: &Chunk,
    game_time: i64,
    ctx: &CodecContext<'_>,
) -> Result<Compound, EncodeError> {
    let mut root = encode::encode(chunk, game_time, ctx)?;
    // M9 D3: the tick lists are the containers' packs at the save's game time.
    ticks::store(&mut root, chunk.scheduled_ticks(), game_time);
    Ok(root)
}

/// Parses a vanilla identifier (`Identifier.parse`): `namespace:path`, with the namespace
/// `minecraft` when there is no colon (or nothing before it). The namespace may hold
/// `[a-z0-9_.-]` and the path also `/`; anything else (upper case, spaces) is invalid and gives
/// `None`, like vanilla's codecs that read registry keys from saved data.
pub(crate) fn parse_identifier(text: &str) -> Option<String> {
    let (namespace, path) = match text.split_once(':') {
        Some(("", path)) => ("minecraft", path),
        Some((namespace, path)) => (namespace, path),
        None => ("minecraft", text),
    };
    let namespace_ok = namespace
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'));
    let path_ok = path
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'/'));
    (namespace_ok && path_ok).then(|| format!("{namespace}:{path}"))
}

/// Moves the entries whose key matches `take` out of `compound` into a new compound, keeping
/// the order of both. Values are moved, not cloned, so carrying large unknown tags costs
/// nothing.
pub(crate) fn split_off(compound: &mut Compound, mut take: impl FnMut(&str) -> bool) -> Compound {
    let mut taken = Compound::new();
    compound.retain(|key, value| {
        if take(key) {
            taken.insert(key, std::mem::replace(value, Tag::Byte(0)));
            false
        } else {
            true
        }
    });
    taken
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_parse_like_vanilla() {
        assert_eq!(parse_identifier("full").as_deref(), Some("minecraft:full"));
        assert_eq!(
            parse_identifier("minecraft:full").as_deref(),
            Some("minecraft:full")
        );
        assert_eq!(parse_identifier(":full").as_deref(), Some("minecraft:full"));
        assert_eq!(
            parse_identifier("plugin.x:a/b-c_d").as_deref(),
            Some("plugin.x:a/b-c_d")
        );
        assert_eq!(
            parse_identifier("minecraft:").as_deref(),
            Some("minecraft:")
        );
        assert_eq!(parse_identifier("FULL"), None);
        assert_eq!(parse_identifier("minecraft:Full"), None);
        assert_eq!(parse_identifier("a b"), None);
        assert_eq!(parse_identifier("a/b:c"), None, "no slash in a namespace");
        assert_eq!(parse_identifier("a:b:c"), None, "no colon in a path");
    }

    #[test]
    fn split_off_moves_matching_entries_in_order() {
        let mut compound = Compound::new()
            .with("a", 1i32)
            .with("keep", 2i32)
            .with("b", "x")
            .with("also", 3i32);
        let taken = split_off(&mut compound, |key| key == "a" || key == "b");
        let left: Vec<&str> = compound.iter().map(|(k, _)| k).collect();
        let moved: Vec<&str> = taken.iter().map(|(k, _)| k).collect();
        assert_eq!(left, ["keep", "also"]);
        assert_eq!(moved, ["a", "b"]);
        assert_eq!(taken.string("b"), Some("x"));
    }
}
