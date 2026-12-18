//! Orientation families: axis from the clicked face, facing rules, chests (pairing), hoppers,
//! rods, amethyst clusters, and falling blocks (sand, anvils, concrete powder), which schedule
//! their fall tick like vanilla ([`super::ticked::falling`], M10 D17).

use plank_types::BlockPos;

use super::state::{
    self, Axis, axis, clockwise, counter_clockwise, get, get_dir, is_horizontal, name, same_block,
    with, with_dir,
};
use super::{FacingRule, Family, family};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::ticks::{TickKind, TickPriority, schedule_tick};
use crate::world::{BlockWorld, Direction, block_id, relative};

/// `getStateForPlacement` of the orientation families (`fresh` is the default state with
/// its water).
pub fn state_for_placement(
    world: &dyn BlockWorld,
    fresh: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let face = context.clicked_face();
    Some(match family(fresh) {
        Family::Axis => with(fresh, "axis", axis(face).name()),
        Family::Facing(rule) => {
            let facing = match rule {
                FacingRule::HorizontalOpposite => context.horizontal_direction().opposite(),
                FacingRule::Horizontal => context.horizontal_direction(),
                FacingRule::LookOpposite => context.nearest_looking_direction().opposite(),
                FacingRule::ClickedFace => face,
            };
            with_dir(fresh, "facing", facing)
        }
        Family::Anvil => with_dir(fresh, "facing", clockwise(context.horizontal_direction())),
        Family::Hopper => {
            let facing = face.opposite();
            let facing = if axis(facing) == Axis::Y {
                Direction::Down
            } else {
                facing
            };
            state::with_bool(with_dir(fresh, "facing", facing), "enabled", true)
        }
        Family::Rod => {
            let behind = world.state(relative(context.clicked_pos(), face.opposite()));
            let facing = if same_block(behind, fresh) && get_dir(behind, "facing") == Some(face) {
                face.opposite()
            } else {
                face
            };
            with_dir(fresh, "facing", facing)
        }
        Family::AmethystCluster => with_dir(fresh, "facing", face),
        Family::Chest => chest_placement(world, fresh, context),
        Family::ConcretePowder => {
            let pos = context.clicked_pos();
            if should_solidify(world, pos, world.state(pos)) {
                concrete_of(fresh).unwrap_or(fresh)
            } else {
                fresh
            }
        }
        _ => fresh,
    })
}

/// `ChestBlock.getStateForPlacement`: facing away from the player; with the shift key held
/// and a side clicked, pairs with the clicked chest; otherwise pairs with a single chest of the
/// same facing on either side.
fn chest_placement(world: &dyn BlockWorld, fresh: u16, context: &PlaceContext<'_>) -> u16 {
    let pos = context.clicked_pos();
    let mut kind = "single";
    let mut facing = context.horizontal_direction().opposite();
    let secondary = context.is_secondary_use_active();
    let clicked_face = context.clicked_face();
    // `candidatePartnerFacing`: a plain chest pairs only with its own block; a copper
    // chest pairs with any copper chest (`CopperChestBlock.chestCanConnectTo`).
    let copper = super::tier2_tools::is_copper_chest(fresh);
    let partner = |direction: Direction| {
        let neighbour = world.state(relative(pos, direction));
        let connects = if copper {
            super::tier2_tools::is_copper_chest(neighbour)
        } else {
            same_block(neighbour, fresh)
        };
        (connects && get(neighbour, "type") == Some("single"))
            .then(|| get_dir(neighbour, "facing"))
            .flatten()
    };
    if is_horizontal(clicked_face)
        && secondary
        && let Some(neighbour_facing) = partner(clicked_face.opposite())
        && axis(neighbour_facing) != axis(clicked_face)
    {
        facing = neighbour_facing;
        kind = if counter_clockwise(neighbour_facing) == clicked_face.opposite() {
            "right"
        } else {
            "left"
        };
    }
    if kind == "single" && !secondary {
        if partner(clockwise(facing)) == Some(facing) {
            kind = "left";
        } else if partner(counter_clockwise(facing)) == Some(facing) {
            kind = "right";
        }
    }
    let state = with(with_dir(fresh, "facing", facing), "type", kind);
    if copper {
        // `CopperChestBlock.getStateForPlacement`: the placed half takes the pair's
        // least-oxidized stage.
        super::tier2_tools::least_oxidized_placement(world, state, pos)
    } else {
        state
    }
}

