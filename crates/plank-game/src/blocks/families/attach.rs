//! Attachment families: blocks that hang on a wall, stand on a floor or hang from a ceiling
//! and pop off when their support goes — torches, signs, hanging signs, banners, skulls,
//! coral fans, ladders, buttons/levers/grindstones, lanterns, hanging roots and spore
//! blossoms.
//!
//! Standing and wall variants are two blocks with one item (`StandingAndWallBlockItem`):
//! [`wall_variant`] names the wall block of a standing one and the attachment direction the
//! item uses to choose between them.

use plank_data::physics::SupportType;
use plank_types::BlockPos;

use super::state::{
    self, axis, clockwise, counter_clockwise, get, get_dir, get_int, in_tag, is_horizontal,
    is_solid, name, rotation_segment, segment_direction, sturdy, sturdy_as, supports_center,
    to_y_rot, with, with_bool, with_dir, with_int,
};
use super::{Family, family};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::{PlaceContext, horizontal_of};
use crate::world::{BlockWorld, Direction, relative};

/// The wall block of a standing block and the item's attachment direction (`DOWN` for
/// torches, signs, banners, skulls and coral fans; `UP` for hanging signs, whose "standing"
/// block is the ceiling one).
pub fn wall_variant(standing: u16) -> Option<(u16, Direction)> {
    let block = name(standing);
    let (wall, attachment) = match family(standing) {
        Family::CeilingHangingSign => (
            format!("{}_wall_hanging_sign", block.strip_suffix("_hanging_sign")?),
            Direction::Up,
        ),
        Family::Torch | Family::StandingSign | Family::StandingBanner | Family::StandingSkull => {
            (insert_wall(block)?, Direction::Down)
        }
        Family::CoralPlant if block.ends_with("_fan") => (insert_wall(block)?, Direction::Down),
        _ => return None,
    };
    Some((state::default_of(&wall)?, attachment))
}

/// `minecraft:oak_sign` → `minecraft:oak_wall_sign`; `minecraft:torch` → `minecraft:wall_torch`.
fn insert_wall(block: &str) -> Option<String> {
    let path = block.strip_prefix("minecraft:")?;
    Some(match path.rsplit_once('_') {
        Some((prefix, last)) => format!("minecraft:{prefix}_wall_{last}"),
        None => format!("minecraft:wall_{path}"),
    })
}

/// `waterlogged` of coral: water with a full amount (source or falling).
fn coral_water(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let here = plank_data::physics::state(world.state(pos));
    let full_water = here.is_some_and(|p| p.fluid.is_water() && p.fluid_amount == 8);
    with_bool(state, "waterlogged", full_water)
}

/// The first horizontal look direction for which `facing = direction.opposite()` survives.
fn first_surviving_wall(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    let directions = context.nearest_looking_directions();
    horizontal_of(&directions)
        .map(|direction| with_dir(state, "facing", direction.opposite()))
        .find(|candidate| can_survive(world, *candidate, pos))
}

