//! Block entities in chunk NBT (R17 on load, R24 on save).
//!
//! Plank keeps each block entity as its saved compound, sends the live ones and writes
//! everything back. Loading validates them like vanilla (M7 design D15): a block entity with
//! an unknown or missing `id`, or whose block does not have a block entity of that type, is
//! dropped with a warning, so the next save no longer has it. `keepPacked` compounds stay
//! pending, verbatim, as vanilla keeps them packed.

use plank_data::physics;
use plank_data::registry::{Registry, static_registry};
use plank_nbt::{Compound, Tag};
use plank_types::ChunkPos;
use plank_world::{BlockEntities, BlockEntity, Chunk, LocalPos};
use tracing::{error, warn};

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
///   position wins. An unknown or missing `id` is logged and dropped (vanilla
///   `BlockEntity.loadStatic`).
///
/// Elements that are not compounds are skipped, as vanilla does. The block state at the
/// position is checked afterwards, once the sections are known ([`validate`]).
pub(super) fn read(tag: Option<Tag>, pos: ChunkPos, ctx: &CodecContext<'_>) -> BlockEntities {
    let mut entities = BlockEntities::new();
    let Some(Tag::List(items)) = tag else {
        return entities;
    };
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
        let kind = id.and_then(parse_identifier).and_then(|name| {
            plank_data::registry::id_in_version("minecraft:block_entity_type", &name)
        });
        if let Some(kind) = kind {
            entities.insert(LocalPos::from_block(x, y, z), BlockEntity { kind, nbt });
        } else {
            error!(
                file = %ctx.source.display(),
                "Chunk {pos}: skipping block entity with id '{}' at ({x}, {y}, {z}): unknown type",
                id.unwrap_or("")
            );
        }
    }
    entities
}

/// Drops the live block entities whose block does not have a block entity of their type
/// (vanilla refuses to create such an entity when the chunk loads, D15), with a warning each.
///
/// Every load drops the same entities, so the chunk stays saved: the caller marks it saved.
pub(super) fn validate(chunk: &mut Chunk, ctx: &CodecContext<'_>) {
    let pos = chunk.pos();
    let invalid: Vec<(LocalPos, u32, u16)> = chunk
        .block_entities()
        .live()
        .iter()
        .filter_map(|(local, entity)| {
            let state = chunk.block(usize::from(local.x), local.y, usize::from(local.z));
            let expected = physics::block_of_state(state).and_then(|block| block.block_entity);
            (expected.map(u32::from) != Some(entity.kind)).then_some((*local, entity.kind, state))
        })
        .collect();
    if invalid.is_empty() {
        return;
    }
    let registry = types();
    for (local, kind, state) in invalid {
        chunk.block_entities_mut().remove(local);
        let name = registry.and_then(|r| r.entry(kind)).unwrap_or("?");
        let block = plank_data::blocks::block_of_state(state).map_or("?", |block| block.name);
        warn!(
            file = %ctx.source.display(),
            "Chunk {pos}: dropping block entity {name} at ({}, {}, {}): the block there is              {block}, which has no block entity of that type",
            pos.min_block_x() + i32::from(local.x),
            local.y,
            pos.min_block_z() + i32::from(local.z),
        );
    }
}

/// The `block_entities` list of a chunk (R24): live entities in `(y, z, x)` order, each its
/// stored compound with `components` (an empty compound when it has none: vanilla's
/// `saveWithoutMetadata` always writes them), `id` (the registry name of its type), absolute
/// `x`/`y`/`z` in this chunk and `keepPacked:0b`, as vanilla's `saveWithFullMetadata` plus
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
        if !nbt.contains_key("components") {
            nbt.insert("components", Tag::Compound(Compound::new()));
        }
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
