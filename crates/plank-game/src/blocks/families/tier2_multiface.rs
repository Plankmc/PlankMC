//! Face-attached sheets (tier 2): glow lichen, sculk veins and resin clumps
//! (`MultifaceBlock`, one boolean per face) and vines (`VineBlock`: up and the four sides,
//! which may also hang from the vine above).
//!
//! Multiface blocks take the first face, in the player's look order, that the block behind it
//! covers fully (support or collision face) and that is not already set; clicking an existing
//! sheet with its own item adds a face in place. Each face goes when its support does, the
//! block when no face is left. Vines work the same way for their five faces, but a side face
//! also survives under a vine with the same face, and the up face is checked against the top
//! face of the block above when updated (vanilla's quirk: placement checks its bottom face).

use plank_data::shapes::Aabb;
use plank_types::BlockPos;

use super::state::{dir_name, get_bool, same_block, with_bool};
use super::{Family, default_can_be_replaced, family};
use crate::blocks::shape_update::ShapeUpdate;
use crate::blocks::support::{collision_shape, is_face_full, support_shape};
use crate::interaction::place_context::PlaceContext;
use crate::world::{BlockWorld, Direction, relative};

/// The vine's faces (it has no `down`).
const VINE_FACES: [Direction; 5] = [
    Direction::Up,
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// Whether `state` has the face towards `direction` (`hasFace`; `false` when absent).
fn has_face(state: u16, direction: Direction) -> bool {
    get_bool(state, dir_name(direction))
}

/// Whether the block has a face property towards `direction` (`isFaceSupported`).
fn supports_face(state: u16, direction: Direction) -> bool {
    super::state::has(state, dir_name(direction))
}

fn faces(state: u16) -> impl Iterator<Item = Direction> {
    Direction::ALL
        .into_iter()
        .filter(move |d| has_face(state, *d))
}

fn full_face(shape: &[Aabb], face: Direction) -> bool {
    is_face_full(shape, face)
}

/// `MultifaceBlock.canAttachTo`: the neighbour in `direction` covers its face towards us,
/// with its support shape or its collision shape.
pub fn can_attach_to(neighbour: u16, direction: Direction) -> bool {
    let face = direction.opposite();
    full_face(support_shape(neighbour), face) || full_face(collision_shape(neighbour), face)
}

fn attachable(world: &dyn BlockWorld, pos: BlockPos, direction: Direction) -> bool {
    can_attach_to(world.state(relative(pos, direction)), direction)
}

/// `getStateForPlacement` of multiface blocks and vines.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    fresh: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    let old = world.state(pos);
    match family(fresh) {
        Family::Multiface => {
            context
                .nearest_looking_directions()
                .into_iter()
                .find_map(|direction| {
                    let valid = supports_face(fresh, direction)
                        && !(same_block(old, fresh) && has_face(old, direction))
                        && attachable(world, pos, direction);
                    if !valid {
                        return None;
                    }
                    // The clicked sheet itself, or a fresh one (waterlogged in a water source).
                    let base = if same_block(old, fresh) { old } else { fresh };
                    Some(with_bool(base, dir_name(direction), true))
                })
        }
        Family::Vine => {
            let clicked_vine = same_block(old, fresh);
            let base = if clicked_vine { old } else { fresh };
            for direction in context.nearest_looking_directions() {
                if direction == Direction::Down {
                    continue;
                }
                let occupied = clicked_vine && has_face(old, direction);
                if !occupied && vine_supported_at(world, fresh, pos, direction) {
                    return Some(with_bool(base, dir_name(direction), true));
                }
            }
            clicked_vine.then_some(base)
        }
        _ => Some(fresh),
    }
}

/// `VineBlock.canSupportAtFace`.
fn vine_supported_at(
    world: &dyn BlockWorld,
    vine_state: u16,
    pos: BlockPos,
    direction: Direction,
) -> bool {
    // Test order is pinned: down is refused outright, then the neighbour in the face's
    // direction, then up, and only a side face reads the vine overhead.
    if direction == Direction::Down {
        false
    } else if attachable(world, pos, direction) {
        true
    } else if direction == Direction::Up {
        false
    } else {
        let overhead = world.state(relative(pos, Direction::Up));
        same_block(overhead, vine_state) && has_face(overhead, direction)
    }
}