/// `getStateForPlacement` of the attachment families.
#[allow(clippy::too_many_lines)]
pub fn state_for_placement(
    world: &dyn BlockWorld,
    fresh: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    match family(fresh) {
        Family::WallTorch | Family::WallSign | Family::WallBanner => {
            first_surviving_wall(world, fresh, context)
        }
        Family::CoralWallFan => {
            first_surviving_wall(world, coral_water(world, fresh, pos), context)
        }
        Family::CoralPlant => Some(coral_water(world, fresh, pos)),
        Family::Ladder => {
            if !context.replacing_clicked_on_block() {
                let face = context.clicked_face();
                let clicked = world.state(relative(pos, face.opposite()));
                if super::state::same_block(clicked, fresh)
                    && get_dir(clicked, "facing") == Some(face)
                {
                    return None;
                }
            }
            first_surviving_wall(world, fresh, context)
        }
        Family::StandingSign | Family::StandingBanner => Some(with_int(
            fresh,
            "rotation",
            rotation_segment(context.rotation() + 180.0),
        )),
        Family::StandingSkull => Some(with_int(
            fresh,
            "rotation",
            rotation_segment(context.rotation()),
        )),
        Family::WallSkull => {
            let directions = context.nearest_looking_directions();
            horizontal_of(&directions)
                .find(|direction| {
                    let behind = world.state(relative(pos, *direction));
                    !super::can_be_replaced(world, behind, context)
                })
                .map(|direction| with_dir(fresh, "facing", direction.opposite()))
        }
        Family::CeilingHangingSign => Some(ceiling_hanging_sign(world, fresh, context)),
        Family::WallHangingSign => {
            let face_axis = axis(context.clicked_face());
            let directions = context.nearest_looking_directions();
            horizontal_of(&directions)
                .filter(|direction| axis(*direction) != face_axis)
                .map(|direction| with_dir(fresh, "facing", direction.opposite()))
                .find(|candidate| can_survive(world, *candidate, pos))
        }
        Family::FaceAttached { .. } => {
            context
                .nearest_looking_directions()
                .into_iter()
                .find_map(|direction| {
                    let candidate = if axis(direction) == state::Axis::Y {
                        let face = if direction == Direction::Up {
                            "ceiling"
                        } else {
                            "floor"
                        };
                        with_dir(
                            with(fresh, "face", face),
                            "facing",
                            context.horizontal_direction(),
                        )
                    } else {
                        with_dir(with(fresh, "face", "wall"), "facing", direction.opposite())
                    };
                    can_survive(world, candidate, pos).then_some(candidate)
                })
        }
        Family::Lantern => context
            .nearest_looking_directions()
            .into_iter()
            .filter(|direction| axis(*direction) == state::Axis::Y)
            .map(|direction| with_bool(fresh, "hanging", direction == Direction::Up))
            .find(|candidate| can_survive(world, *candidate, pos)),
        // Torches, hanging roots, spore blossoms: the default state (with its water).
        _ => Some(fresh),
    }
}

/// `CeilingHangingSignBlock.getStateForPlacement`: attached (hanging from one chain) when the
/// block above has no full bottom face or the shift key is held; chained under another
/// hanging sign that lies along the player's axis.
fn ceiling_hanging_sign(world: &dyn BlockWorld, fresh: u16, context: &PlaceContext<'_>) -> u16 {
    let pos = context.clicked_pos();
    let above = world.state(relative(pos, Direction::Up));
    let direction = context.horizontal_direction();
    let full_bottom = crate::blocks::support::is_face_full(
        crate::blocks::support::collision_shape(above),
        Direction::Down,
    );
    let mut attached = !full_bottom || context.is_secondary_use_active();
    if in_tag(above, "minecraft:all_hanging_signs") && !context.is_secondary_use_active() {
        if let Some(above_facing) = get_dir(above, "facing") {
            if axis(above_facing) == axis(direction) {
                attached = false;
            }
        } else if let Some(rotation) = get_int(above, "rotation")
            && let Some(above_direction) = segment_direction(rotation)
            && axis(above_direction) == axis(direction)
        {
            attached = false;
        }
    }
    let rotation = if attached {
        rotation_segment(context.rotation() + 180.0)
    } else {
        rotation_segment(to_y_rot(direction.opposite()))
    };
    with_int(with_bool(fresh, "attached", attached), "rotation", rotation)
}

/// `FaceAttachedHorizontalDirectionalBlock.getConnectedDirection`.
fn face_connected(state: u16) -> Option<Direction> {
    match get(state, "face")? {
        "ceiling" => Some(Direction::Down),
        "floor" => Some(Direction::Up),
        _ => get_dir(state, "facing"),
    }
}

/// `LanternBlock.getConnectedDirection`.
fn lantern_connected(state: u16) -> Direction {
    if state::get_bool(state, "hanging") {
        Direction::Down
    } else {
        Direction::Up
    }
}

