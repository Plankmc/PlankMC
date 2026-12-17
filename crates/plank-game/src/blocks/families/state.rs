//! Block state and direction helpers for the families: reading and changing one property of
//! a state without allocating, tags, and vanilla's `Direction` arithmetic.

use plank_data::blocks::{BLOCKS, Block, block_index};
use plank_data::physics::{self, SupportType};
use plank_data::shapes::Face;
use plank_types::BlockPos;

use crate::world::{BlockWorld, Direction, relative};

/// The block of `state` (`None` for unknown ids).
pub fn block(state: u16) -> Option<&'static Block> {
    block_index(state).map(|index| &BLOCKS[index])
}

/// The identifier of the block of `state` (`""` for unknown ids).
pub fn name(state: u16) -> &'static str {
    block(state).map_or("", |b| b.name)
}

/// Whether `a` and `b` are states of the same block (`state.is(block)`).
pub fn same_block(a: u16, b: u16) -> bool {
    block_index(a).is_some() && block_index(a) == block_index(b)
}

/// Position of property `name` in `block` and the stride of its value index in state ids.
/// A property the running version does not have is no property here (26.3 lacks 26.4's).
fn locate(block: &Block, name: &str) -> Option<(usize, usize)> {
    let (position, _) = plank_data::blocks::property_index_in_version(block, name)?;
    let stride = block.properties[position + 1..]
        .iter()
        .map(|p| p.values.len())
        .product();
    Some((position, stride))
}

/// The value of property `name` in `state` (`state.getValue`).
pub fn get(state: u16, name: &str) -> Option<&'static str> {
    let block = block(state)?;
    let (position, stride) = locate(block, name)?;
    let property = &block.properties[position];
    let index = usize::from(state - block.first_state) / stride % property.values.len();
    Some(property.values[index])
}

/// Whether the block of `state` has property `name` (`hasProperty`).
pub fn has(state: u16, name: &str) -> bool {
    block(state).is_some_and(|b| b.properties.iter().any(|p| p.name == name))
}

/// `state` with property `name` set to `value` (`setValue`); `state` unchanged when the block
/// has no such property or value.
#[must_use]
pub fn with(state: u16, name: &str, value: &str) -> u16 {
    let Some(block) = block(state) else {
        return state;
    };
    let Some((position, stride)) = locate(block, name) else {
        return state;
    };
    let property = &block.properties[position];
    let Some(new) = property.values.iter().position(|v| *v == value) else {
        return state;
    };
    let offset = usize::from(state - block.first_state);
    let old = offset / stride % property.values.len();
    let shifted = offset - old * stride + new * stride;
    u16::try_from(usize::from(block.first_state) + shifted).unwrap_or(state)
}

/// `state` with a boolean property set.
#[must_use]
pub fn with_bool(state: u16, name: &str, value: bool) -> u16 {
    with(state, name, if value { "true" } else { "false" })
}

/// A boolean property (`false` when absent).
pub fn get_bool(state: u16, name: &str) -> bool {
    get(state, name) == Some("true")
}

/// An integer property.
pub fn get_int(state: u16, name: &str) -> Option<i32> {
    get(state, name)?.parse().ok()
}

/// `state` with an integer property set.
#[must_use]
pub fn with_int(state: u16, name: &str, value: i32) -> u16 {
    with(state, name, &value.to_string())
}

/// A direction property (`facing`).
pub fn get_dir(state: u16, name: &str) -> Option<Direction> {
    get(state, name).and_then(dir_from_name)
}

/// `state` with a direction property set.
#[must_use]
pub fn with_dir(state: u16, name: &str, value: Direction) -> u16 {
    with(state, name, dir_name(value))
}

/// The default state of block `name` (`minecraft:` prefixed).
pub fn default_of(name: &str) -> Option<u16> {
    plank_data::blocks::default_state(name)
}

/// The default state of the block of `state`.
pub fn default_state(state: u16) -> u16 {
    block(state).map_or(state, |b| b.default_state)
}

/// Whether `state` is in block tag `tag` (full identifier).
pub fn in_tag(state: u16, tag: &str) -> bool {
    let Some(index) = block_index(state).and_then(|i| u32::try_from(i).ok()) else {
        return false;
    };
    plank_data::tags::registry_tag("minecraft:block", tag).is_some_and(|t| t.contains(index))
}

