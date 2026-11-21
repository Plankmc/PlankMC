//! Container faces (M9b design D25; package BE): each container kind's exposed slots per face
//! and its `canPlaceItem`, `canPlaceItemThroughFace` and `canTakeItemThroughFace` rules, for
//! hoppers, droppers and crafters ([`super::insert`]): furnaces, smokers and blast furnaces,
//! brewing stands, the composter, and jukeboxes and shelves (package ST).
//!
//! W0 stubs: every slot on every face, with no rules (M9's containers).

use plank_items::ItemStack;

use crate::world::Direction;

/// `WorldlyContainer.getSlotsForFace`: the slots `face` exposes for the block of `state`;
/// `None` for a container without faces (every slot). W0 stub: `None`.
pub fn slots_for_face(state: u16, face: Direction) -> Option<&'static [usize]> {
    let _ = (state, face);
    None
}

/// `canPlaceItemThroughFace` (with `canPlaceItem`) for `slot` of the block of `state`. W0
/// stub: `true`.
pub fn can_place_through_face(state: u16, slot: usize, stack: &ItemStack, face: Direction) -> bool {
    let _ = (state, slot, stack, face);
    true
}

/// `canTakeItemThroughFace` for `slot` of the block of `state`. W0 stub: `true`.
pub fn can_take_through_face(state: u16, slot: usize, stack: &ItemStack, face: Direction) -> bool {
    let _ = (state, slot, stack, face);
    true
}