/// `VineBlock.getUpdatedState`: drops the faces that lost their support.
fn vine_updated(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let mut result = state;
    let above_pos = relative(pos, Direction::Up);
    if has_face(result, Direction::Up) {
        // Vanilla passes `DOWN` here, so the top face of the block above is tested.
        result = with_bool(
            result,
            "up",
            can_attach_to(world.state(above_pos), Direction::Down),
        );
    }
    for direction in HORIZONTAL_ORDER {
        if has_face(result, direction) {
            let supported = vine_supported_at(world, state, pos, direction);
            result = with_bool(result, dir_name(direction), supported);
        }
    }
    result
}

/// `Direction.Plane.HORIZONTAL` iteration order: north, east, south, west.
const HORIZONTAL_ORDER: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

fn vine_has_faces(state: u16) -> bool {
    VINE_FACES.iter().any(|d| has_face(state, *d))
}

/// `canSurvive` of multiface blocks and vines.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    match family(state) {
        Family::Multiface => {
            let mut any = false;
            for direction in faces(state) {
                if !attachable(world, pos, direction) {
                    return false;
                }
                any = true;
            }
            any
        }
        Family::Vine => vine_has_faces(vine_updated(world, state, pos)),
        _ => true,
    }
}

/// `canBeReplaced` of multiface blocks and vines.
pub fn can_be_replaced(world: &dyn BlockWorld, state: u16, context: &PlaceContext<'_>) -> bool {
    match family(state) {
        // Anything but the block's own item replaces the sheet; its own item adds a face.
        Family::Multiface => {
            !context.holds_item_of(state) || Direction::ALL.iter().any(|d| !has_face(state, *d))
        }
        Family::Vine => {
            let clicked = world.state(context.clicked_pos());
            if same_block(clicked, state) {
                VINE_FACES.iter().filter(|d| has_face(clicked, **d)).count() < VINE_FACES.len()
            } else {
                default_can_be_replaced(state, context)
            }
        }
        _ => default_can_be_replaced(state, context),
    }
}

/// `updateShape` of multiface blocks and vines.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    match family(state) {
        Family::Multiface => {
            if faces(state).next().is_none() {
                return 0;
            }
            let direction = update.direction;
            if has_face(state, direction) && !can_attach_to(update.neighbor_state, direction) {
                let removed = with_bool(state, dir_name(direction), false);
                if faces(removed).next().is_none() {
                    0
                } else {
                    removed
                }
            } else {
                state
            }
        }
        Family::Vine => {
            if update.direction == Direction::Down {
                return state;
            }
            let updated = vine_updated(world.as_dyn(), state, update.pos);
            if vine_has_faces(updated) { updated } else { 0 }
        }
        _ => state,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    /// The support order at a face: down is refused outright (even over a floor), a neighbour
    /// covering the face accepts the side and up directions, up is then refused with nothing
    /// covering it, and a side hangs from a vine of the same face above when nothing covers it.
    #[test]
    fn vine_support_checks_down_first_then_neighbour_then_overhead() {
        let vine = plank_data::blocks::default_state("minecraft:vine").unwrap();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let at = BlockPos::new(0, 0, 0);
        let north_vine = with_bool(vine, "north", true);

        let mut world = MemoryWorld::new();
        world.put(relative(at, Direction::Down), stone);
        assert!(!vine_supported_at(&world, vine, at, Direction::Down));

        world.put(relative(at, Direction::North), stone);
        assert!(vine_supported_at(&world, vine, at, Direction::North));

        let mut world = MemoryWorld::new();
        world.put(relative(at, Direction::Up), stone);
        assert!(vine_supported_at(&world, vine, at, Direction::Up));

        let mut world = MemoryWorld::new();
        assert!(!vine_supported_at(&world, vine, at, Direction::Up));
        world.put(relative(at, Direction::Up), north_vine);
        assert!(vine_supported_at(&world, vine, at, Direction::North));
        assert!(!vine_supported_at(&world, vine, at, Direction::South));
    }
}