/// [`in_tag`] for a tag name fixed at compile time (cached by address: the hot checks of the
/// entity physics).
pub fn in_static_tag(state: u16, tag: &'static str) -> bool {
    let Some(index) = block_index(state).and_then(|i| u32::try_from(i).ok()) else {
        return false;
    };
    plank_data::tags::static_tag("minecraft:block", tag).is_some_and(|t| t.contains(index))
}

/// Whether the state is air (`isAir`).
pub fn is_air(state: u16) -> bool {
    plank_data::blocks::is_air(state)
}

/// `BlockState.canBeReplaced()`: the block's `replaceable` property.
pub fn replaceable(state: u16) -> bool {
    physics::block_of_state(state).is_some_and(|b| b.replaceable)
}

/// The fluid at a state is a water source (`getFluidState().getType() == Fluids.WATER`).
pub fn is_water_source(state: u16) -> bool {
    physics::state(state).is_some_and(|p| p.fluid.is_water() && p.fluid_source)
}

/// The fluid at a state is water, source or flowing (`getFluidState().is(FluidTags.WATER)`).
pub fn is_water(state: u16) -> bool {
    physics::state(state).is_some_and(|p| p.fluid.is_water())
}

/// The fluid state is empty.
pub fn fluid_empty(state: u16) -> bool {
    physics::state(state).is_none_or(|p| p.fluid.is_empty())
}

/// The fluid at a state is a source (`FluidState.isSource`).
pub fn fluid_source(state: u16) -> bool {
    physics::state(state).is_some_and(|p| p.fluid_source)
}

/// `isFaceSturdy(face)` with the full support type (the default).
pub fn sturdy(state: u16, face: Face) -> bool {
    physics::state(state).is_some_and(|p| p.is_face_sturdy(face, SupportType::Full))
}

/// `isFaceSturdy(face, type)`.
pub fn sturdy_as(state: u16, face: Face, support: SupportType) -> bool {
    physics::state(state).is_some_and(|p| p.is_face_sturdy(face, support))
}

/// `isFaceSturdy` of the block at `pos`.
pub fn sturdy_at(world: &dyn BlockWorld, pos: BlockPos, face: Face) -> bool {
    sturdy(world.state(pos), face)
}

/// `Block.canSupportCenter(level, pos, face)`.
pub fn supports_center(world: &dyn BlockWorld, pos: BlockPos, face: Face) -> bool {
    sturdy_as(world.state(pos), face, SupportType::Center)
}

/// The legacy `BlockState.isSolid()`, as the data probe read it (`false` for unknown states).
///
/// Vanilla's rule: a block that forces the answer gets it (`forceSolidOn`: signs, pressure
/// plates, cakes and others; `forceSolidOff`: ladders, snow layers, end rods, chorus plants,
/// azaleas and big dripleaves); a block with a dynamic shape is not solid; otherwise a collision
/// shape whose bounds average at least 0.7292 blocks per axis or reach a full block in height is.
pub fn is_solid(state: u16) -> bool {
    physics::state(state).is_some_and(|p| p.solid)
}

/// The block next to `pos`.
pub fn at(world: &dyn BlockWorld, pos: BlockPos, direction: Direction) -> u16 {
    world.state(relative(pos, direction))
}

/// The four horizontal directions in vanilla's 2D order (south, west, north, east).
pub const HORIZONTAL: [Direction; 4] = [
    Direction::South,
    Direction::West,
    Direction::North,
    Direction::East,
];

/// A direction's property value name.
pub const fn dir_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Down => "down",
        Direction::Up => "up",
        Direction::North => "north",
        Direction::South => "south",
        Direction::West => "west",
        Direction::East => "east",
    }
}

/// The direction named `name`.
pub fn dir_from_name(name: &str) -> Option<Direction> {
    Some(match name {
        "down" => Direction::Down,
        "up" => Direction::Up,
        "north" => Direction::North,
        "south" => Direction::South,
        "west" => Direction::West,
        "east" => Direction::East,
        _ => return None,
    })
}

/// A direction's axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    /// West–east.
    X,
    /// Down–up.
    Y,
    /// North–south.
    Z,
}

impl Axis {
    /// The `axis` property value.
    pub const fn name(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Y => "y",
            Self::Z => "z",
        }
    }
}

/// `Direction.getAxis`.
pub const fn axis(direction: Direction) -> Axis {
    match direction {
        Direction::Down | Direction::Up => Axis::Y,
        Direction::North | Direction::South => Axis::Z,
        Direction::West | Direction::East => Axis::X,
    }
}

