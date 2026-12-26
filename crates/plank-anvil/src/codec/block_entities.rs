//! Block entities in chunk NBT (R17 on load, R24 on save).
//!
//! Plank keeps each block entity as its saved compound, sends the live ones and writes
//! everything back. Loading validates them like vanilla (M7 design D15): a block entity with
//! an unknown or missing `id`, or whose block does not have a block entity of that type, is
//! dropped with a warning, so the next save no longer has it. `keepPacked` compounds stay
//! pending, verbatim, until the loaded chunk creates their block entities, and so does a
//! `DUMMY` of a chunk stored before it was full.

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

/// The load clamp of a structure block entity's offset (-48..=48) and size (0..=48),
/// applied to the stored values a chunk load creates the live entity with: a detected
/// size past the limit survives in the live world but loads clamped, as official.
fn clamp_structure_limits(nbt: &mut Compound) {
    for (key, min, max) in [
        ("posX", -48, 48),
        ("posY", -48, 48),
        ("posZ", -48, 48),
        ("sizeX", 0, 48),
        ("sizeY", 0, 48),
        ("sizeZ", 0, 48),
    ] {
        if let Some(value) = nbt.int(key) {
            nbt.insert(key, Tag::Int(value.clamp(min, max)));
        }
    }
}

/// The registry block entity types are looked up in.
fn types() -> Option<&'static Registry> {
    static_registry("minecraft:block_entity_type")
}

/// Reads the `block_entities` list of a FULL chunk (R17, V `SerializableChunkData.java:470-495`,
/// `BlockEntity.java:68-80`).
///
/// * Positions are read leniently (any numeric tag, default 0). An entity whose `x`/`z` lie in
///   another chunk is logged and relocated to the same local position in this chunk.
/// * `keepPacked:1b` keeps the compound pending: stored, never sent. So does the `DUMMY` id in
///   an `unfinished` chunk (a `light` or `spawn` root), whose block entities are all pending
///   in vanilla and Paper.
/// * A known `id` (default namespace `minecraft`) makes a live entity; the last duplicate at a
///   position wins. An unknown or missing `id` is logged and dropped (vanilla
///   `BlockEntity.loadStatic`).
///
/// Elements that are not compounds are skipped, as vanilla does. The block state at the
/// position is checked afterwards, once the sections are known ([`validate`]).
pub(super) fn read(
    tag: Option<Tag>,
    pos: ChunkPos,
    unfinished: bool,
    ctx: &CodecContext<'_>,
) -> BlockEntities {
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
        if nbt.boolean("keepPacked").unwrap_or(false)
            || unfinished && nbt.string("id") == Some("DUMMY")
        {
            entities.push_pending(nbt);
            continue;
        }
        let id = nbt.string("id");
        let parsed = id.and_then(parse_identifier);
        let kind = parsed.as_deref().and_then(|name| {
            plank_data::registry::id_in_version("minecraft:block_entity_type", name)
        });
        if let Some(kind) = kind {
            let mut nbt = nbt;
            if parsed.as_deref() == Some("minecraft:structure_block") {
                clamp_structure_limits(&mut nbt);
            }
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
/// they were loaded, except that a `DUMMY` of a chunk written as full is packed.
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
        let mut nbt: Compound = entity.saved_nbt().into_owned();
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
    for nbt in entities.pending() {
        let mut nbt = nbt.clone();
        // A full chunk keeps a `DUMMY` only when it is packed.
        if !chunk.creature_pass_pending() && nbt.string("id") == Some("DUMMY") {
            nbt.insert("keepPacked", true);
        }
        list.push(Tag::Compound(nbt));
    }
    Ok(Tag::List(list))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On chunk load a structure block's offset and size take the load clamp (the
    /// values the live block entity is created with), while a size a corner scan
    /// measured past the limit survives only until that reload.
    #[test]
    fn a_loaded_structure_block_takes_the_limit_clamp() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld")
            .expect("the overworld dimension");
        let source = std::path::Path::new("test.mca");
        let ctx = CodecContext { dimension, source };
        let nbt = Compound::new()
            .with("id", "minecraft:structure_block")
            .with("x", 0)
            .with("y", 64)
            .with("z", 0)
            .with("posX", 100)
            .with("posY", -100)
            .with("sizeX", 99)
            .with("sizeY", -5)
            .with("sizeZ", 48);
        let entities = read(
            Some(Tag::List(vec![Tag::Compound(nbt)])),
            ChunkPos::new(0, 0),
            false,
            &ctx,
        );
        let entity = entities
            .get(LocalPos::from_block(0, 64, 0))
            .expect("the structure block entity");
        assert_eq!(entity.nbt.int("posX"), Some(48));
        assert_eq!(entity.nbt.int("posY"), Some(-48));
        assert_eq!(entity.nbt.int("sizeX"), Some(48));
        assert_eq!(entity.nbt.int("sizeY"), Some(0));
        assert_eq!(entity.nbt.int("sizeZ"), Some(48));
    }

    /// `BrushableBlockEntity.saveAdditional` writes no `hit_direction`, which an older save
    /// may hold: it loads and is not written again. Other types keep a key of that name.
    #[test]
    fn a_brushable_block_is_saved_without_its_hit_direction() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld")
            .expect("the overworld dimension");
        let source = std::path::Path::new("test.mca");
        let ctx = CodecContext { dimension, source };
        let saved = |id: &str, x: i32| {
            Tag::Compound(
                Compound::new()
                    .with("id", id)
                    .with("x", x)
                    .with("y", 64)
                    .with("z", 0)
                    .with("hit_direction", 3_i8),
            )
        };
        let list = Tag::List(vec![
            saved("minecraft:brushable_block", 0),
            saved("minecraft:chest", 1),
        ]);
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), dimension, 0);
        *chunk.block_entities_mut() = read(Some(list), chunk.pos(), false, &ctx);
        let loaded = chunk
            .block_entities()
            .get(LocalPos::from_block(0, 64, 0))
            .expect("the brushable block entity");
        assert_eq!(loaded.nbt.byte("hit_direction"), Some(3));
        let Tag::List(written) = write(&chunk).expect("written") else {
            panic!("not a list");
        };
        let directions: Vec<Option<i8>> = written
            .iter()
            .map(|tag| match tag {
                Tag::Compound(nbt) => nbt.byte("hit_direction"),
                _ => None,
            })
            .collect();
        assert_eq!(directions, [None, Some(3)]);
    }
}
