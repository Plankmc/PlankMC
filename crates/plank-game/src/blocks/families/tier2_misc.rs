//! Small tier-2 families: cocoa pods, jigsaw blocks and frogspawn.
//!
//! * Cocoa faces the first horizontal look direction in which a `#supports_cocoa` block
//!   (jungle logs) stands next to it, and drops when that block goes. Its growth is M9.
//! * A jigsaw block's `orientation` is the clicked face as its front, with the top pointing
//!   up, or away from the player when the front is vertical.
//! * Frogspawn needs a water source below (`#supports_frogspawn`) and no fluid where it lies;
//!   it goes at once without them. Hatching is M11.

use plank_types::BlockPos;

use super::state::{dir_name, get_dir, in_static_tag, is_horizontal, with, with_dir};
use super::{Family, family};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::{BlockWorld, Direction, relative};

/// `getStateForPlacement` of cocoa and jigsaw blocks (frogspawn keeps its default state).
pub fn state_for_placement(
    world: &dyn BlockWorld,
    fresh: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    match family(fresh) {
        Family::Cocoa => context
            .nearest_looking_directions()
            .into_iter()
            .filter(|d| is_horizontal(*d))
            .map(|direction| with_dir(fresh, "facing", direction))
            .find(|candidate| can_survive(world, *candidate, pos)),
        Family::Jigsaw => {
            let front = context.clicked_face();
            let top = if is_horizontal(front) {
                Direction::Up
            } else {
                context.horizontal_direction().opposite()
            };
            Some(with(
                fresh,
                "orientation",
                &format!("{}_{}", dir_name(front), dir_name(top)),
            ))
        }
        _ => Some(fresh),
    }
}

/// `canSurvive` of cocoa and frogspawn.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    match family(state) {
        Family::Cocoa => get_dir(state, "facing").is_some_and(|facing| {
            in_static_tag(
                world.state(relative(pos, facing)),
                "minecraft:supports_cocoa",
            )
        }),
        Family::Frogspawn => {
            let below = world.state(relative(pos, Direction::Down));
            let water_below = plank_data::physics::state(below)
                .is_some_and(|p| p.fluid.is_water() && p.fluid_source);
            (water_below || in_static_tag(below, "minecraft:supports_frogspawn"))
                && super::state::fluid_empty(world.state(pos))
        }
        _ => true,
    }
}

/// `updateShape` of cocoa (its support side) and frogspawn (any side).
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let checks = match family(state) {
        Family::Cocoa => get_dir(state, "facing") == Some(update.direction),
        Family::Frogspawn => true,
        _ => false,
    };
    if checks && !can_survive(world.as_dyn(), state, update.pos) {
        0
    } else {
        state
    }
}