/// `WallHangingSignBlock.canAttachTo`.
fn hanging_sign_attaches(sign: u16, attach: u16, direction: Direction) -> bool {
    if in_tag(attach, "minecraft:wall_hanging_signs") {
        get_dir(attach, "facing").map(axis) == get_dir(sign, "facing").map(axis)
    } else {
        sturdy(attach, direction)
    }
}

/// `canSurvive` of the attachment families.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let below = relative(pos, Direction::Down);
    let above = relative(pos, Direction::Up);
    let facing = get_dir(state, "facing");
    let behind = facing.map(|f| relative(pos, f.opposite()));
    match family(state) {
        Family::Torch => supports_center(world, below, Direction::Up),
        Family::WallTorch | Family::Ladder | Family::CoralWallFan => match (facing, behind) {
            (Some(facing), Some(behind)) => state::sturdy_at(world, behind, facing),
            _ => false,
        },
        Family::StandingSign | Family::StandingBanner => is_solid(world.state(below)),
        Family::WallSign | Family::WallBanner => {
            behind.is_some_and(|behind| is_solid(world.state(behind)))
        }
        Family::CeilingHangingSign => {
            sturdy_as(world.state(above), Direction::Down, SupportType::Center)
        }
        Family::WallHangingSign => {
            let Some(facing) = facing else {
                return false;
            };
            let cw = clockwise(facing);
            let ccw = counter_clockwise(facing);
            hanging_sign_attaches(state, world.state(relative(pos, cw)), ccw)
                || hanging_sign_attaches(state, world.state(relative(pos, ccw)), cw)
        }
        Family::CoralPlant => state::sturdy_at(world, below, Direction::Up),
        Family::FaceAttached { needs_support } => {
            if !needs_support {
                return true;
            }
            let Some(connected) = face_connected(state) else {
                return false;
            };
            let toward = connected.opposite();
            state::sturdy_at(world, relative(pos, toward), toward.opposite())
        }
        Family::Lantern => {
            let toward = lantern_connected(state).opposite();
            supports_center(world, relative(pos, toward), toward.opposite())
        }
        Family::Hanging { center: true } => {
            supports_center(world, above, Direction::Down) && !state::is_water(world.state(pos))
        }
        Family::Hanging { center: false } => state::sturdy_at(world, above, Direction::Down),
        _ => true,
    }
}

/// `updateShape` of the attachment families: the block is removed when the support on its
/// attachment side cannot hold it any more.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let direction = update.direction;
    let facing = get_dir(state, "facing");
    let support_side = match family(state) {
        Family::Torch | Family::StandingSign | Family::StandingBanner | Family::CoralPlant => {
            direction == Direction::Down
        }
        Family::WallTorch
        | Family::WallSign
        | Family::WallBanner
        | Family::CoralWallFan
        | Family::Ladder => facing.map(Direction::opposite) == Some(direction),
        Family::CeilingHangingSign | Family::Hanging { .. } => direction == Direction::Up,
        // `WallHangingSignBlock.updateShape` consults `canSurvive`, which the class does
        // not override (always true): the attachment rule is a placement check only, so a
        // sign whose support goes stays.
        Family::WallHangingSign => false,
        Family::FaceAttached { .. } => {
            face_connected(state).map(Direction::opposite) == Some(direction)
        }
        Family::Lantern => lantern_connected(state).opposite() == direction,
        _ => false,
    };
    if support_side && !can_survive(world.as_dyn(), state, update.pos) {
        0
    } else {
        state
    }
}

/// The yaw a sign's front faces (`SignBlock.getYRotationDegrees`).
pub fn sign_y_rotation(state: u16) -> f32 {
    match get_dir(state, "facing") {
        Some(facing) => to_y_rot(facing),
        None => state::segment_degrees(get_int(state, "rotation").unwrap_or(0)),
    }
}
