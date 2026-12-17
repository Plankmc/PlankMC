//! Writing a FULL chunk root (R20-R26, R33, R36).

use super::block_entities::{self, BLOCK_ENTITIES};
use super::decode::status_key;
use super::heightmaps::{self, HEIGHTMAPS};
use super::light::{IS_LIGHT_ON, LIGHT_VERSION, STARLIGHT_LIGHT_VERSION};
use super::sections::{self, SECTIONS};
use super::{
    BELOW_ZERO_RETROGEN, BIOMES_STATUS, CodecContext, FEATURES_STATUS, FULL_STATUS, LIGHT_STATUS,
    OWNED_ROOT_KEYS, UPGRADE_DATA,
};
use crate::error::EncodeError;
use crate::gate;
use plank_nbt::{Compound, Tag};
use plank_world::{Chunk, LightOrigin};

/// Carried keys written right after the status, where vanilla writes them (R20 item 3).
/// 26.4 renamed `below_zero_retrogen` to `retrogen`.
fn early_carried_keys(version: plank_data::GameVersion) -> &'static [&'static str] {
    match version {
        plank_data::GameVersion::V26_3 => &["blending_data", BELOW_ZERO_RETROGEN, UPGRADE_DATA],
        plank_data::GameVersion::V26_4 => &["blending_data", "retrogen", UPGRADE_DATA],
    }
}

/// See [`super::encode_chunk`].
///
/// The root order is vanilla's insertion order (V `SerializableChunkData.java:398-459`) with
/// Paper's light keys (M:38775-38782). Paper's own files are in hash order, so cross-server
/// comparisons treat compounds as maps; the fixed order makes Plank's output deterministic.
pub(super) fn encode(
    chunk: &Chunk,
    game_time: i64,
    ctx: &CodecContext<'_>,
) -> Result<Compound, EncodeError> {
    let pos = chunk.pos();
    let version = plank_data::game_data::current();
    let carried = chunk.carried().root();
    // R36: trusted light (Paper's, or what Plank's engine computed under `write-trusted`) is
    // written in Starlight form; computed light must be relit by Paper and vanilla.
    let trusted = chunk.light().origin() == LightOrigin::Trusted;
    let carried_or = |key: &str, default: fn(usize) -> Tag| {
        carried
            .get(key)
            .cloned()
            .unwrap_or_else(|| default(chunk.sections().len()))
    };

    let mut root = Compound::new();
    root.insert("DataVersion", gate::data_version_for(version));
    root.insert("xPos", pos.x);
    root.insert("yPos", chunk.min_section_y());
    root.insert("zPos", pos.z);
    root.insert("LastUpdate", game_time);
    // Kept as loaded (or adopted from a replaced proto): Plank does not advance it yet.
    root.insert("InhabitedTime", chunk.inhabited_time());
    // R25: Plank writes FULL chunks, except a chunk still owing its creature pass (a runtime
    // chunk saved before its neighbours let the pass run), written complete at `light` as
    // vanilla and Paper store it, so any of them runs the pass on load (M11b).
    //
    // The one other status is the 26.4 retrogen's kept form: a chunk whose biomes step ran
    // but whose noise still answers its neighbours is stored at `features`, the form the
    // official reader finishes without running the terrain step again. The older `biomes`
    // kept form is read for compatibility and written at `features`; without a retrogen
    // record it is never written.
    let status = match carried.string("status") {
        Some(BIOMES_STATUS | FEATURES_STATUS) if carried.get("retrogen").is_some() => {
            FEATURES_STATUS
        }
        _ if chunk.creature_pass_pending() => LIGHT_STATUS,
        _ => FULL_STATUS,
    };
    root.insert(status_key(version), status);
    for key in early_carried_keys(version) {
        if let Some(value) = carried.get(key) {
            root.insert(key.to_string(), value.clone());
        }
    }
    root.insert(
        SECTIONS,
        sections::write(chunk, ctx.dimension.has_skylight)?,
    );
    if trusted {
        // Paper's value: `0b` makes vanilla relight, while Paper trusts the key's presence.
        root.insert(IS_LIGHT_ON, false);
    }
    root.insert(BLOCK_ENTITIES, block_entities::write(chunk)?);
    // Placeholders: `encode_chunk` then writes both lists from the chunk's tick containers
    // (`ticks::store`, packed at the save's game time).
    root.insert(
        "block_ticks",
        carried_or("block_ticks", |_| Tag::List(Vec::new())),
    );
    root.insert(
        "fluid_ticks",
        carried_or("fluid_ticks", |_| Tag::List(Vec::new())),
    );
    root.insert(
        "PostProcessing",
        if chunk.post_processing().is_empty() {
            carried_or("PostProcessing", |sections| {
                Tag::List(vec![Tag::List(Vec::new()); sections])
            })
        } else {
            Tag::List(
                chunk
                    .post_processing()
                    .sections()
                    .iter()
                    .map(|positions| {
                        Tag::List(
                            positions
                                .iter()
                                .map(|&p| Tag::Short(i16::from_ne_bytes(p.to_ne_bytes())))
                                .collect(),
                        )
                    })
                    .collect(),
            )
        },
    );
    root.insert(HEIGHTMAPS, heightmaps::write(chunk));
    root.insert(
        "structures",
        chunk.structures().map_or_else(
            || {
                Tag::Compound(
                    Compound::new()
                        .with("starts", Compound::new())
                        .with("References", Compound::new()),
                )
            },
            |structures| Tag::Compound(structures.clone()),
        ),
    );
    if trusted {
        root.insert(LIGHT_VERSION, STARLIGHT_LIGHT_VERSION);
    }
    // R18: every other carried key, in its stored order. A carried key named like an owned
    // key never replaces what the codec wrote.
    for (key, value) in carried.iter() {
        if !root.contains_key(key) && !OWNED_ROOT_KEYS.contains(&key) {
            root.insert(key.to_string(), value.clone());
        }
    }
    Ok(root)
}
