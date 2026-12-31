//! Families that depend on the block below or above: plants on their soil, leaves
//! (distance), snowy grass, carpets, pressure plates, cakes and lily pads.
//!
//! Crops (`CropBlock`: wheat, carrots, potatoes, beetroots, torchflower crops) also need raw
//! light without darkening of 8 or more where they stand (M9b design D11). Survival is only
//! checked at placement and on shape updates, so darkness alone never removes a crop.

use plank_types::BlockPos;

use super::state::{self, get_int, has, in_static_tag, in_tag, is_air, with_bool, with_int};
use super::{Family, Soil, family};
use crate::blocks::reactor::{Reactor, reactor};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::light::raw_brightness;
use crate::world::ticks::{TickKind, TickPriority, schedule_tick};
use crate::world::{BlockWorld, Direction, block_id, relative};

/// `LeavesBlock` distance: 7 means no log within reach.
const MAX_DISTANCE: i32 = 7;
/// The raw light a crop needs to survive (`CropBlock.hasSufficientLight`).
const CROP_SURVIVAL_LIGHT: i32 = 8;

/// `CropBlock.hasSufficientLight`: raw light without darkening of 8 or more at `pos` (crops
/// and the pitcher crop's lower half).
pub fn has_crop_light(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    raw_brightness(world, pos, 0) >= CROP_SURVIVAL_LIGHT
}

/// `getStateForPlacement` of the families of this module.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    fresh: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    match family(fresh) {
        Family::Leaves => {
            let state = with_bool(fresh, "persistent", true);
            Some(with_int(state, "distance", leaf_distance(world, pos)))
        }
        Family::Snowy => {
            let above = world.state(relative(pos, Direction::Up));
            Some(with_bool(fresh, "snowy", is_snowy_setting(above)))
        }
        _ => Some(fresh),
    }
}

/// `LeavesBlock.getDistanceAt`: 0 next to a block that prevents decay (logs), a leaf's own
/// distance, else 7.
fn distance_at(state: u16) -> i32 {
    if in_static_tag(state, "minecraft:prevents_nearby_leaf_decay") {
        0
    } else if has(state, "distance") && family(state) == Family::Leaves {
        get_int(state, "distance").unwrap_or(MAX_DISTANCE)
    } else {
        MAX_DISTANCE
    }
}

/// `LeavesBlock.updateDistance`: `state` with the distance its neighbours give it now (the
/// leaves' scheduled tick, [`super::ticked::leaves`]).
pub(super) fn with_updated_distance(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    with_int(state, "distance", leaf_distance(world, pos))
}

/// One more than the nearest neighbour's distance (`LeavesBlock.updateDistance`).
fn leaf_distance(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    let mut distance = MAX_DISTANCE;
    for direction in Direction::ALL {
        distance = distance.min(distance_at(world.state(relative(pos, direction))) + 1);
        if distance == 1 {
            break;
        }
    }
    distance
}

/// `SnowyBlock.isSnowySetting`.
fn is_snowy_setting(state: u16) -> bool {
    in_static_tag(state, "minecraft:snow")
}

/// `canSurvive` of plants, carpets, pressure plates, cakes and lily pads.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let below_pos = relative(pos, Direction::Down);
    let below = world.state(below_pos);
    match family(state) {
        Family::Plant(Soil::Tag(tag)) => {
            in_tag(below, tag) && (reactor(state) != Reactor::Crop || has_crop_light(world, pos))
        }
        Family::Plant(Soil::SturdyTop) => state::sturdy(below, Direction::Up),
        Family::Carpet => !is_air(below),
        Family::PressurePlate => {
            crate::blocks::support::can_support_rigid_block(world, below_pos)
                || state::supports_center(world, below_pos, Direction::Up)
        }
        Family::Cake => state::is_solid(below),
        // Water (or a supporting block) below, and no fluid where the pad goes.
        Family::LilyPad => {
            (state::is_water_source(below) || in_static_tag(below, "minecraft:supports_lily_pad"))
                && state::fluid_empty(world.state(pos))
        }
        _ => true,
    }
}

/// `updateShape` of the families of this module.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    match family(state) {
        Family::Plant(_) | Family::Carpet | Family::LilyPad => {
            if can_survive(world.as_dyn(), state, update.pos) {
                state
            } else {
                0
            }
        }
        Family::PressurePlate | Family::Cake => {
            if update.direction == Direction::Down
                && !can_survive(world.as_dyn(), state, update.pos)
            {
                0
            } else {
                state
            }
        }
        Family::Snowy if update.direction == Direction::Up => {
            with_bool(state, "snowy", is_snowy_setting(update.neighbor_state))
        }
        Family::Leaves => {
            // The distance itself is updated by the scheduled tick (`ticked::leaves`).
            let distance = distance_at(update.neighbor_state) + 1;
            // 26.3 schedules unless the stored distance and the one from the neighbour are both
            // 1; 26.4 only when they differ.
            let old_rule =
                plank_data::game_data::current() == plank_data::GameVersion::V26_3 && distance != 1;
            if old_rule || get_int(state, "distance") != Some(distance) {
                let block = block_id(state);
                schedule_tick(
                    world,
                    TickKind::Block,
                    update.pos,
                    block,
                    1,
                    TickPriority::Normal,
                );
            }
            state
        }
        _ => state,
    }
}
