//! Static entities (M10 design D41): item frames, glow item frames, paintings, armor stands,
//! minecarts, boats and chest boats, end crystals and leash knots in loaded chunks, decoded
//! from their stored NBT, tracked and paired with their data, never ticked, saved byte for
//! byte.
//!
//! W0 stub: the record keeps the stored compound. ST (W4) decodes the pairing data.

use plank_nbt::Compound;

/// A stored, unsimulated entity.
#[derive(Debug, Clone, PartialEq)]
pub struct StaticEntity {
    /// The stored compound, written back unchanged (D9).
    pub raw: Compound,
}

/// Decodes a stored compound of a static type, `None` for any other type.
pub fn decode(stored: &Compound) -> Option<StaticEntity> {
    let _ = stored;
    None
}
