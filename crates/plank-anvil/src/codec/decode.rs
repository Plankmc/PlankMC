//! Reading a stored chunk root (R10-R19, R30; untrusted light is left unlit, M8 D34).

use plank_data::GameVersion;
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
const PROTO_STATUSES_26_3: [&str; 9] = [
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

/// The ten generation statuses before FULL in 26.4: `noise_biomes` is inserted after
/// `structure_references`.
const PROTO_STATUSES_26_4: [&str; 10] = [
    "minecraft:empty",
    "minecraft:structure_starts",
    "minecraft:structure_references",
    "minecraft:noise_biomes",
    "minecraft:biomes",
    "minecraft:terrain",
    "minecraft:features",
    "minecraft:initialize_light",
    "minecraft:light",
    "minecraft:spawn",
];

/// The proto statuses of `version`.
fn proto_statuses(version: GameVersion) -> &'static [&'static str] {
    match version {
        GameVersion::V26_3 => &PROTO_STATUSES_26_3,
        GameVersion::V26_4 => &PROTO_STATUSES_26_4,
    }
}

/// The root key that stores the chunk status: `Status` in 26.3, `status` in 26.4.
pub(super) fn status_key(version: GameVersion) -> &'static str {
    match version {
        GameVersion::V26_3 => "Status",
        GameVersion::V26_4 => "status",
    }
}

/// See [`super::decode_chunk`].
pub(super) fn decode(
    mut root: Compound,
    slot: ChunkPos,
    ctx: &CodecContext<'_>,
) -> ChunkLoadResult {
    let version = plank_data::game_data::current();
    // R10: only the configured version's stored form is read.
    if let Gate::Refuse { found } =
        gate::gate_for(version, DataKind::Chunk, gate::data_version(&root))
    {
        return ChunkLoadResult::Refused {
            data_version: found,
        };
    }

    // R11: vanilla reads the status through the registry codec; an unknown id becomes `empty`
    // and the chunk is regenerated, which would overwrite data, so Plank calls it corrupt.
    let key = status_key(version);
    let other = status_key(match version {
        GameVersion::V26_3 => GameVersion::V26_4,
        GameVersion::V26_4 => GameVersion::V26_3,
    });
    let status = match root.get(key) {
        Some(Tag::String(status)) => status.clone(),
        _ if root.get(other).is_some() => {
            return ChunkLoadResult::Corrupt {
                reason: format!(
                    "the chunk is stored with '{other}' but this server reads '{key}' \
                     (DataVersion {}); run the world upgrade instead of opening it",
                    version.data_version()
                ),
            };
        }
        _ => {
            return ChunkLoadResult::Corrupt {
                reason: format!("the {key} tag is missing or not a string"),
            };
        }
    };
    // M11b: a `light` or `spawn` chunk (saved by vanilla, Paper or Plank) is complete terrain
    // (features and light done); it loads as a full chunk, a `light` one still owing its
    // creature pass.
    let (full, creature_pass) = match parse_identifier(&status) {
        Some(id) if id == FULL_STATUS || id == SPAWN_STATUS => (true, false),
        Some(id) if id == LIGHT_STATUS => (true, !still_upgrading(&root, version)),
        Some(id) if proto_statuses(version).contains(&id.as_str()) => (false, false),
        _ => {
            return ChunkLoadResult::Corrupt {
                reason: format!("unknown chunk status '{status}'"),
            };
        }
    };

    let retrogen = match unfinished_upgrade(&status, full, &root, version) {
        Ok(retrogen) => retrogen,
        Err(why) => return ChunkLoadResult::PendingUpgrade(why),
    };
    // A record that only reruns the biomes of a chunk whose terrain and light were done
    // is finished from the stored blocks; one of an earlier status is replaced like the
    // proto chunk it was before the upgrade.
    let finishes_biomes = matches!(retrogen, Some(Retrogen::FinishFromBlocks { .. }));
    let creature_pass = match retrogen {
        Some(Retrogen::FinishFromBlocks { creature_pass }) => creature_pass,
        _ => creature_pass,
    };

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

    if !full && !finishes_biomes {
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
    let unfinished = parse_identifier(&status).as_deref() != Some(FULL_STATUS);
    match decode_full(root, slot, inhabited_time, unfinished, ctx) {
        Ok(mut chunk) => {
            chunk.set_generated_entities(generated);
            chunk.set_creature_pass_pending(creature_pass);
            chunk.mark_saved();
            ChunkLoadResult::Loaded(Box::new(chunk))
        }
        // A 26.4 biome container Plank cannot read yet is a pending upgrade, not damage:
        // the chunk is valid 26.4 data and must never be written over.
        Err(sections::SectionError::NoiseBiomes) => {
            ChunkLoadResult::PendingUpgrade(PendingUpgrade::NoiseBiomes)
        }
        Err(sections::SectionError::Corrupt(reason)) => ChunkLoadResult::Corrupt { reason },
    }
}

/// What is left of an old world's upgrade on a stored chunk: the reason it is kept
/// untouched, or what its retrogen record gets it ([`Retrogen`]; never `Protected`).
///
/// Vanilla goes on from the stored blocks of such a chunk (the fixer sets an upgraded 1.17
/// chunk back to `empty`); Plank cannot, and generating it anew would lose what was built.
/// Each version knows only its own key: 26.3 `below_zero_retrogen`, 26.4 `retrogen`.
/// Readable or not, a chunk that still has one is protected on purpose, except for the 26.4
/// biomes-only records ([`classify_retrogen`]). Present but unreadable protects too.
fn unfinished_upgrade(
    status: &str,
    full: bool,
    root: &Compound,
    version: GameVersion,
) -> Result<Option<Retrogen>, PendingUpgrade> {
    let retrogen = (!full && root.contains_key(retrogen_key(version))).then(|| match version {
        GameVersion::V26_3 => Retrogen::Protected(PendingUpgrade::BelowZeroRetrogen),
        GameVersion::V26_4 => classify_retrogen(status, root),
    });
    if let Some(Retrogen::Protected(why)) = retrogen {
        return Err(why);
    }
    // The same for a chunk from before 1.13 whose terrain was there but whose light was not
    // finished. New chunks have no `UpgradeData`, and before `terrain` there are no blocks.
    if matches!(
        parse_identifier(status).as_deref(),
        Some("minecraft:terrain" | "minecraft:features" | "minecraft:initialize_light")
    ) && root.contains_key(UPGRADE_DATA)
        && !matches!(retrogen, Some(Retrogen::FinishFromBlocks { .. }))
    {
        return Err(PendingUpgrade::UpgradeData);
    }
    Ok(retrogen)
}

/// Whether vanilla takes a chunk at `light` as still upgrading from 1.17 (`isUpgrading`), and so
/// skips its creature pass: the retrogen is readable and its target status comes after `light`.
fn still_upgrading(root: &Compound, version: GameVersion) -> bool {
    let Some(retrogen) = root.compound(retrogen_key(version)) else {
        return false;
    };
    // An unreadable record is no record at all to the official codec: the pass runs.
    if !retrogen_is_readable(retrogen, version) {
        return false;
    }
    // Called for a `light` chunk: only a target after light keeps the pass waiting.
    retrogen
        .string("target_status")
        .and_then(parse_identifier)
        .is_some_and(|target| target == SPAWN_STATUS || target == FULL_STATUS)
}

/// The retrogen key of `version`: 26.4 renamed it.
fn retrogen_key(version: GameVersion) -> &'static str {
    match version {
        GameVersion::V26_3 => BELOW_ZERO_RETROGEN,
        GameVersion::V26_4 => "retrogen",
    }
}

