//! Encoding of a world chunk into `level_chunk_with_light` (vanilla's
//! `ClientboundLevelChunkPacketData` + `ClientboundLightUpdatePacketData`).

use std::borrow::Cow;

use plank_protocol::packets::play::{ChunkData, Heightmap, LevelChunkWithLight, LightData};
use plank_protocol::types::{BitSet, ByteArray, VarInt};
use plank_protocol::{Encode, EncodeError};
use plank_world::{
    BitStorage, Chunk, HeightmapKind, Heightmaps, LightNibble, Palette, PalettedContainer,
};
use tracing::debug;

/// Builds the chunk packet for `chunk`.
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
            block_entities: Vec::new(),
        },
        light: light_data(chunk),
    })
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
    let (sky_mask, empty_sky_mask, sky_light) = light_part(chunk.light().sky());
    let (block_mask, empty_block_mask, block_light) = light_part(chunk.light().block());
    LightData {
        sky_mask,
        block_mask,
        empty_sky_mask,
        empty_block_mask,
        sky_light,
        block_light,
    }
}

fn light_part(nibbles: &[LightNibble]) -> (BitSet, BitSet, Vec<ByteArray>) {
    let mut mask = BitSet::new();
    let mut empty = BitSet::new();
    let mut arrays = Vec::new();
    for (index, nibble) in nibbles.iter().enumerate() {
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
    use plank_types::ChunkPos;

    #[test]
    fn empty_chunk_layout() {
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
    fn light_states_follow_paper() {
        use plank_world::{ChunkLight, LightLayer, LightOrigin};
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
    fn heightmaps_are_sent_as_stored_or_primed_when_stale() {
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
}
