//! Chorus plants and flowers (tier 2).
//!
//! A chorus plant connects to chorus plants and flowers on every side, and downwards also to
//! the blocks that support it (`#supports_chorus_plant`, end stone); it survives on such a
//! block or another plant below, or beside a plant that stands on one, but not beside a
//! plant when something is both above and below it. A chorus flower survives on a plant or a
//! supporting block, or in the air beside exactly one plant with nothing else around.
//!
//! A plant or flower that can no longer survive is broken by its scheduled tick
//! ([`super::ticked::chorus`], M9 D14); placement checks survival like vanilla. Growth is M9b.

use plank_types::BlockPos;

use super::state::{dir_name, in_static_tag, is_air, name, same_block, with_bool};
use super::{Family, family};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::ticks::{TickKind, TickPriority, schedule_tick};
use crate::world::{BlockWorld, Direction, block_id, relative};

const PLANT: &str = "minecraft:chorus_plant";
const FLOWER: &str = "minecraft:chorus_flower";
const SUPPORTS_PLANT: &str = "minecraft:supports_chorus_plant";
const SUPPORTS_FLOWER: &str = "minecraft:supports_chorus_flower";

fn is(state: u16, block: &str) -> bool {
    name(state) == block
}

/// Whether a plant connects to `neighbour` in `direction`.
fn plant_connects(neighbour: u16, direction: Direction) -> bool {
    is(neighbour, PLANT)
        || is(neighbour, FLOWER)
        || (direction == Direction::Down && in_static_tag(neighbour, SUPPORTS_PLANT))
}

/// `ChorusPlantBlock.getStateWithConnections`.
pub fn state_for_placement(world: &dyn BlockWorld, fresh: u16, context: &PlaceContext<'_>) -> u16 {
    if family(fresh) != Family::ChorusPlant {
        return fresh;
    }
    let pos = context.clicked_pos();
    Direction::ALL.into_iter().fold(fresh, |state, direction| {
        let neighbour = world.state(relative(pos, direction));
        with_bool(
            state,
            dir_name(direction),
            plant_connects(neighbour, direction),
        )
    })
}

/// `canSurvive` of chorus plants and flowers.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let below = world.state(relative(pos, Direction::Down));
    match family(state) {
        Family::ChorusPlant => {
            let above = world.state(relative(pos, Direction::Up));
            let above_and_below = !is_air(above) && !is_air(below);
            for direction in HORIZONTAL_PLANE {
                let side = relative(pos, direction);
                if same_block(world.state(side), state) {
                    if above_and_below {
                        return false;
                    }
                    let under = world.state(relative(side, Direction::Down));
                    if same_block(under, state) || in_static_tag(under, SUPPORTS_PLANT) {
                        return true;
                    }
                }
            }
            same_block(below, state) || in_static_tag(below, SUPPORTS_PLANT)
        }
        Family::ChorusFlower => {
            if is(below, PLANT) || in_static_tag(below, SUPPORTS_FLOWER) {
                return true;
            }
            if !is_air(below) {
                return false;
            }
            let mut one_plant = false;
            for direction in HORIZONTAL_PLANE {
                let side = world.state(relative(pos, direction));
                if is(side, PLANT) {
                    if one_plant {
                        return false;
                    }
                    one_plant = true;
                } else if !is_air(side) {
                    return false;
                }
            }
            one_plant
        }
        _ => true,
    }
}

/// `Direction.Plane.HORIZONTAL` iteration order: north, east, south, west.
const HORIZONTAL_PLANE: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// `updateShape` of chorus plants and flowers.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let survives = can_survive(world.as_dyn(), state, update.pos);
    match family(state) {
        Family::ChorusPlant => {
            if survives {
                with_bool(
                    state,
                    dir_name(update.direction),
                    plant_connects(update.neighbor_state, update.direction),
                )
            } else {
                schedule_break(world, state, update.pos);
                state
            }
        }
        Family::ChorusFlower => {
            if update.direction != Direction::Up && !survives {
                schedule_break(world, state, update.pos);
            }
            state
        }
        _ => state,
    }
}

/// `scheduleTick(pos, block, 1)`: the tick that breaks a plant or flower that cannot survive.
fn schedule_break(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    schedule_tick(
        world,
        TickKind::Block,
        pos,
        block_id(state),
        1,
        TickPriority::Normal,
    );
}
