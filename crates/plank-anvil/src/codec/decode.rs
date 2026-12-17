//! Reading a stored chunk root (R10-R19, R30; untrusted light is left unlit, M8 D34).

use plank_nbt::{Compound, Tag};
use plank_ports::{ChunkLoadResult, PendingUpgrade};
use plank_types::ChunkPos;
use plank_world::{CarriedData, Chunk, ChunkLight, ChunkParts, PostProcessing, ProtoCarry};
use tracing::{error, warn};

use super::block_entities::{self, BLOCK_ENTITIES};
use super::heightmaps::{self, HEIGHTMAPS};
use super::sections::{self, SECTIONS};
use super::{
    BELOW_ZERO_RETROGEN, CodecContext, FULL_STATUS, LIGHT_STATUS, OWNED_ROOT_KEYS, PROTO_KEEP_KEYS,
    SPAWN_STATUS, UPGRADE_DATA, light, parse_identifier, split_off,
};
use crate::gate::{self, DataKind, Gate};

/// The nine generation statuses before FULL in 26.3 (V `ChunkStatus.java:21-29`): a chunk
/// stored at one of them is a proto chunk.
const PROTO_STATUSES: [&str; 9] = [
    "minecraft:empty",
    "minecraft:structure_starts",
    "minecraft:structure_references",
    "minecraft:biomes",
    "minecraft:terrain",
    "minecraft:features",
    "minecraft:initialize_light",
    "minecraft:light",
    "minecraft:spawn",
];