/// Whether the direction is horizontal.
pub const fn is_horizontal(direction: Direction) -> bool {
    !matches!(direction, Direction::Down | Direction::Up)
}

/// `getClockWise` (around Y; vertical directions are returned unchanged).
pub const fn clockwise(direction: Direction) -> Direction {
    match direction {
        Direction::North => Direction::East,
        Direction::East => Direction::South,
        Direction::South => Direction::West,
        Direction::West => Direction::North,
        other => other,
    }
}

/// `getCounterClockWise` (around Y).
pub const fn counter_clockwise(direction: Direction) -> Direction {
    match direction {
        Direction::North => Direction::West,
        Direction::West => Direction::South,
        Direction::South => Direction::East,
        Direction::East => Direction::North,
        other => other,
    }
}

/// `getStepX`, `getStepY`, `getStepZ`.
pub const fn step(direction: Direction) -> [i32; 3] {
    match direction {
        Direction::Down => [0, -1, 0],
        Direction::Up => [0, 1, 0],
        Direction::North => [0, 0, -1],
        Direction::South => [0, 0, 1],
        Direction::West => [-1, 0, 0],
        Direction::East => [1, 0, 0],
    }
}

/// `Direction.toYRot`: south 0, west 90, north 180, east 270.
pub const fn to_y_rot(direction: Direction) -> f32 {
    match direction {
        Direction::West => 90.0,
        Direction::North => 180.0,
        Direction::East => 270.0,
        _ => 0.0,
    }
}

/// `Direction.fromYRot`: the horizontal direction of a yaw.
pub fn from_y_rot(yaw: f64) -> Direction {
    // `Mth.floor(yRot / 90.0 + 0.5) & 3` indexes the 2D order.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let index = ((yaw / 90.0 + 0.5).floor() as i64 & 3) as usize;
    HORIZONTAL[index]
}

/// `RotationSegment.convertToSegment(yaw)`: the 16-step rotation of a yaw.
pub fn rotation_segment(yaw: f32) -> i32 {
    // `Mth.floor(yaw / 22.5 + 0.5) & 15`.
    #[allow(clippy::cast_possible_truncation)]
    let segment = (f64::from(yaw / 22.5) + 0.5).floor() as i64 & 15;
    i32::try_from(segment).unwrap_or(0)
}

/// `RotationSegment.convertToDirection`: the horizontal direction of a 16-step rotation, if it
/// is one of the four exact ones.
pub const fn segment_direction(segment: i32) -> Option<Direction> {
    match segment {
        0 => Some(Direction::South),
        4 => Some(Direction::West),
        8 => Some(Direction::North),
        12 => Some(Direction::East),
        _ => None,
    }
}

