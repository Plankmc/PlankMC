//! Sugar cane, cactus and cactus flowers (tier 2): survival only (their growth is
//! [`crate::growth::stalks`]').
//!
//! Sugar cane stands on sugar cane, or on a `#supports_sugar_cane` block with water (any water
//! fluid, `#supports_sugar_cane_adjacently`) or a `#supports_sugar_cane_adjacently` block
//! beside that block. Cactus stands on cactus or `#supports_cactus`, with nothing solid and no
//! lava beside it and no liquid block above. Both are broken by a scheduled tick when they can
//! no longer survive ([`super::ticked::stalk`], M9 D14); placement checks survival like
//! vanilla. A cactus flower needs a centre-sturdy top below (or
//! `#support_override_cactus_flower`) and goes at once without it.

use plank_data::physics::SupportType;
use plank_types::BlockPos;

use super::state::{in_static_tag, is_solid, same_block, sturdy_as};
use super::{Family, family};
use crate::blocks::shape_update::ShapeUpdate;
use crate::world::ticks::{TickKind, TickPriority, schedule_tick};
use crate::world::{BlockWorld, Direction, block_id, relative};

/// `Direction.Plane.HORIZONTAL` iteration order: north, east, south, west.
const SIDES: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

fn fluid_is_water(state: u16) -> bool {
    plank_data::physics::state(state).is_some_and(|p| p.fluid.is_water())
}

fn fluid_is_lava(state: u16) -> bool {
    plank_data::physics::state(state).is_some_and(|p| p.fluid.is_lava())
}

/// `BlockState.liquid()`: a water or lava block (not a waterlogged one).
fn is_liquid_block(state: u16) -> bool {
    plank_data::physics::block_of_state(state).is_some_and(|b| b.class == "LiquidBlock")
}

/// `canSurvive` of sugar cane, cactus and cactus flowers.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let below_pos = relative(pos, Direction::Down);
    let below = world.state(below_pos);
    match family(state) {
        Family::SugarCane => {
            if same_block(below, state) {
                return true;
            }
            in_static_tag(below, "minecraft:supports_sugar_cane")
                && SIDES.iter().any(|side| {
                    let beside = world.state(relative(below_pos, *side));
                    fluid_is_water(beside)
                        || in_static_tag(beside, "minecraft:supports_sugar_cane_adjacently")
                })
        }
        Family::Cactus => {
            for side in SIDES {
                let beside = world.state(relative(pos, side));
                if is_solid(beside) || fluid_is_lava(beside) {
                    return false;
                }
            }
            (same_block(below, state) || in_static_tag(below, "minecraft:supports_cactus"))
                && !is_liquid_block(world.state(relative(pos, Direction::Up)))
        }
        Family::CactusFlower => {
            in_static_tag(below, "minecraft:support_override_cactus_flower")
                || sturdy_as(below, Direction::Up, SupportType::Center)
        }
        _ => true,
    }
}

/// `updateShape`: sugar cane and cactus schedule their breaking tick, a cactus flower goes.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    if can_survive(world.as_dyn(), state, update.pos) {
        return state;
    }
    if family(state) == Family::CactusFlower {
        return 0;
    }
    schedule_tick(
        world,
        TickKind::Block,
        update.pos,
        block_id(state),
        1,
        TickPriority::Normal,
    );
    state
}