/// See [`super::decode_chunk`].
pub(super) fn decode(
    mut root: Compound,
    slot: ChunkPos,
    ctx: &CodecContext<'_>,
) -> ChunkLoadResult {
    // R10: no data fixer, so only the 26.3 format is read.
    if let Gate::Refuse { found } = gate::gate(DataKind::Chunk, gate::data_version(&root)) {
        return ChunkLoadResult::Refused {
            data_version: found,
        };
    }

    // R11: vanilla reads the status through the registry codec; an unknown id becomes `empty`
    // and the chunk is regenerated, which would overwrite data, so Plank calls it corrupt.
    let status = match root.get("Status") {
        Some(Tag::String(status)) => status.clone(),
        _ => {
            return ChunkLoadResult::Corrupt {
                reason: "the Status tag is missing or not a string".to_owned(),
            };
        }
    };
    // M11b: a `light` or `spawn` chunk (saved by vanilla, Paper or Plank) is complete terrain
    // (features and light done); it loads as a full chunk, a `light` one still owing its
    // creature pass.
    let (full, creature_pass) = match parse_identifier(&status) {
        Some(id) if id == FULL_STATUS || id == SPAWN_STATUS => (true, false),
        Some(id) if id == LIGHT_STATUS => (true, !still_upgrading(&root)),
        Some(id) if PROTO_STATUSES.contains(&id.as_str()) => (false, false),
        _ => {
            return ChunkLoadResult::Corrupt {
                reason: format!("unknown chunk status '{status}'"),
            };
        }
    };

    // Vanilla goes on from the stored blocks of such a chunk (the fixer sets an upgraded 1.17
    // chunk back to `empty`); Plank cannot, and generating it anew would lose what was built.
    if !full && root.contains_key(BELOW_ZERO_RETROGEN) {
        return ChunkLoadResult::PendingUpgrade(PendingUpgrade::BelowZeroRetrogen);
    }
    // The same for a chunk from before 1.13 whose terrain was there but whose light was not
    // finished. New chunks have no `UpgradeData`, and before `terrain` there are no blocks.
    if matches!(
        parse_identifier(&status).as_deref(),
        Some("minecraft:terrain" | "minecraft:features" | "minecraft:initialize_light")
    ) && root.contains_key(UPGRADE_DATA)
    {
        return ChunkLoadResult::PendingUpgrade(PendingUpgrade::UpgradeData);
    }

    // R12: the slot decides the position; `yPos` is never read.
    let stored = ChunkPos::new(root.int("xPos").unwrap_or(0), root.int("zPos").unwrap_or(0));
    if stored != slot {
        error!(
            file = %ctx.source.display(),
            "Chunk file at {slot} is in the wrong location; relocating. (Expected {slot}, got \
             {stored})"
        );
    }
    let inhabited_time = root.long("InhabitedTime").unwrap_or(0);

    if !full {
        // R19: only what a replacement adopts survives; the rest is terrain Plank replaces.
        let keep = split_off(&mut root, |key| PROTO_KEEP_KEYS.contains(&key));
        return ChunkLoadResult::NotFull(Box::new(ProtoCarry {
            status,
            inhabited_time,
            keep,
        }));
    }
    // A proto chunk keeps the entities generated with it in its root (`ProtoChunk.addEntity`).
    let generated = if parse_identifier(&status).as_deref() == Some(FULL_STATUS) {
        Vec::new()
    } else {
        match root.remove("entities") {
            Some(Tag::List(entities)) => entities
                .into_iter()
                .filter_map(|entity| match entity {
                    Tag::Compound(entity) => Some(entity),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    };
    match decode_full(root, slot, inhabited_time, ctx) {
        Ok(mut chunk) => {
            chunk.set_generated_entities(generated);
            chunk.set_creature_pass_pending(creature_pass);
            chunk.mark_saved();
            ChunkLoadResult::Loaded(Box::new(chunk))
        }
        Err(reason) => ChunkLoadResult::Corrupt { reason },
    }
}

/// Whether vanilla takes a chunk at `light` as still upgrading from 1.17 (`isUpgrading`), and so
/// skips its creature pass: the retrogen is readable and its target status comes after `light`.
fn still_upgrading(root: &Compound) -> bool {
    root.compound(BELOW_ZERO_RETROGEN)
        .and_then(|retrogen| retrogen.string("target_status"))
        .and_then(parse_identifier)
        .is_some_and(|target| target == SPAWN_STATUS || target == FULL_STATUS)
}

/// The `PostProcessing` lists of a chunk root when they hold at least one position and have
/// one list of shorts per section; `None` otherwise.
fn read_post_processing(root: &Compound, sections: usize) -> Option<PostProcessing> {
    let Some(Tag::List(lists)) = root.get("PostProcessing") else {
        return None;
    };
    if lists.len() != sections {
        return None;
    }
    let mut decoded = Vec::with_capacity(sections);
    for list in lists {
        let Tag::List(items) = list else {
            return None;
        };
        let mut positions = Vec::with_capacity(items.len());
        for item in items {
            let Tag::Short(value) = item else {
                return None;
            };
            positions.push(u16::from_ne_bytes(value.to_ne_bytes()));
        }
        decoded.push(positions);
    }
    let post_processing = PostProcessing::from_sections(decoded);
    (!post_processing.is_empty()).then_some(post_processing)
}

/// Builds the domain chunk of a FULL chunk root that passed the gate.
fn decode_full(
    mut root: Compound,
    pos: ChunkPos,
    inhabited_time: i64,
    ctx: &CodecContext<'_>,
) -> Result<Chunk, String> {
    let dimension = ctx.dimension;
    let trusted = light::is_trusted(&root);
    let decoded = sections::read(root.remove(SECTIONS), pos, ctx, trusted)?;
    let height = dimension.section_count() * 16;
    let (heightmaps, to_prime) = heightmaps::read(root.remove(HEIGHTMAPS), height, pos, ctx);
    let block_entities = block_entities::read(root.remove(BLOCK_ENTITIES), pos, ctx);
    // Positions generation marked and nothing processed yet belong to the chunk; an empty or
    // unreadable list stays carried as it is (R18).
    let post_processing = read_post_processing(&root, dimension.section_count());
    if post_processing.is_some() {
        root.remove("PostProcessing");
    }
    // R18: whatever is left after the owned keys is carried verbatim, in disk order.
    root.retain(|key, _| !OWNED_ROOT_KEYS.contains(&key));

    let trusted_light = match decoded.light {
        Some(Ok(light)) => Some(light),
        Some(Err(why)) => {
            warn!(
                file = %ctx.source.display(),
                "Chunk {pos}: invalid Starlight light data ({why}); relighting it"
            );
            None
        }
        None => None,
    };
    // M8 D34: light that is not trusted is not read at all. The chunk comes back unlit (every
    // light section `Null`, origin `Computed`) and the server's lighting step lights it once
    // it is loaded, as Paper relights such chunks at their LIGHT step.
    let parts = ChunkParts {
        pos,
        dimension,
        sections: decoded.sections,
        light: trusted_light.unwrap_or_else(|| ChunkLight::null(dimension.section_count() + 2)),
        heightmaps,
        block_entities,
        inhabited_time,
        carried: CarriedData::new(root, decoded.carried),
        post_processing: post_processing
            .unwrap_or_else(|| PostProcessing::new(dimension.section_count())),
    };
    let mut chunk = Chunk::from_parts(parts)
        .map_err(|e| format!("the chunk does not fit its dimension: {e}"))?;
    // R16: vanilla primes what is missing after setting what was stored.
    chunk.prime_heightmaps(&to_prime);
    // Nothing changed since the record was written: the fixes above are what every load of it
    // applies again, so saving the chunk now would add nothing.
    chunk.mark_saved();
    Ok(chunk)
}