/// `RotationSegment.convertToDegrees`.
#[allow(clippy::cast_precision_loss)]
pub fn segment_degrees(segment: i32) -> f32 {
    segment as f32 * 22.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_round_trips() {
        let stairs = default_of("minecraft:oak_stairs").unwrap();
        assert_eq!(get(stairs, "facing"), Some("north"));
        let east = with(stairs, "facing", "east");
        assert_eq!(get(east, "facing"), Some("east"));
        assert_eq!(get(east, "half"), get(stairs, "half"));
        let top = with(east, "half", "top");
        assert_eq!(
            plank_data::blocks::property_of(top, "half"),
            Some("top"),
            "agrees with the data crate"
        );
        assert_eq!(with(stairs, "nope", "x"), stairs);
        assert_eq!(with(stairs, "facing", "up"), stairs);
        assert!(has(stairs, "waterlogged"));
        assert!(!get_bool(stairs, "waterlogged"));
        assert!(get_bool(
            with_bool(stairs, "waterlogged", true),
            "waterlogged"
        ));
    }

    /// A measurement, not a check of a rule (run with `--run-ignored --no-capture`):
    /// [`locate`], the one scan every `get`/`with` makes, costs what the two-scan shape of
    /// the version rule before K3 cost on the same states.
    #[test]
    #[ignore = "measurement: run with --run-ignored --no-capture"]
    fn state_access_is_one_scan() {
        use std::hint::black_box;
        use std::time::Instant;

        use plank_data::blocks::BLOCKS;

        let blocks: Vec<(&plank_data::blocks::Block, Vec<u16>)> = BLOCKS
            .iter()
            .map(|b| {
                let count = u16::try_from(b.state_count()).unwrap_or(1);
                (b, (b.first_state..b.first_state + count).collect())
            })
            .collect();
        let names = [
            "facing",
            "half",
            "waterlogged",
            "type",
            "axis",
            "age",
            "distance",
        ];
        let rounds = 100_u32;
        let start = Instant::now();
        for _ in 0..rounds {
            for (block, states) in &blocks {
                for &state in states {
                    for name in names {
                        black_box(locate(block, name).map(|(position, stride)| {
                            let property = &block.properties[position];
                            let index = usize::from(state - block.first_state) / stride
                                % property.values.len();
                            property.values[index]
                        }));
                    }
                }
            }
        }
        let one_scan = start.elapsed();
        // The version rule first found the property by name, then searched the table again
        // for its position.
        let two_scans = |block: &plank_data::blocks::Block, name: &str| -> Option<(usize, usize)> {
            let property = plank_data::blocks::property_in_version(block, name)?;
            let position = block
                .properties
                .iter()
                .position(|p| p.name == property.name)?;
            let stride = block.properties[position + 1..]
                .iter()
                .map(|p| p.values.len())
                .product();
            Some((position, stride))
        };
        let start = Instant::now();
        for _ in 0..rounds {
            for (block, states) in &blocks {
                for &state in states {
                    for name in names {
                        black_box(two_scans(block, name).map(|(position, stride)| {
                            let property = &block.properties[position];
                            let index = usize::from(state - block.first_state) / stride
                                % property.values.len();
                            property.values[index]
                        }));
                    }
                }
            }
        }
        let double = start.elapsed();
        // Measured: one scan 2.021 s against 2.045 s for the double scan, so the same cost
        // (the bound is loose for a shared host; the message prints both).
        assert!(
            one_scan <= double * 2,
            "one scan {one_scan:?} against the old double scan {double:?} ({rounds} rounds)"
        );
    }

    #[test]
    fn solid_matches_vanilla_edge_cases() {
        let solid = |name: &str| is_solid(default_of(name).unwrap());
        let solid_with = |name: &str, property: &str, value: &str| {
            is_solid(with(default_of(name).unwrap(), property, value))
        };
        // Too flat: a carpet's box averages below 0.7292 per axis.
        assert!(!solid("minecraft:white_carpet"));
        assert!(!solid("minecraft:moss_carpet"));
        // Forced on: no collision at all, still solid.
        assert!(solid("minecraft:oak_sign"));
        assert!(solid("minecraft:oak_wall_sign"));
        assert!(solid("minecraft:oak_hanging_sign"));
        assert!(solid("minecraft:stone_pressure_plate"));
        assert!(solid("minecraft:light_weighted_pressure_plate"));
        assert!(solid_with("minecraft:oak_fence_gate", "open", "true"));
        // Forced off despite a full-height or large box.
        assert!(!solid("minecraft:ladder"));
        assert!(!solid("minecraft:end_rod"));
        assert!(!solid_with("minecraft:snow", "layers", "8"));
        assert!(!solid("minecraft:chorus_plant"));
        // Scaffolding has a dynamic shape: no shape cache, not solid.
        assert!(!solid("minecraft:scaffolding"));
        // Full cubes count whether or not they occlude.
        assert!(solid("minecraft:glass"));
        assert!(solid("minecraft:oak_leaves"));
        // Slabs: half a block is large enough.
        assert!(solid_with("minecraft:oak_slab", "type", "bottom"));
        assert!(solid_with("minecraft:oak_slab", "type", "top"));
        assert!(solid_with("minecraft:oak_slab", "type", "double"));
        assert!(!solid("minecraft:air"));
        assert!(!is_solid(u16::MAX));
    }

    #[test]
    fn rotations() {
        assert_eq!(rotation_segment(0.0), 0);
        assert_eq!(rotation_segment(180.0), 8);
        assert_eq!(rotation_segment(-90.0), 12);
        assert_eq!(rotation_segment(11.2), 0);
        assert_eq!(rotation_segment(11.3), 1);
        assert_eq!(from_y_rot(0.0), Direction::South);
        assert_eq!(from_y_rot(90.0), Direction::West);
        assert_eq!(from_y_rot(-90.0), Direction::East);
        assert_eq!(from_y_rot(180.0), Direction::North);
        assert_eq!(clockwise(Direction::North), Direction::East);
        assert_eq!(counter_clockwise(Direction::North), Direction::West);
    }
}
