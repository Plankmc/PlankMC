//! Encoding of a world chunk into `level_chunk_with_light` (vanilla's
//! `ClientboundLevelChunkPacketData` + `ClientboundLightUpdatePacketData`), following R40–R43.

use std::borrow::Cow;

use plank_nbt::Tag;
use plank_protocol::packets::play::{
    BlockEntityData, ChunkBlockEntity, ChunkData, Heightmap, LevelChunkWithLight, LightData,
};
use plank_protocol::types::{BitSet, ByteArray, Nbt, VarInt};
use plank_protocol::{Encode, EncodeError};
use plank_types::BlockPos;
use plank_world::light::SectionBits;
use plank_world::{
    BitStorage, BlockEntity, Chunk, HeightmapKind, Heightmaps, LightNibble, LocalPos, Palette,
    PalettedContainer, sends_update_packet,
};
use tracing::debug;

use super::update_tags::update_tag;

/// Block entities a chunk packet carries before the rest move to separate packets (Paper's
/// `Paper.excessiveTELimit` default).
pub const BLOCK_ENTITY_LIMIT: usize = 750;

/// Builds the chunk packet for `chunk`: the client heightmaps (R40), every section (R41), the
/// live block entities with their update tags (R42, R43) and the light (R32).
pub fn encode_chunk(chunk: &Chunk) -> Result<LevelChunkWithLight, EncodeError> {
    let heightmaps = HeightmapKind::CLIENT
        .iter()
        .map(|&kind| {
            let storage = client_heightmap(chunk, kind);
            Heightmap {
                kind: VarInt(i32::from(kind.network_id())),
                // Bit patterns are reinterpreted, exactly like Java's long[].
                #[allow(clippy::cast_possible_wrap)]
                data: storage.words().iter().map(|&w| w as i64).collect(),
            }
        })
        .collect();

    let mut sections = Vec::with_capacity(chunk.sections().len() * 8);
    for section in chunk.sections() {
        i16::try_from(section.non_air_count())
            .unwrap_or(i16::MAX)
            .encode(&mut sections)?;
        i16::try_from(section.fluid_count())
            .unwrap_or(i16::MAX)
            .encode(&mut sections)?;
        write_container(section.blocks(), &mut sections)?;
        write_container(section.biomes(), &mut sections)?;
    }

    Ok(LevelChunkWithLight {
        x: chunk.pos().x,
        z: chunk.pos().z,
        chunk: ChunkData {
            heightmaps,
            sections: ByteArray(sections),
            block_entities: block_entities(chunk),
        },
        light: light_data(chunk),
    })
}

/// The biome containers of `chunk`, bottom section first, as the `chunks_biomes` packet
/// carries them (each section's biome container written exactly as in the chunk packet).
pub fn encode_chunk_biomes(chunk: &Chunk) -> Result<Vec<u8>, EncodeError> {
    let mut out = Vec::new();
    for section in chunk.sections() {
        write_container(section.biomes(), &mut out)?;
    }
    Ok(out)
}

/// The block entities of the packet (R42): live ones only, in `(y, z, x)` order (Paper sends
/// its hash-map order; clients key them by position, so the order carries no meaning).
/// Pending entities (`keepPacked` or an unknown type, R17) are never sent.
///
/// Each entry is the packed column, the absolute Y, the type id and the update tag; an empty
/// tag is an empty optional, a single `0x00` (the 26.3 jar's `BlockEntityInfo` tag is an
/// `Optional<CompoundTag>` read and written by `ByteBufCodecs.OPTIONAL_COMPOUND_TAG`, and
/// Paper 26.3-259 sends the same `00` byte for a chest or furnace without an update tag; see
/// `docs/research/packet-oracle-runs.md`). Like Paper (`Paper.excessiveTELimit`), past the
/// [`BLOCK_ENTITY_LIMIT`]th block entity of a chunk those whose type has an update packet are
/// left out and sent after the chunk packet ([`excess_block_entities`]); the others stay.
fn block_entities(chunk: &Chunk) -> Vec<ChunkBlockEntity> {
    chunk
        .block_entities()
        .live()
        .iter()
        .enumerate()
        .filter(|(index, (_, entity))| !is_excess(*index, entity))
        .filter_map(|(_, (pos, entity))| {
            // A Y outside the i16 range lies far outside any dimension: the client could not
            // place it, so it is skipped rather than sent with a wrapped coordinate.
            let (Ok(y), Ok(kind)) = (i16::try_from(pos.y), i32::try_from(entity.kind)) else {
                debug!(
                    "chunk [{}, {}]: not sending block entity of type {} at local x {}, z {}, y {}",
                    chunk.pos().x,
                    chunk.pos().z,
                    entity.kind,
                    pos.x,
                    pos.z,
                    pos.y
                );
                return None;
            };
            let state = chunk.block(usize::from(pos.x), pos.y, usize::from(pos.z));
            Some(ChunkBlockEntity {
                packed_xz: pos.packed_xz(),
                y,
                kind: VarInt(kind),
                data: Nbt(update_tag(entity.kind, state, &entity.nbt).map(Tag::Compound)),
            })
        })
        .collect()
}

