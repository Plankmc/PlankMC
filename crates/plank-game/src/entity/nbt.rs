//! The entity disk codecs (M10 design D9): each simulated kind encodes vanilla's key set in
//! vanilla's order (the common keys of EN §1.2, then the kind's keys) and keeps the unknown
//! keys of a loaded entity; static kinds and every unknown type stay opaque compounds in disk
//! order, written back byte for byte unless changed. Types that never serialise (players,
//! lightning) are never saved.
//!
//! W0 stub: nothing decodes into a simulated record yet (items keep M7's codec in
//! [`super::item`]); every compound stays opaque. ES (W1) fills the common keys, each kind's
//! owner its keys.

use plank_nbt::Compound;

use super::Entity;

/// What a stored entity compound decodes into.
#[derive(Debug, Clone, PartialEq)]
pub enum Decoded {
    /// A record of the store (its id is assigned by the caller).
    Record(Box<Entity>),
    /// Kept as stored and written back unchanged (D9).
    Opaque(Compound),
}

/// Decodes one stored entity (`EntityType.loadEntityRecursive` without passengers' records).
pub fn decode(stored: &Compound) -> Decoded {
    Decoded::Opaque(stored.clone())
}

/// The disk form of a record (`Entity.save`), `None` for a kind that is never saved or a
/// record that cannot be encoded.
pub fn encode(entity: &Entity) -> Option<Compound> {
    let _ = entity;
    None
}
