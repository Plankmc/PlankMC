//! `BlockState.rotate(rotation)` and `BlockState.mirror(mirror)` for the properties structure
//! blocks carry: horizontal facings, pillar axes, the 16-step `rotation` of signs, banners
//! and skulls, the side properties (fences, walls, panes, vines, redstone wire, tripwire,
//! mushroom blocks, multiface blocks), rail shapes, stair shapes, door hinges and the
//! `orientation` of jigsaws and crafters.
//!
//! Vanilla dispatches on the block class; the property rules below match every class that
//! overrides `rotate` or `mirror` in 26.3, with the exceptions written out: fire and chorus
//! plants keep their sides (no override), anvils rotate but never mirror, and stairs facing
//! along x mirrored front to back keep an inner corner's side (vanilla swaps only the outer
//! shapes there). Blocks without these properties are unchanged.

use plank_game::world::Direction;

use super::types::{Mirror, Rotation, direction_name};
use crate::feature::predicate::direction;

/// The four horizontal side properties, in the order of [`super::types::HORIZONTAL`].
const SIDES: [(&str, Direction); 4] = [
    ("north", Direction::North),
    ("east", Direction::East),
    ("south", Direction::South),
    ("west", Direction::West),
];

/// `state.rotate(rotation)`.
pub fn rotate_state(state: u16, rotation: Rotation) -> u16 {
    if rotation == Rotation::None || is_fixed(state) {
        return state;
    }
    transform(
        state,
        |dir| rotation.rotate_direction(dir),
        |values| {
            if matches!(
                rotation,
                Rotation::Clockwise90 | Rotation::Counterclockwise90
            ) && let Some(axis) = values.get("axis")
            {
                match axis {
                    "x" => values.set("axis", "z"),
                    "z" => values.set("axis", "x"),
                    _ => {}
                }
            }
            if let Some(index) = values.get("rotation").and_then(|v| v.parse::<i32>().ok()) {
                values.set_owned("rotation", rotation.rotate_index(index, 16).to_string());
            }
        },
    )
}

/// `state.mirror(mirror)`.
pub fn mirror_state(state: u16, mirror: Mirror) -> u16 {
    if mirror == Mirror::None || is_fixed(state) || is_anvil(state) {
        return state;
    }
    let facing_flipped = crate::feature::provider::property(state, "facing")
        .and_then(direction)
        .is_some_and(|facing| mirror.mirror_direction(facing) != facing);
    transform(
        state,
        |dir| mirror.mirror_direction(dir),
        |values| {
            if let Some(index) = values.get("rotation").and_then(|v| v.parse::<i32>().ok()) {
                values.set_owned("rotation", mirror.mirror_index(index, 16).to_string());
            }
            // Stairs facing along the mirror axis turn round and swap their corner side; front
            // to back, vanilla keeps the side of inner corners.
            let inner_kept = mirror == Mirror::FrontBack;
            if facing_flipped && let Some(shape) = values.get("shape") {
                let swapped = match shape {
                    "inner_left" if !inner_kept => Some("inner_right"),
                    "inner_right" if !inner_kept => Some("inner_left"),
                    "outer_left" => Some("outer_right"),
                    "outer_right" => Some("outer_left"),
                    _ => None,
                };
                if let Some(swapped) = swapped {
                    values.set("shape", swapped);
                }
            }
            // Doors swap their hinge under any mirror.
            match values.get("hinge") {
                Some("left") => values.set("hinge", "right"),
                Some("right") => values.set("hinge", "left"),
                _ => {}
            }
        },
    )
}

/// Blocks with direction properties whose class overrides neither `rotate` nor `mirror`.
fn is_fixed(state: u16) -> bool {
    plank_data::blocks::block_of_state(state)
        .is_some_and(|block| matches!(block.name, "minecraft:fire" | "minecraft:chorus_plant"))
}

/// Anvils override `rotate` only.
fn is_anvil(state: u16) -> bool {
    plank_data::blocks::block_of_state(state).is_some_and(|block| {
        matches!(
            block.name,
            "minecraft:anvil" | "minecraft:chipped_anvil" | "minecraft:damaged_anvil"
        )
    })
}

/// The property values of a state being transformed.
struct Values {
    entries: Vec<(&'static str, String)>,
}

impl Values {
    fn get(&self, name: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(property, _)| *property == name)
            .map(|(_, value)| value.as_str())
    }

    fn set(&mut self, name: &str, value: &str) {
        self.set_owned(name, value.to_owned());
    }

    fn set_owned(&mut self, name: &str, value: String) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|(property, _)| *property == name)
        {
            entry.1 = value;
        }
    }
}

/// Applies a direction map to the facing, the horizontal sides and rail shapes, then `extra`.
fn transform(
    state: u16,
    map: impl Fn(Direction) -> Direction,
    extra: impl FnOnce(&mut Values),
) -> u16 {
    let Some(block) = plank_data::blocks::block_of_state(state) else {
        return state;
    };
    let Some(current) = block.property_values(state) else {
        return state;
    };
    let mut values = Values {
        entries: current
            .iter()
            .map(|(property, value)| (*property, (*value).to_owned()))
            .collect(),
    };
    if let Some(facing) = values.get("facing").and_then(direction)
        && !matches!(facing, Direction::Up | Direction::Down)
    {
        values.set("facing", direction_name(map(facing)));
    }
    if SIDES.iter().all(|(name, _)| values.get(name).is_some()) {
        let old: Vec<String> = SIDES
            .iter()
            .map(|(name, _)| values.get(name).unwrap_or_default().to_owned())
            .collect();
        for ((_, side), value) in SIDES.iter().zip(old) {
            values.set_owned(direction_name(map(*side)), value);
        }
    }
    if let Some(shape) = values
        .get("shape")
        .and_then(|shape| rail_shape(shape, &map))
    {
        values.set("shape", shape);
    }
    if let Some(orientation) = values
        .get("orientation")
        .and_then(|value| orientation(value, &map))
    {
        values.set_owned("orientation", orientation);
    }
    extra(&mut values);
    let overrides: Vec<(&str, &str)> = values
        .entries
        .iter()
        .map(|(property, value)| (*property, value.as_str()))
        .collect();
    block.state_with(&overrides).unwrap_or(state)
}