/// `ChestBlock.getConnectedDirection`.
pub fn chest_connected_direction(state: u16) -> Option<Direction> {
    let facing = get_dir(state, "facing")?;
    Some(if get(state, "type") == Some("left") {
        clockwise(facing)
    } else {
        counter_clockwise(facing)
    })
}

/// `canSurvive` of amethyst clusters: the block behind is sturdy on the facing side.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let Some(facing) = get_dir(state, "facing") else {
        return true;
    };
    let behind = relative(pos, facing.opposite());
    state::sturdy_at(world, behind, facing)
}

/// `updateShape` of chests, amethyst clusters and falling blocks.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    match family(state) {
        Family::Chest => chest_update(update),
        Family::AmethystCluster => {
            let facing = get_dir(state, "facing");
            if facing.map(Direction::opposite) == Some(update.direction)
                && !can_survive(world.as_dyn(), state, update.pos)
            {
                0
            } else {
                state
            }
        }
        Family::ConcretePowder => {
            if touches_liquid(world.as_dyn(), update.pos) {
                concrete_of(state).unwrap_or(state)
            } else {
                schedule_fall(world, state, update.pos);
                state
            }
        }
        Family::Falling | Family::Anvil => {
            schedule_fall(world, state, update.pos);
            state
        }
        _ => state,
    }
}

fn chest_update(update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let neighbour = update.neighbor_state;
    if same_block(neighbour, state) && is_horizontal(update.direction) {
        let neighbour_type = get(neighbour, "type").unwrap_or("single");
        if get(state, "type") == Some("single")
            && neighbour_type != "single"
            && get(state, "facing") == get(neighbour, "facing")
            && chest_connected_direction(neighbour) == Some(update.direction.opposite())
        {
            let opposite = if neighbour_type == "left" {
                "right"
            } else {
                "left"
            };
            return with(state, "type", opposite);
        }
    } else if chest_connected_direction(state) == Some(update.direction)
        && get(state, "type") != Some("single")
    {
        return with(state, "type", "single");
    }
    state
}

/// `scheduleTick(pos, block, getDelayAfterPlace())` of a falling block (2; 5 for the dragon
/// egg, [`crate::blocks::falling::fall_delay`]).
pub fn schedule_fall(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let block = block_id(state);
    if block != u32::MAX {
        schedule_tick(
            world,
            TickKind::Block,
            pos,
            block,
            crate::blocks::falling::fall_delay(state),
            TickPriority::Normal,
        );
    }
}

/// The concrete block of a concrete powder.
fn concrete_of(powder: u16) -> Option<u16> {
    let concrete = name(powder).strip_suffix("_powder")?;
    state::default_of(concrete)
}

/// `ConcretePowderBlock.shouldSolidify`: the replaced block holds water, or water touches
/// the position.
fn should_solidify(world: &dyn BlockWorld, pos: BlockPos, replaced: u16) -> bool {
    state::is_water(replaced) || touches_liquid(world, pos)
}

/// `ConcretePowderBlock.touchesLiquid`: a neighbour holds water and does not seal the face
/// towards `pos` (the block below only counts when the position itself holds water).
fn touches_liquid(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let here = world.state(pos);
    Direction::ALL.iter().any(|&direction| {
        if direction == Direction::Down && !state::is_water(here) {
            return false;
        }
        let neighbour = world.state(relative(pos, direction));
        state::is_water(neighbour) && !state::sturdy(neighbour, direction.opposite())
    })
}