/// Whether the block entity at `index` (0-based, in sending order) is sent in its own packet.
fn is_excess(index: usize, entity: &BlockEntity) -> bool {
    index >= BLOCK_ENTITY_LIMIT && sends_update_packet(entity.kind)
}

/// The `block_entity_data` packets sent right after the chunk packet for the block entities it
/// leaves out (Paper's extra packets of an oversized chunk), in sending order. Empty for
/// chunks with at most [`BLOCK_ENTITY_LIMIT`] block entities.
pub fn excess_block_entities(chunk: &Chunk) -> Vec<BlockEntityData> {
    let base_x = chunk.pos().min_block_x();
    let base_z = chunk.pos().min_block_z();
    chunk
        .block_entities()
        .live()
        .iter()
        .enumerate()
        .filter(|(index, (_, entity))| is_excess(*index, entity))
        .map(|(_, (pos, entity)): (usize, (&LocalPos, &BlockEntity))| {
            let state = chunk.block(usize::from(pos.x), pos.y, usize::from(pos.z));
            let tag = update_tag(entity.kind, state, &entity.nbt).unwrap_or_default();
            BlockEntityData {
                pos: BlockPos::new(base_x + i32::from(pos.x), pos.y, base_z + i32::from(pos.z)),
                kind: VarInt(i32::try_from(entity.kind).unwrap_or(i32::MAX)),
                data: Nbt(Some(Tag::Compound(tag))),
            }
        })
        .collect()
}

/// `PalettedContainer.write`: bits per entry, palette, then the raw longs (no length prefix).
fn write_container(container: &PalettedContainer, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    let storage = container.storage();
    u8::try_from(storage.bits())
        .unwrap_or(u8::MAX)
        .encode(out)?;
    let id = |v: u32| VarInt(i32::try_from(v).unwrap_or(i32::MAX));
    match container.palette() {
        Palette::Single(value) => id(*value).encode(out)?,
        Palette::Indirect(values) => {
            VarInt(i32::try_from(values.len()).unwrap_or(i32::MAX)).encode(out)?;
            for value in values {
                id(*value).encode(out)?;
            }
        }
        Palette::Global => {}
    }
    for word in storage.words() {
        word.encode(out)?;
    }
    Ok(())
}

/// The heightmap of `kind` as sent (R40): the stored longs, freshly primed values while the
/// stored ones are stale (R26), or zeros if the chunk has none of that kind.
fn client_heightmap(chunk: &Chunk, kind: HeightmapKind) -> Cow<'_, BitStorage> {
    if chunk.heightmaps_stale() {
        return Cow::Owned(chunk.primed_heightmap(kind));
    }
    if let Some(stored) = chunk.heightmaps().get(kind) {
        return Cow::Borrowed(stored);
    }
    debug!(
        "chunk [{}, {}] has no {} heightmap; sending zeros",
        chunk.pos().x,
        chunk.pos().z,
        kind.nbt_name()
    );
    Cow::Owned(BitStorage::new(
        Heightmaps::bits_for_height(chunk.height()),
        256,
    ))
}

