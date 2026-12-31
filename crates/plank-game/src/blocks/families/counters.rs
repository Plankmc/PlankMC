//! Counter families, where clicking with the block's own item adds one more piece in place:
//! snow layers, candles, sea pickles, turtle eggs, flower beds and leaf litter.

use plank_types::BlockPos;

use super::state::{
    self, get_int, in_static_tag, in_tag, same_block, supports_center, with_dir, with_int,
};
use super::{Family, Soil, default_can_be_replaced, family};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::{BlockWorld, Direction, relative};

/// The counter property of a family and its maximum.
fn counter(state: u16) -> Option<(&'static str, i32)> {
    Some(match family(state) {
        Family::SnowLayer => ("layers", 8),
        Family::Candle => ("candles", 4),
        Family::SeaPickle => ("pickles", 4),
        Family::TurtleEgg => ("eggs", 4),
        Family::Segmented(_) => {
            if state::has(state, "flower_amount") {
                ("flower_amount", 4)
            } else {
                ("segment_amount", 4)
            }
        }
        _ => return None,
    })
}

/// `getStateForPlacement`: one more piece on an existing block, else a fresh one.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    fresh: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    let existing = world.state(pos);
    let (property, max) = counter(fresh)?;
    if same_block(existing, fresh) {
        let count = get_int(existing, property).unwrap_or(1);
        return Some(with_int(existing, property, (count + 1).min(max)));
    }
    Some(match family(fresh) {
        Family::Segmented(_) => {
            with_dir(fresh, "facing", context.horizontal_direction().opposite())
        }
        _ => fresh,
    })
}

/// `canBeReplaced`: the same item adds a piece while below the maximum.
pub fn can_be_replaced(world: &dyn BlockWorld, state: u16, context: &PlaceContext<'_>) -> bool {
    let _ = world;
    let Some((property, max)) = counter(state) else {
        return default_can_be_replaced(state, context);
    };
    let count = get_int(state, property).unwrap_or(1);
    let same_item = context.holds_item_of(state);
    if family(state) == Family::SnowLayer {
        if !same_item || count >= max {
            return count == 1;
        }
        return !context.replacing_clicked_on_block() || context.clicked_face() == Direction::Up;
    }
    if !context.is_secondary_use_active() && same_item && count < max {
        return true;
    }
    default_can_be_replaced(state, context)
}

/// `canSurvive` of the counter families.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let below_pos = relative(pos, Direction::Down);
    let below = world.state(below_pos);
    match family(state) {
        Family::SnowLayer => {
            if in_static_tag(below, "minecraft:cannot_support_snow_layer") {
                return false;
            }
            in_static_tag(below, "minecraft:support_override_snow_layer")
                || crate::blocks::support::is_face_full(
                    crate::blocks::support::collision_shape(below),
                    Direction::Up,
                )
                || (same_block(below, state) && get_int(below, "layers") == Some(8))
        }
        Family::Candle => supports_center(world, below_pos, Direction::Up),
        Family::SeaPickle => {
            // A collision face on top, or a sturdy top.
            let has_top = crate::blocks::support::collision_shape(below)
                .iter()
                .any(|b| b[4] >= 1.0 - 1e-7 && b[3] > b[0] && b[5] > b[2]);
            has_top || state::sturdy(below, Direction::Up)
        }
        Family::Segmented(Soil::SturdyTop) => state::sturdy(below, Direction::Up),
        Family::Segmented(Soil::Tag(tag)) => in_tag(below, tag),
        _ => true,
    }
}

/// `updateShape`: snow layers, sea pickles and the segmented plants go when they cannot
/// survive.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let checks = matches!(
        family(state),
        Family::SnowLayer | Family::SeaPickle | Family::Segmented(_)
    );
    if checks && !can_survive(world.as_dyn(), state, update.pos) {
        0
    } else {
        state
    }
}