/// Whether the official codec would read this retrogen record: a known, non-empty
/// `target_status`; `statuses_to_rerun` a list of known, non-empty statuses; and
/// `has_below_zero_retrogen`, when present, a boolean. `missing_bedrock` is read leniently by
/// vanilla, so any value is readable.
fn retrogen_is_readable(retrogen: &Compound, version: GameVersion) -> bool {
    let known = |status: &str| {
        proto_statuses(version).contains(&status) || status == SPAWN_STATUS || status == FULL_STATUS
    };
    let Some(target) = retrogen.string("target_status").and_then(parse_identifier) else {
        return false;
    };
    if target == "minecraft:empty" || !known(&target) {
        return false;
    }
    match version {
        // BelowZeroRetrogen: target_status and, leniently, missing_bedrock.
        GameVersion::V26_3 => true,
        // RetroGen: also a list of known, non-empty statuses and an optional boolean.
        GameVersion::V26_4 => {
            let Some(Tag::List(rerun)) = retrogen.get("statuses_to_rerun") else {
                return false;
            };
            for entry in rerun {
                let Some(status) = entry.as_str().and_then(parse_identifier) else {
                    return false;
                };
                if status == "minecraft:empty" || !known(&status) {
                    return false;
                }
            }
            match retrogen.get("has_below_zero_retrogen") {
                None => true,
                // NbtOps reads a boolean from any number (non-zero is true); only a
                // non-number makes the record unreadable.
                Some(value) => matches!(
                    value,
                    Tag::Byte(_)
                        | Tag::Short(_)
                        | Tag::Int(_)
                        | Tag::Long(_)
                        | Tag::Float(_)
                        | Tag::Double(_)
                ),
            }
        }
    }
}

/// What a chunk below `full` with a 26.4 `retrogen` record gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Retrogen {
    /// Kept on disk untouched; Plank cannot run what the record asks for.
    Protected(PendingUpgrade),
    /// Read from its stored blocks; the app runs the biomes step.
    FinishFromBlocks {
        /// The chunk still owes its creature pass (it was stored at `light`).
        creature_pass: bool,
    },
    /// The chunk never had its light: it is a proto chunk, generated anew and saved.
    Replace,
}

