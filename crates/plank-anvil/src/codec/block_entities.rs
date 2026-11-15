//! Block entities in chunk NBT (R17 on load, R24 on save).
//!
//! Plank simulates no block entity yet: it keeps each one as its saved compound, sends the
//! live ones and writes everything back. A block entity vanilla would drop (an unknown type, a
//! compound without an `id`) is kept too, as pending, so no plugin or newer data is lost (D5).

use plank_data::registry::{Registry, static_registry};
use plank_nbt::{Compound, Tag};
use plank_types::ChunkPos;
use plank_world::{BlockEntities, BlockEntity, Chunk, LocalPos};
use tracing::warn;

use super::{CodecContext, parse_identifier};
use crate::error::EncodeError;

/// The root key of the block entity list.
pub(super) const BLOCK_ENTITIES: &str = "block_entities";

/// The registry block entity types are looked up in.
fn types() -> Option<&'static Registry> {
    static_registry("minecraft:block_entity_type")
}

/// Reads the `block_entities` list of a FULL chunk (R17, V `SerializableChunkData.java:470-495`,
/// `BlockEntity.java:68-80`).
///
/// * Positions are read leniently (any numeric tag, default 0). An entity whose `x`/`z` lie in
///   another chunk is logged and relocated to the same local position in this chunk.
/// * `keepPacked:1b` keeps the compound pending: stored, never sent.
/// * A known `id` (default namespace `minecraft`) makes a live entity; the last duplicate at a
///   position wins. An unknown or missing `id` is logged and kept pending.
///
/// Elements that are not compounds are skipped, as vanilla does. The block state at the
/// position is not checked: Plank does not build the block entity, it only keeps its data.
pub(super) fn read(tag: Option<Tag>, pos: ChunkPos, ctx: &CodecContext<'_>) -> BlockEntities {
    let mut entities = BlockEntities::new();
    let Some(Tag::List(items)) = tag else {
        return entities;
    };
    let registry = types();
    for item in items {
        let Tag::Compound(nbt) = item else {
            continue;
        };
        let x = nbt.int("x").unwrap_or(0);
        let y = nbt.int("y").unwrap_or(0);
        let z = nbt.int("z").unwrap_or(0);
        let (found_x, found_z) = (x >> 4, z >> 4);
        if found_x != pos.x || found_z != pos.z {
            warn!(
                file = %ctx.source.display(),
                "Block entity at ({x}, {y}, {z}) found in chunk [{found_x}, {found_z}], expected \
                 {pos}; relocating"
            );
        }
        if nbt.boolean("keepPacked").unwrap_or(false) {
            entities.push_pending(nbt);
            continue;
        }
        let id = nbt.string("id");
        let kind = id
            .and_then(parse_identifier)
            .and_then(|name| registry.and_then(|r| r.id_of(&name)));
        if let Some(kind) = kind {
            entities.insert(LocalPos::from_block(x, y, z), BlockEntity { kind, nbt });
        } else {
            warn!(
                file = %ctx.source.display(),
                "Chunk {pos}: unknown block entity '{}' at ({x}, {y}, {z}); preserved but not sent",
                id.unwrap_or("")
            );
            entities.push_pending(nbt);
        }
    }
    entities
}

/// The `block_entities` list of a chunk (R24): live entities in `(y, z, x)` order, each its
/// stored compound with `id` (the registry name of its type), absolute `x`/`y`/`z` in this
/// chunk and `keepPacked:0b`, as vanilla's `saveWithFullMetadata` plus
/// `getBlockEntityNbtForSaving` write them; then the pending compounds, verbatim, in the order
/// they were loaded.
pub(super) fn write(chunk: &Chunk) -> Result<Tag, EncodeError> {
    let entities = chunk.block_entities();
    let registry = types();
    let pos = chunk.pos();
    let mut list = Vec::with_capacity(entities.live().len() + entities.pending().len());
    for (local, entity) in entities.live() {
        let name = registry.and_then(|r| r.entry(entity.kind)).ok_or_else(|| {
            EncodeError::Invalid(format!(
                "chunk {pos}: block entity at local ({}, {}, {}) has unknown type id {}",
                local.x, local.y, local.z, entity.kind
            ))
        })?;
        let mut nbt: Compound = entity.nbt.clone();
        nbt.insert("id", name);
        nbt.insert("x", pos.min_block_x().wrapping_add(i32::from(local.x)));
        nbt.insert("y", local.y);
        nbt.insert("z", pos.min_block_z().wrapping_add(i32::from(local.z)));
        nbt.insert("keepPacked", false);
        list.push(Tag::Compound(nbt));
    }
    list.extend(entities.pending().iter().cloned().map(Tag::Compound));
    Ok(Tag::List(list))
}
