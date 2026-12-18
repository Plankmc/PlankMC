//! Light packets of the play state.
//!
//! The light structure itself, [`LightData`], is shared with `level_chunk_with_light` and lives
//! in the parent module.

use super::LightData;
use crate::Packet;
use crate::ids::play::clientbound as cb;
use crate::types::VarInt;

/// Length of one light array (16³ nibbles).
pub const LIGHT_ARRAY_LEN: usize = 2048;

/// `minecraft:light_update`: light of some sections of a chunk column, sent after changes
/// (only the sections flagged in the masks) or by relights (all sections).
///
/// Bit `i` of every mask is light section `min_section - 1 + i`. A section with the data bit
/// gets the next array; one with the empty bit becomes all zero; one with neither bit keeps what
/// the client has.
#[derive(Debug, Clone, PartialEq, Eq, crate::Encode, crate::Decode, Packet)]
#[packet(id = cb::LIGHT_UPDATE)]
pub struct LightUpdate {
    /// Chunk X.
    pub x: VarInt,
    /// Chunk Z.
    pub z: VarInt,
    /// The light structure.
    pub light: LightData,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BitSet, ByteArray};
    use crate::{decode_exact, encode_packet};

    #[test]
    fn light_update_layout() {
        let mut sky_mask = BitSet::new();
        sky_mask.set(5);
        let mut empty_block_mask = BitSet::new();
        empty_block_mask.set(0);
        empty_block_mask.set(9);
        let packet = LightUpdate {
            x: VarInt(-1),
            z: VarInt(2),
            light: LightData {
                sky_mask,
                block_mask: BitSet::new(),
                empty_sky_mask: BitSet::new(),
                empty_block_mask,
                sky_light: vec![ByteArray(vec![0xF0; LIGHT_ARRAY_LEN])],
                block_light: Vec::new(),
            },
        };
        let bytes = encode_packet(&packet).unwrap();
        assert_eq!(bytes[0], 50);
        // x, z, then the masks: sky {5}, block {}, empty sky {}, empty block {0, 9}.
        assert_eq!(
            bytes[1..13],
            [0xFF, 0xFF, 0xFF, 0xFF, 0x0F, 2, 1, 0x20, 0, 0, 2, 0x01]
        );
        assert_eq!(bytes[13], 0x02);
        // One sky array of 2048 bytes, no block arrays.
        assert_eq!(bytes[14..17], [1, 0x80, 0x10]);
        assert_eq!(bytes.len(), 17 + LIGHT_ARRAY_LEN + 1);
        assert_eq!(decode_exact::<LightUpdate>(&bytes[1..]).unwrap(), packet);
    }
}