/// Classifies the `retrogen` record of a chunk whose `status` is below `full`.
///
/// The 26.3 to 26.4 fix stores every chunk past the noise biomes at `noise_biomes` with a
/// record whose `target_status` is the status it had, to rerun its biomes. Only that record
/// is run: `biomes` the only status to rerun, no below-zero retrogen and no bedrock holes.
/// What it gets then depends on the old status, as in 26.3 mode:
///
/// * `full`, `light` or `spawn`: the terrain is complete and may hold what players built
///   (Plank itself stores a chunk at `light` until its creature pass ran), so it is read.
/// * `terrain`, `features` or `initialize_light`: only world generation can have written
///   such a chunk (every change in play goes through a full chunk, which is saved as full),
///   so it is replaced, unless it still carries `UpgradeData`.
fn classify_retrogen(status: &str, root: &Compound) -> Retrogen {
    let protected = Retrogen::Protected(PendingUpgrade::Retrogen);
    let Some(record) = root.compound(retrogen_key(GameVersion::V26_4)) else {
        return protected;
    };
    if !is_biomes_only(record) {
        return protected;
    }
    let status = parse_identifier(status);
    let target = record.string("target_status").and_then(parse_identifier);
    match target.as_deref() {
        // `features` is the kept form Plank writes once the step ran, `biomes` the older one.
        Some(target @ (FULL_STATUS | LIGHT_STATUS | SPAWN_STATUS))
            if matches!(
                status.as_deref(),
                Some("minecraft:noise_biomes" | "minecraft:biomes" | "minecraft:features")
            ) =>
        {
            Retrogen::FinishFromBlocks {
                creature_pass: target == LIGHT_STATUS,
            }
        }
        Some("minecraft:terrain" | "minecraft:features" | "minecraft:initialize_light") => {
            if root.contains_key(UPGRADE_DATA) {
                Retrogen::Protected(PendingUpgrade::UpgradeData)
            } else {
                Retrogen::Replace
            }
        }
        _ => protected,
    }
}

/// Whether the 26.4 mode replaces this stored chunk by a newly generated one: it is a proto
/// chunk, with no record or `UpgradeData` that protects it.
pub(super) fn generated_anew(root: &Compound) -> bool {
    let Some(status) = root.string("status").and_then(parse_identifier) else {
        return false;
    };
    if !PROTO_STATUSES_26_4.contains(&status.as_str()) || status == LIGHT_STATUS {
        return false;
    }
    if root.contains_key(retrogen_key(GameVersion::V26_4)) {
        return classify_retrogen(&status, root) == Retrogen::Replace;
    }
    !(root.contains_key(UPGRADE_DATA)
        && matches!(
            status.as_str(),
            "minecraft:terrain" | "minecraft:features" | "minecraft:initialize_light"
        ))
}

/// Whether a readable 26.4 `retrogen` record only reruns the biomes step: `biomes` the only
/// status to rerun, no below-zero retrogen and no bedrock holes.
fn is_biomes_only(record: &Compound) -> bool {
    if !retrogen_is_readable(record, GameVersion::V26_4) {
        return false;
    }
    let Some(Tag::List(rerun)) = record.get("statuses_to_rerun") else {
        return false;
    };
    let rerun: Vec<&str> = rerun.iter().filter_map(Tag::as_str).collect();
    if rerun != ["minecraft:biomes"] {
        return false;
    }
    // NbtOps reads a boolean from any number: non-zero is true.
    if record
        .get("has_below_zero_retrogen")
        .and_then(nbt_bool)
        .unwrap_or(false)
    {
        return false;
    }
    // `missing_bedrock` is a lenient optional bitset; a readable non-empty one has holes.
    !record.get("missing_bedrock").is_some_and(|tag| match tag {
        Tag::LongArray(values) => !values.is_empty(),
        Tag::List(values) => !values.is_empty(),
        _ => false,
    })
}

/// An NBT boolean as the official ops read it: any number, non-zero is true.
fn nbt_bool(tag: &Tag) -> Option<bool> {
    Some(match tag {
        Tag::Byte(value) => *value != 0,
        Tag::Short(value) => *value != 0,
        Tag::Int(value) => *value != 0,
        Tag::Long(value) => *value != 0,
        Tag::Float(value) => *value != 0.0,
        Tag::Double(value) => *value != 0.0,
        _ => return None,
    })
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

/// Builds the domain chunk of a FULL chunk root that passed the gate. `unfinished` is a root
/// stored before the chunk was full.
fn decode_full(
    mut root: Compound,
    pos: ChunkPos,
    inhabited_time: i64,
    unfinished: bool,
    ctx: &CodecContext<'_>,
) -> Result<Chunk, sections::SectionError> {
    let dimension = ctx.dimension;
    // A record from before 26.4.1's fix (5138) may hold final heightmaps computed wrongly: they
    // are ignored and primed again from the blocks, on every load until the chunk is saved.
    if gate::data_version(&root).is_some_and(|found| found < gate::HEIGHTMAPS_CLEARED_VERSION) {
        crate::upgrade::clear_heightmaps(&mut root);
    }
    let trusted = light::is_trusted(&root);
    let decoded = sections::read(root.remove(SECTIONS), pos, ctx, trusted)?;
    let height = dimension.section_count() * 16;
    let (heightmaps, to_prime) = heightmaps::read(root.remove(HEIGHTMAPS), height, pos, ctx);
    let block_entities = block_entities::read(root.remove(BLOCK_ENTITIES), pos, unfinished, ctx);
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