/// Light masks and arrays, following Paper's `SWMRNibbleArray.toVanillaNibble` (R32): `Null`
/// and `Hidden` set no bit, `Uninit` sets the "empty" bit, `Init` sets the mask bit and
/// appends its 2048 bytes, even when they are all zero.
fn light_data(chunk: &Chunk) -> LightData {
    light_data_filtered(chunk, None, None)
}

/// [`light_data`] restricted to the light sections flagged in `sky` and `block` (vanilla's
/// `ClientboundLightUpdatePacketData` with changed-section filters, sent by `light_update`);
/// `None` considers every section, like the chunk packet. A flagged section that has no data
/// sets no bit.
pub(crate) fn light_data_filtered(
    chunk: &Chunk,
    sky: Option<&SectionBits>,
    block: Option<&SectionBits>,
) -> LightData {
    let (sky_mask, empty_sky_mask, sky_light) = light_part(chunk.light().sky(), sky);
    let (block_mask, empty_block_mask, block_light) = light_part(chunk.light().block(), block);
    LightData {
        sky_mask,
        block_mask,
        empty_sky_mask,
        empty_block_mask,
        sky_light,
        block_light,
    }
}

fn light_part(
    nibbles: &[LightNibble],
    filter: Option<&SectionBits>,
) -> (BitSet, BitSet, Vec<ByteArray>) {
    let mut mask = BitSet::new();
    let mut empty = BitSet::new();
    let mut arrays = Vec::new();
    for (index, nibble) in nibbles.iter().enumerate() {
        if filter.is_some_and(|filter| !filter.contains(index)) {
            continue;
        }
        match nibble {
            LightNibble::Null | LightNibble::Hidden(_) => {}
            LightNibble::Uninit => empty.set(index),
            LightNibble::Init(layer) => {
                mask.set(index);
                arrays.push(ByteArray(layer.bytes().into_owned()));
            }
        }
    }
    (mask, empty, arrays)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::dimension::dimension_type;
    use plank_protocol::Decode;
    use plank_types::ChunkPos;

    /// A section of one biome is stored as a filled container without building its 4096
    /// values; it must go out as the same bytes.
    #[test]
    fn a_filled_biome_container_is_sent_like_one_built_from_its_values() {
        for biome in [0, 7, 63] {
            let bytes = |container: &PalettedContainer| {
                let mut out = Vec::new();
                write_container(container, &mut out).unwrap();
                out
            };
            let kind = plank_world::ContainerKind::BlockBiomes;
            assert_eq!(
                bytes(&PalettedContainer::filled(kind, biome)),
                bytes(&PalettedContainer::from_values(kind, &[biome; 4096])),
            );
        }
    }

    /// One paletted container read back the way the official client's
    /// `LevelChunkSection.read` does: bits, then the palette (none for a single value or the
    /// direct global palette), then the packed longs for `size` entries.
    fn read_container(data: &mut &[u8], size: usize, indirect_max: u8) -> (u8, Vec<u32>, Vec<u64>) {
        use plank_protocol::Decode;
        use plank_protocol::types::VarInt;
        let bits = u8::decode(data).unwrap();
        if bits == 0 {
            let value = u32::try_from(VarInt::decode(data).unwrap().0).unwrap();
            return (0, vec![value], Vec::new());
        }
        let palette = if bits <= indirect_max {
            let len = usize::try_from(VarInt::decode(data).unwrap().0).unwrap();
            (0..len)
                .map(|_| u32::try_from(VarInt::decode(data).unwrap().0).unwrap())
                .collect()
        } else {
            Vec::new()
        };
        let words = size.div_ceil(64 / usize::from(bits));
        let packed = (0..words).map(|_| u64::decode(data).unwrap()).collect();
        (bits, palette, packed)
    }

    /// The 4096 values of a container, unpacked with the bit width as sent.
    fn unpack(words: &[u64], bits: u8, palette: &[u32], size: usize) -> Vec<u32> {
        if bits == 0 {
            return vec![palette[0]; size];
        }
        let per_word = 64 / usize::from(bits);
        let mask = (1u64 << bits) - 1;
        (0..size)
            .map(|i| {
                let raw = u32::try_from(
                    (words[i / per_word] >> ((i % per_word) * usize::from(bits))) & mask,
                )
                .unwrap();
                palette
                    .get(usize::try_from(raw).unwrap())
                    .copied()
                    .unwrap_or(raw)
            })
            .collect()
    }

    #[test]
    fn empty_chunk_layout() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(3, -2), overworld, 41);
        chunk.fill_simple_light(true);
        let packet = encode_chunk(&chunk).unwrap();
        assert_eq!((packet.x, packet.z), (3, -2));
        assert_eq!(packet.chunk.heightmaps.len(), 3);
        // Each empty section: 0i16, 0i16, bits 0 + VarInt air(0), bits 0 + VarInt biome 41.
        let one = [0, 0, 0, 0, 0, 0, 0, 41];
        assert_eq!(packet.chunk.sections.0.len(), one.len() * 24);
        assert_eq!(&packet.chunk.sections.0[..8], &one);
        // A 26.3 reader reads every section to the last byte: 64 biome entries.
        let mut data = packet.chunk.sections.0.as_slice();
        for _ in 0..24 {
            let _ = i16::decode(&mut data).unwrap();
            let _ = i16::decode(&mut data).unwrap();
            let _ = read_container(&mut data, 4096, 8);
            let (bits, palette, _) = read_container(&mut data, 64, 3);
            assert_eq!((bits, palette[0]), (0, 41));
        }
        assert!(data.is_empty());
        // Like Paper, an empty chunk only carries light for the section below the world (dark,
        // "empty" bit) and the first world section (bright); the client assumes full sky
        // light above. Block light is all zero (only "empty" bits).
        assert!(packet.light.empty_sky_mask.get(0));
        assert!(packet.light.sky_mask.get(1));
        assert_eq!(packet.light.sky_light.len(), 1);
        assert!(packet.light.block_light.is_empty());
        assert!(packet.light.empty_block_mask.get(1));
        assert!(!packet.light.empty_block_mask.get(2));
    }

    #[test]
    fn a_26_4_chunk_sends_4096_biomes_per_section() {
        use plank_data::GameVersion;
        plank_mojang::testing::install_registries().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let plains = plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .and_then(|r| r.id_of("minecraft:plains"))
            .unwrap();
        let desert = plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .and_then(|r| r.id_of("minecraft:desert"))
            .unwrap();
        let mut chunk =
            Chunk::empty_for(GameVersion::V26_4, ChunkPos::new(0, 0), overworld, plains);
        // One section with two biomes, split by x: a 26.4 client reads every block.
        let section_index = 4;
        let section = chunk.section_mut(section_index).unwrap();
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    section.set_biome(x, y, z, if x < 8 { plains } else { desert });
                }
            }
        }
        let packet = encode_chunk(&chunk).unwrap();
        let mut data = packet.chunk.sections.0.as_slice();
        for index in 0..chunk.sections().len() {
            let _ = i16::decode(&mut data).unwrap();
            let _ = i16::decode(&mut data).unwrap();
            let _ = read_container(&mut data, 4096, 8);
            let (bits, palette, words) = read_container(&mut data, 4096, 8);
            let values = unpack(&words, bits, &palette, 4096);
            if index == section_index {
                assert_eq!(bits, 1);
                assert_eq!(palette, [plains, desert]);
                for y in 0..16usize {
                    for z in 0..16usize {
                        for x in 0..16usize {
                            let expected = if x < 8 { plains } else { desert };
                            assert_eq!(
                                values[plank_world::ContainerKind::BlockBiomes.index(x, y, z)],
                                expected,
                                "{x} {y} {z}"
                            );
                        }
                    }
                }
            } else {
                assert!(values.iter().all(|&value| value == plains));
            }
        }
        // The official reader ends exactly at the last byte.
        assert!(data.is_empty());
    }

    /// The official writer's biome container for `values` (one per entry of the container's
    /// grid): the palette in first-occurrence order, the entries packed at the strategy's
    /// width. Built here without Plank's palette code so the round trip is a real check.
    fn official_biome_container(size: usize, values: &[u32]) -> Vec<u8> {
        let mut palette: Vec<u32> = Vec::new();
        let mut indices = Vec::with_capacity(values.len());
        for &value in values {
            let index = palette.iter().position(|&entry| entry == value);
            indices.push(if let Some(index) = index {
                u32::try_from(index).unwrap()
            } else {
                palette.push(value);
                u32::try_from(palette.len() - 1).unwrap()
            });
        }
        let bits = if palette.len() <= 1 {
            0
        } else {
            u32::try_from(palette.len() - 1).unwrap().ilog2() + 1
        };
        let mut out = vec![u8::try_from(bits).unwrap()];
        let mut varint = |value: i32| VarInt(value).encode(&mut out).unwrap();
        if bits == 0 {
            varint(i32::try_from(palette[0]).unwrap());
            return out;
        }
        varint(i32::try_from(palette.len()).unwrap());
        for &entry in &palette {
            varint(i32::try_from(entry).unwrap());
        }
        let mut storage = BitStorage::new(bits, size);
        for (index, &value) in indices.iter().enumerate() {
            storage.set(index, value);
        }
        for word in storage.into_words() {
            word.encode(&mut out).unwrap();
        }
        out
    }

    #[test]
    fn official_biome_sections_round_trip_both_versions() {
        use plank_data::GameVersion;
        // The container does not validate global ids against the registry; distinct values
        // are what the palette rules see.
        let biome = |index: usize| u32::try_from(index).unwrap();
        // One, two and many biomes: every strategy step of each version's container.
        for (version, size, counts, indirect_max) in [
            (GameVersion::V26_3, 64, &[1usize, 2, 8][..], 3u8),
            (GameVersion::V26_4, 4096, &[1, 2, 9, 33, 129], 8),
        ] {
            let kind = plank_world::ContainerKind::section_biomes(version);
            for &count in counts {
                let values: Vec<u32> = (0..size).map(|i| biome(i % count)).collect();
                let biome_bytes = official_biome_container(size, &values);
                let mut section = vec![0, 0, 0, 0];
                // The block container of an empty section: one value, no data.
                section.extend([0, 0]);
                section.extend(&biome_bytes);

                // Read it as the client does.
                let mut data = section.as_slice();
                let _ = i16::decode(&mut data).unwrap();
                let _ = i16::decode(&mut data).unwrap();
                let _ = read_container(&mut data, 4096, 8);
                let (bits, palette, words) = read_container(&mut data, size, indirect_max);
                assert!(data.is_empty(), "{version} {count}");
                assert_eq!(unpack(&words, bits, &palette, size), values);

                // Write it back from what was read: same palette order and longs.
                let container =
                    PalettedContainer::from_disk(kind, palette, (bits != 0).then_some(words))
                        .unwrap();
                let mut written = Vec::new();
                write_container(&container, &mut written).unwrap();
                assert_eq!(written, biome_bytes, "{version} {count}");
            }
        }
    }

    #[test]
    fn light_states_follow_paper() {
        use plank_world::{ChunkLight, LightLayer, LightOrigin};
        plank_mojang::testing::install_registries().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld, 41);
        let mut sky = vec![LightNibble::Null; 26];
        sky[0] = LightNibble::Uninit;
        sky[1] = LightNibble::Init(LightLayer::filled(0)); // all zero, still sent
        sky[2] = LightNibble::Hidden(LightLayer::filled(15)); // never sent
        sky[3] = LightNibble::Init(LightLayer::filled(15));
        chunk.set_light(ChunkLight::new(
            LightOrigin::Computed,
            sky,
            vec![LightNibble::Null; 26],
        ));
        let light = encode_chunk(&chunk).unwrap().light;
        assert!(light.empty_sky_mask.get(0) && !light.sky_mask.get(0));
        assert!(light.sky_mask.get(1) && !light.empty_sky_mask.get(1));
        assert!(!light.sky_mask.get(2) && !light.empty_sky_mask.get(2));
        assert!(light.sky_mask.get(3));
        assert_eq!(light.sky_light.len(), 2);
        assert!(light.sky_light[0].0.iter().all(|&b| b == 0));
        assert!(light.sky_light[1].0.iter().all(|&b| b == 0xFF));
        assert!(light.block_light.is_empty());
    }

    #[test]
    fn filters_keep_only_flagged_sections() {
        use plank_world::{ChunkLight, LightLayer, LightOrigin};
        plank_mojang::testing::install_registries().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld, 41);
        let mut sky = vec![LightNibble::Init(LightLayer::filled(15)); 26];
        sky[0] = LightNibble::Uninit;
        sky[4] = LightNibble::Null;
        let mut block = vec![LightNibble::Uninit; 26];
        block[2] = LightNibble::Init(LightLayer::filled(7));
        chunk.set_light(ChunkLight::new(LightOrigin::Computed, sky, block));
        let mut sky_filter = SectionBits::default();
        for index in [0, 3, 4] {
            sky_filter.insert(index);
        }
        let mut block_filter = SectionBits::default();
        block_filter.insert(2);
        let light = light_data_filtered(&chunk, Some(&sky_filter), Some(&block_filter));
        let bits = |mask: &BitSet| (0..26).filter(|&i| mask.get(i)).collect::<Vec<_>>();
        // Section 4 is flagged but has no data: no bit at all.
        assert_eq!(bits(&light.sky_mask), [3]);
        assert_eq!(bits(&light.empty_sky_mask), [0]);
        assert_eq!(bits(&light.block_mask), [2]);
        assert!(bits(&light.empty_block_mask).is_empty());
        assert_eq!((light.sky_light.len(), light.block_light.len()), (1, 1));
        // No filter: the chunk packet's light.
        assert_eq!(light_data_filtered(&chunk, None, None), light_data(&chunk));
        assert_eq!(bits(&light_data(&chunk).empty_block_mask).len(), 25);
    }

    #[test]
    fn heightmaps_are_sent_as_stored_or_primed_when_stale() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld, 41);
        chunk.set_block(0, -64, 0, stone);
        let mut stored = vec![0u64; 37];
        stored[5] = 0x1234; // values Plank would never compute: sent verbatim
        chunk
            .heightmaps_mut()
            .set_raw(HeightmapKind::MotionBlocking, stored.clone())
            .unwrap();
        let packet = encode_chunk(&chunk).unwrap();
        let ids: Vec<i32> = packet.chunk.heightmaps.iter().map(|h| h.kind.0).collect();
        assert_eq!(ids, [1, 4, 5]);
        #[allow(clippy::cast_possible_wrap)]
        let expected: Vec<i64> = stored.iter().map(|&w| w as i64).collect();
        assert_eq!(packet.chunk.heightmaps[1].data, expected);
        assert_eq!(packet.chunk.heightmaps[0].data[0], 1); // WORLD_SURFACE column 0 = 1

        // Section edits make the stored values stale: fresh priming is sent instead.
        chunk.section_mut(1).unwrap().set_block(0, 0, 0, stone);
        let packet = encode_chunk(&chunk).unwrap();
        for heightmap in &packet.chunk.heightmaps {
            assert_eq!(heightmap.data[0], 17, "kind {}", heightmap.kind.0);
        }

        // A missing kind is sent as zeros.
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        chunk
            .heightmaps_mut()
            .remove(HeightmapKind::MotionBlockingNoLeaves);
        let packet = encode_chunk(&chunk).unwrap();
        assert_eq!(packet.chunk.heightmaps[2].data, vec![0; 37]);
    }

    #[test]
    fn all_zero_init_sections_are_sent() {
        use plank_world::{ChunkLight, LightLayer, LightOrigin};
        plank_mojang::testing::install_registries().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld, 41);
        // Every light section Init and all zero, sky and block: all 26 bits and arrays are
        // sent (R32); only `Uninit` uses the "empty" mask.
        let dark = vec![LightNibble::Init(LightLayer::filled(0)); 26];
        chunk.set_light(ChunkLight::new(LightOrigin::Computed, dark.clone(), dark));
        let light = encode_chunk(&chunk).unwrap().light;
        for index in 0..26 {
            assert!(light.sky_mask.get(index) && light.block_mask.get(index));
            assert!(!light.empty_sky_mask.get(index) && !light.empty_block_mask.get(index));
        }
        assert_eq!(light.sky_light.len(), 26);
        assert_eq!(light.block_light.len(), 26);
        assert!(
            light
                .block_light
                .iter()
                .all(|a| a.0.len() == 2048 && a.0.iter().all(|&b| b == 0))
        );
    }

    fn type_id(name: &str) -> u32 {
        plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|r| r.id_of(name))
            .unwrap()
    }

    /// A chunk at (1, -1) with a chest, a sign (with its stored text) and a pending entity.
    fn chunk_with_block_entities() -> Chunk {
        use plank_nbt::Compound;
        use plank_world::{BlockEntity, LocalPos};
        plank_mojang::testing::install_registries().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(1, -1), overworld, 41);
        let sign_state = plank_data::blocks::default_state("minecraft:oak_sign").unwrap();
        let chest_state = plank_data::blocks::default_state("minecraft:chest").unwrap();
        chunk.set_block(3, 70, 9, sign_state);
        chunk.set_block(15, -64, 0, chest_state);
        let text = Compound::new()
            .with(
                "messages",
                Tag::List(vec!["Hi".into(), "".into(), "".into(), "".into()]),
            )
            .with("color", "black")
            .with("has_glowing_text", false);
        let entities = chunk.block_entities_mut();
        entities.insert(
            LocalPos::from_block(19, 70, -7),
            BlockEntity {
                kind: type_id("minecraft:sign"),
                nbt: Compound::new()
                    .with("id", "minecraft:sign")
                    .with("x", 19)
                    .with("y", 70)
                    .with("z", -7)
                    .with("front_text", text.clone())
                    .with("back_text", text)
                    .with("is_waxed", false)
                    .with("keepPacked", false)
                    .with("components", Compound::new())
                    .with("PublicBukkitValues", Compound::new().with("a:b", 1i8)),
            },
        );
        entities.insert(
            LocalPos::from_block(31, -64, -16),
            BlockEntity {
                kind: type_id("minecraft:chest"),
                nbt: Compound::new()
                    .with("id", "minecraft:chest")
                    .with("Items", Tag::List(vec![])),
            },
        );
        entities.push_pending(
            Compound::new()
                .with("id", "plugin:thing")
                .with("x", 16)
                .with("y", 0)
                .with("z", -16),
        );
        chunk
    }

    #[test]
    fn live_block_entities_are_sent_in_yzx_order() {
        let chunk = chunk_with_block_entities();
        let entities = encode_chunk(&chunk).unwrap().chunk.block_entities;
        // The pending entity is never sent; the chest (lower Y) comes first.
        assert_eq!(entities.len(), 2);
        let chest = &entities[0];
        assert_eq!(chest.packed_xz, 0xF0); // x 15, z 0
        assert_eq!(chest.y, -64);
        assert_eq!(chest.kind.0, 1);
        assert_eq!(chest.data, Nbt(None));
        let sign = &entities[1];
        assert_eq!(sign.packed_xz, 0x39); // x 3, z 9
        assert_eq!(sign.y, 70);
        assert_eq!(sign.kind.0, 7);
        let Some(Tag::Compound(tag)) = &sign.data.0 else {
            panic!("the sign has an update tag");
        };
        assert_eq!(tag.len(), 3); // front_text, back_text, is_waxed
        assert!(!tag.contains_key("PublicBukkitValues") && !tag.contains_key("id"));
    }

    #[test]
    fn block_entity_wire_layout() {
        let chunk = chunk_with_block_entities();
        let packet = encode_chunk(&chunk).unwrap();
        let mut bytes = Vec::new();
        packet.chunk.block_entities.encode(&mut bytes).unwrap();
        // VarInt count, then the chest: packed xz, i16 Y (big-endian), VarInt type, and an
        // empty tag as a single TAG_End byte (`Nbt(None)`). Evidence: the 26.3 jar's
        // `ClientboundLevelChunkPacketData$BlockEntityInfo` carries `Optional<CompoundTag>`
        // through `ByteBufCodecs.OPTIONAL_COMPOUND_TAG` and `create` maps an empty update tag
        // to `Optional.empty()`; a live Paper 26.3-259 chunk with a chest and a furnace sends
        // entries `33 ff c4 01 00` and `53 ff c4 00 00` (tag `00`); the oracle decodes and
        // re-encodes this frame with no errors or warnings. See
        // `docs/research/packet-oracle-runs.md`, "Empty block-entity update tag".
        assert_eq!(&bytes[..6], &[2, 0xF0, 0xFF, 0xC0, 1, 0x00]);
        // The sign: packed xz, Y 70, type 7, then a nameless compound root.
        assert_eq!(&bytes[6..11], &[0x39, 0x00, 70, 7, 0x0A]);
        let (tag, used) = plank_nbt::from_network_bytes(&bytes[10..]).unwrap();
        assert_eq!(10 + used, bytes.len());
        assert_eq!(Nbt(tag), packet.chunk.block_entities[1].data);

        let mut empty = Vec::new();
        Nbt(None).encode(&mut empty).unwrap();
        assert_eq!(empty, [0x00]);
    }

    #[test]
    fn trial_spawner_tag_follows_the_block_state() {
        use plank_nbt::Compound;
        use plank_world::{BlockEntity, LocalPos};
        plank_mojang::testing::install_registries().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let trial_spawner = plank_data::blocks::block("minecraft:trial_spawner").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld, 41);
        chunk.block_entities_mut().insert(
            LocalPos::from_block(2, 10, 2),
            BlockEntity {
                kind: type_id("minecraft:trial_spawner"),
                nbt: Compound::new().with("next_mob_spawns_at", 99i64),
            },
        );
        for (value, expected) in [("active", true), ("waiting_for_players", false)] {
            let state = trial_spawner
                .state_with(&[("trial_spawner_state", value)])
                .unwrap();
            chunk.set_block(2, 10, 2, state);
            let entities = encode_chunk(&chunk).unwrap().chunk.block_entities;
            assert_eq!(entities[0].data.0.is_some(), expected, "{value}");
        }
    }

    /// A chunk with `signs` signs and `chests` chests, signs first in sending order.
    fn crowded_chunk(signs: i32, chests: i32) -> Chunk {
        use plank_nbt::Compound;
        use plank_world::{BlockEntity, LocalPos};
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(2, 3), overworld, 41);
        let sign_state = plank_data::blocks::default_state("minecraft:oak_sign").unwrap();
        let chest_state = plank_data::blocks::default_state("minecraft:chest").unwrap();
        for i in 0..signs + chests {
            let (x, z, y) = (i % 16, (i / 16) % 16, -64 + i / 256);
            let (state, name) = if i < signs {
                (sign_state, "minecraft:sign")
            } else {
                (chest_state, "minecraft:chest")
            };
            chunk.set_block(
                usize::try_from(x).unwrap(),
                y,
                usize::try_from(z).unwrap(),
                state,
            );
            chunk.block_entities_mut().insert(
                LocalPos::from_block(x, y, z),
                BlockEntity {
                    kind: type_id(name),
                    nbt: Compound::new().with("id", name),
                },
            );
        }
        chunk
    }

    #[test]
    fn up_to_750_block_entities_stay_in_the_chunk_packet() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let chunk = crowded_chunk(750, 0);
        assert_eq!(
            encode_chunk(&chunk).unwrap().chunk.block_entities.len(),
            750
        );
        assert!(excess_block_entities(&chunk).is_empty());
    }

    #[test]
    fn block_entities_past_750_with_update_packets_are_sent_apart() {
        plank_mojang::testing::install_registries().expect("official server jar");
        // 752 signs then 3 chests: the 751st and 752nd signs move out; the chests (no update
        // packet) stay in the chunk packet even past the limit.
        let chunk = crowded_chunk(752, 3);
        let inside = encode_chunk(&chunk).unwrap().chunk.block_entities;
        assert_eq!(inside.len(), 753);
        let extra = excess_block_entities(&chunk);
        assert_eq!(extra.len(), 2);
        // Index 750 is local (14, 14, -62) of chunk (2, 3).
        assert_eq!(extra[0].pos, BlockPos::new(32 + 14, -62, 48 + 14));
        assert_eq!(
            extra[0].kind.0,
            i32::try_from(type_id("minecraft:sign")).unwrap()
        );
        assert!(matches!(extra[0].data.0, Some(Tag::Compound(_))));
        assert_eq!(extra[1].pos, BlockPos::new(32 + 15, -62, 48 + 14));
    }
}