/// A `FrontAndTop` orientation (`front_top`) with both directions mapped
/// (`OctahedralGroup.rotate(FrontAndTop)`).
fn orientation(value: &str, map: &impl Fn(Direction) -> Direction) -> Option<String> {
    let (front, top) = value.split_once('_')?;
    let front = map(direction(front)?);
    let top = map(direction(top)?);
    Some(format!("{}_{}", direction_name(front), direction_name(top)))
}

/// A rail shape with its directions mapped; `None` for other shapes.
fn rail_shape(shape: &str, map: &impl Fn(Direction) -> Direction) -> Option<&'static str> {
    let horizontal = |d: Direction| matches!(d, Direction::North | Direction::South);
    if let Some(rest) = shape.strip_prefix("ascending_") {
        return Some(match map(direction(rest)?) {
            Direction::North => "ascending_north",
            Direction::South => "ascending_south",
            Direction::West => "ascending_west",
            _ => "ascending_east",
        });
    }
    let (a, b) = shape.split_once('_')?;
    let (a, b) = (map(direction(a)?), map(direction(b)?));
    Some(match (a, b) {
        (a, b) if horizontal(a) && horizontal(b) => "north_south",
        (a, b) if !horizontal(a) && !horizontal(b) => "east_west",
        (a, b) => {
            let (z, x) = if horizontal(a) { (a, b) } else { (b, a) };
            match (z, x) {
                (Direction::South, Direction::East) => "south_east",
                (Direction::South, _) => "south_west",
                (_, Direction::West) => "north_west",
                _ => "north_east",
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feature::provider::{block_state, property};

    fn state(text: &str) -> u16 {
        block_state(&serde_json::from_str(text).unwrap()).unwrap()
    }

    #[test]
    fn rotates_facing_axis_and_sides() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let stairs = state(r#"{"id":"minecraft:oak_stairs","properties":{"facing":"north"}}"#);
        assert_eq!(
            property(rotate_state(stairs, Rotation::Clockwise90), "facing"),
            Some("east")
        );
        let log = state(r#"{"id":"minecraft:oak_log","properties":{"axis":"x"}}"#);
        assert_eq!(
            property(rotate_state(log, Rotation::Counterclockwise90), "axis"),
            Some("z")
        );
        let fence = state(r#"{"id":"minecraft:oak_fence","properties":{"north":"true"}}"#);
        let rotated = rotate_state(fence, Rotation::Clockwise90);
        assert_eq!(property(rotated, "east"), Some("true"));
        assert_eq!(property(rotated, "north"), Some("false"));
    }

    #[test]
    fn mirrors_stairs_doors_and_rails() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let stairs = state(
            r#"{"id":"minecraft:oak_stairs","properties":{"facing":"north","shape":"inner_left"}}"#,
        );
        let mirrored = mirror_state(stairs, Mirror::LeftRight);
        assert_eq!(property(mirrored, "facing"), Some("south"));
        assert_eq!(property(mirrored, "shape"), Some("inner_right"));
        let door = state(r#"{"id":"minecraft:oak_door","properties":{"hinge":"left"}}"#);
        assert_eq!(
            property(mirror_state(door, Mirror::FrontBack), "hinge"),
            Some("right")
        );
        let rail = state(r#"{"id":"minecraft:rail","properties":{"shape":"south_east"}}"#);
        assert_eq!(
            property(mirror_state(rail, Mirror::LeftRight), "shape"),
            Some("north_east")
        );
        assert_eq!(
            property(rotate_state(rail, Rotation::Clockwise90), "shape"),
            Some("south_west")
        );
    }

    #[test]
    fn follows_the_vanilla_exceptions() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let stairs = state(
            r#"{"id":"minecraft:oak_stairs","properties":{"facing":"east","shape":"inner_left"}}"#,
        );
        let mirrored = mirror_state(stairs, Mirror::FrontBack);
        assert_eq!(property(mirrored, "facing"), Some("west"));
        assert_eq!(property(mirrored, "shape"), Some("inner_left"));
        let outer = state(
            r#"{"id":"minecraft:oak_stairs","properties":{"facing":"east","shape":"outer_left"}}"#,
        );
        assert_eq!(
            property(mirror_state(outer, Mirror::FrontBack), "shape"),
            Some("outer_right")
        );
        let anvil = state(r#"{"id":"minecraft:anvil","properties":{"facing":"east"}}"#);
        assert_eq!(mirror_state(anvil, Mirror::FrontBack), anvil);
        assert_eq!(
            property(rotate_state(anvil, Rotation::Clockwise90), "facing"),
            Some("south")
        );
        let fire = state(r#"{"id":"minecraft:fire","properties":{"north":"true"}}"#);
        assert_eq!(rotate_state(fire, Rotation::Clockwise90), fire);
        let jigsaw = state(r#"{"id":"minecraft:jigsaw","properties":{"orientation":"up_north"}}"#);
        assert_eq!(
            property(rotate_state(jigsaw, Rotation::Clockwise90), "orientation"),
            Some("up_east")
        );
        let side = state(r#"{"id":"minecraft:jigsaw","properties":{"orientation":"west_up"}}"#);
        assert_eq!(
            property(mirror_state(side, Mirror::FrontBack), "orientation"),
            Some("east_up")
        );
    }
}
