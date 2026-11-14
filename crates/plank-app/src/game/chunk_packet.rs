//! Encoding of a world chunk into `level_chunk_with_light` (vanilla's
//! `ClientboundLevelChunkPacketData` + `ClientboundLightUpdatePacketData`).

use plank_protocol::packets::play::{ChunkData, Heightmap, LevelChunkWithLight, LightData};
use plank_protocol::types::{BitSet, ByteArray, VarInt};
use plank_protocol::{Encode, EncodeError};
use plank_world::{Chunk, HeightmapKind, LightLayer, Palette, PalettedContainer};

/// Builds the chunk packet for `chunk`.
pub fn encode_chunk(chunk: &Chunk) -> Result<LevelChunkWithLight, EncodeError> {
    let heightmaps = HeightmapKind::CLIENT
        .iter()
        .map(|&kind| {
            let storage = chunk.heightmap(kind);
            Heightmap {
                kind: VarInt(i32::from(kind as u8)),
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

/// Light masks and arrays. A missing layer sets no bit; an all-zero layer only sets the
/// "empty" bit; anything else sets the mask bit and appends its 2048 bytes.
fn light_data(chunk: &Chunk) -> LightData {
    let (sky_mask, empty_sky_mask, sky_light) = light_part(chunk.sky_light());
    let (block_mask, empty_block_mask, block_light) = light_part(chunk.block_light());
    LightData {
        sky_mask,
        block_mask,
        empty_sky_mask,
        empty_block_mask,
        sky_light,
        block_light,
    }
}

fn light_part(layers: &[Option<LightLayer>]) -> (BitSet, BitSet, Vec<ByteArray>) {
    let mut mask = BitSet::new();
    let mut empty = BitSet::new();
    let mut arrays = Vec::new();
    for (index, layer) in layers.iter().enumerate() {
        match layer {
            None => {}
            Some(layer) if layer.is_zero() => empty.set(index),
            Some(layer) => {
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
}
