//! Vines spreading by random tick (design D12; package PL, GR §1.4), only with the
//! `spread_vines` rule. Every write uses [`UpdateFlags::CLIENTS`].
//!
//! A tick that passes Spigot's roll (`next_float() < 1/4`, `growth.vine-modifier` 100) picks
//! one of the six directions (`Direction.getRandom`, `next_int(6)` in vanilla's order) and:
//!
//! * **sideways, on a face the vine does not cover**, only while fewer than five vines stand in
//!   the 9×3×9 box around it (itself included): into **air** beside it, the new vine copies
//!   the clockwise face, then the counter-clockwise one, when the vine has that face and the
//!   block diagonally ahead supports it; otherwise it wraps around the corner (the face
//!   towards the vine, placed in the air diagonally ahead when the block beside the vine on
//!   that side supports it); otherwise, with `next_float() < 0.05`, an `up` vine when the
//!   block above the air supports it. Facing a block that **supports** a vine, the vine
//!   attaches that face itself.
//! * **up**, below the top of the world: the vine attaches `up` when the block above
//!   supports it; into **air** above (with fewer than five vines around) it places a copy
//!   whose side faces each stay on `!next_boolean()` and support, when one stays.
//! * otherwise (down, a covered side, or up against a block that does not support it), above
//!   the bottom of the world: into **air or a vine** below, each side face of this vine is
//!   copied on `next_boolean()`; the block below changes when that added a face and it has a
//!   side face.
//!
//! "Supports" is `MultifaceBlock.canAttachTo` ([`can_attach_to`]): a full face towards the
//! vine in the support or the collision shape.

use plank_types::BlockPos;

use crate::blocks::families::state::{
    HORIZONTAL, clockwise, counter_clockwise, dir_name, get_bool, is_air, is_horizontal,
    same_block, with_bool,
};
use crate::blocks::families::tier2_multiface::can_attach_to;
use crate::world::flags::UpdateFlags;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, Direction, relative};

/// Spigot's `growth.vine-modifier` (default 100).
const VINE_MODIFIER: f32 = 100.0;
/// The spread roll: `next_float() < modifier / (100 · 4)`.
const SPREAD_CHANCE: f32 = VINE_MODIFIER / (100.0 * 4.0);
/// The chance of an `up` vine in the air beside when nothing else holds.
const UP_VINE_CHANCE: f32 = 0.05;
/// A vine spreads while at most this many vines stand in its box (itself included).
const MAX_NEARBY_VINES: usize = 4;

const VINE: &str = "minecraft:vine";

/// `Direction.Plane.HORIZONTAL` in iteration order: north, east, south, west.
const PLANE: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// The random tick of vines; see the module documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    if !world.context_ref().rules.spread_vines || random.next_float() >= SPREAD_CHANCE {
        return;
    }
    let Some(vine) = plank_data::default_state!(VINE) else {
        return;
    };
    let direction = Direction::ALL[usize::try_from(random.next_int_bounded(6)).unwrap_or(0)];
    if is_horizontal(direction) && !get_bool(state, dir_name(direction)) {
        if can_spread(world.as_dyn(), state, pos) {
            spread_sideways(world, state, pos, direction, vine, random);
        }
        return;
    }
    let max_y = world.min_y() + world.height() - 1;
    if direction == Direction::Up && pos.y < max_y {
        if acceptable(world.as_dyn(), relative(pos, Direction::Up), Direction::Up) {
            world.set_block_default(pos, with_bool(state, "up", true), UpdateFlags::CLIENTS);
            return;
        }
        let above = relative(pos, Direction::Up);
        if is_air(world.state(above)) {
            if !can_spread(world.as_dyn(), state, pos) {
                return;
            }
            let mut copy = state;
            for side in PLANE {
                if random.next_boolean() || !acceptable(world.as_dyn(), relative(above, side), side)
                {
                    copy = with_bool(copy, dir_name(side), false);
                }
            }
            if has_side_face(copy) {
                world.set_block_default(above, copy, UpdateFlags::CLIENTS);
            }
            return;
        }
    }
    if pos.y > world.min_y() {
        let below_pos = relative(pos, Direction::Down);
        let below = world.state(below_pos);
        if is_air(below) || same_block(below, state) {
            let before = if is_air(below) { vine } else { below };
            let mut after = before;
            for side in PLANE {
                if random.next_boolean() && get_bool(state, dir_name(side)) {
                    after = with_bool(after, dir_name(side), true);
                }
            }
            if after != before && has_side_face(after) {
                world.set_block_default(below_pos, after, UpdateFlags::CLIENTS);
            }
        }
    }
}

/// The sideways branch, towards `direction` (a face the vine does not cover).
fn spread_sideways(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
    vine: u16,
    random: &mut SimpleRandom,
) {
    let target = relative(pos, direction);
    if !is_air(world.state(target)) {
        if acceptable(world.as_dyn(), target, direction) {
            let attached = with_bool(state, dir_name(direction), true);
            world.set_block_default(pos, attached, UpdateFlags::CLIENTS);
        }
        return;
    }
    let cw = clockwise(direction);
    let ccw = counter_clockwise(direction);
    let has_cw = get_bool(state, dir_name(cw));
    let has_ccw = get_bool(state, dir_name(ccw));
    let cw_target = relative(target, cw);
    let ccw_target = relative(target, ccw);
    let place = |world: &mut dyn BlockWorld, at: BlockPos, face: Direction| {
        world.set_block_default(
            at,
            with_bool(vine, dir_name(face), true),
            UpdateFlags::CLIENTS,
        );
    };
    if has_cw && acceptable(world.as_dyn(), cw_target, cw) {
        place(world, target, cw);
    } else if has_ccw && acceptable(world.as_dyn(), ccw_target, ccw) {
        place(world, target, ccw);
    } else {
        let back = direction.opposite();
        if has_cw
            && is_air(world.state(cw_target))
            && acceptable(world.as_dyn(), relative(pos, cw), back)
        {
            place(world, cw_target, back);
        } else if has_ccw
            && is_air(world.state(ccw_target))
            && acceptable(world.as_dyn(), relative(pos, ccw), back)
        {
            place(world, ccw_target, back);
        } else if random.next_float() < UP_VINE_CHANCE
            && acceptable(
                world.as_dyn(),
                relative(target, Direction::Up),
                Direction::Up,
            )
        {
            place(world, target, Direction::Up);
        }
    }
}

/// `VineBlock.isAcceptableNeighbour(level, neighbour, direction)`: the block at `neighbour`,
/// lying in `direction` from a vine, supports the vine's face on that side.
fn acceptable(world: &dyn BlockWorld, neighbour: BlockPos, direction: Direction) -> bool {
    can_attach_to(world.state(neighbour), direction)
}

/// Whether any side face is set.
fn has_side_face(state: u16) -> bool {
    HORIZONTAL
        .iter()
        .any(|side| get_bool(state, dir_name(*side)))
}

/// `canSpread`: at most four vines in the 9×3×9 box around `pos` (itself included).
fn can_spread(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let mut count = 0;
    for x in -4..=4 {
        for y in -1..=1 {
            for z in -4..=4 {
                let at = BlockPos::new(pos.x + x, pos.y + y, pos.z + z);
                if same_block(world.state(at), state) {
                    count += 1;
                    if count > MAX_NEARBY_VINES {
                        return false;
                    }
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};

    use super::*;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn vine(faces: &[&str]) -> u16 {
        let properties: Vec<(&str, &str)> = faces.iter().map(|face| (*face, "true")).collect();
        block(VINE).unwrap().state_with(&properties).unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn random_tick_at(world: &mut MemoryWorld, pos: BlockPos, random: &mut SimpleRandom) {
        let state = world.state(pos);
        world.behaviour().random_tick(world, state, pos, random);
    }

    /// A random that passes the spread roll and picks `direction`, then satisfies `rest`
    /// (each a check of one more draw: a float or a boolean as `f32` 0/1).
    fn script(direction: Direction, rest: &[&dyn Fn(&mut SimpleRandom) -> bool]) -> SimpleRandom {
        (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|random| {
                let mut copy = random.clone();
                copy.next_float() < SPREAD_CHANCE
                    && Direction::ALL[usize::try_from(copy.next_int_bounded(6)).unwrap()]
                        == direction
                    && rest.iter().all(|check| check(&mut copy))
            })
            .unwrap()
    }

    /// A vine on the north face of stone at (8, 64, 7), the vine at (8, 64, 8).
    fn wall() -> (MemoryWorld, BlockPos) {
        let mut world = MemoryWorld::new();
        let at = p(8, 64, 8);
        world.put(p(8, 64, 7), s("stone"));
        world.put(at, vine(&["north"]));
        (world, at)
    }

    #[test]
    fn vines_spread_scripted() {
        // Sideways east into air: the stone wall continues north-east, so the new vine copies
        // the north face (the counter-clockwise side of east is north).
        let (mut world, at) = wall();
        world.put(p(9, 64, 7), s("stone"));
        random_tick_at(&mut world, at, &mut script(Direction::East, &[]));
        assert_eq!(world.state(p(9, 64, 8)), vine(&["north"]));
        assert_eq!(world.changed(), &[p(9, 64, 8)]);

        // Sideways west without a wall beyond: it wraps around the corner of the stone (the
        // air at (7, 64, 7), facing east towards the stone).
        let (mut world, at) = wall();
        random_tick_at(&mut world, at, &mut script(Direction::West, &[]));
        assert_eq!(world.state(p(7, 64, 7)), vine(&["east"]));

        // Sideways into a supporting block: the vine attaches that face.
        let (mut world, at) = wall();
        world.put(p(9, 64, 8), s("stone"));
        random_tick_at(&mut world, at, &mut script(Direction::East, &[]));
        assert_eq!(world.state(at), vine(&["north", "east"]));

        // Up into air: the copy keeps north on a failed coin and the stone's support.
        let (mut world, at) = wall();
        world.put(p(8, 65, 7), s("stone"));
        let coin = |want: bool| move |r: &mut SimpleRandom| r.next_boolean() == want;
        let (keep, drop) = (coin(false), coin(true));
        random_tick_at(
            &mut world,
            at,
            &mut script(Direction::Up, &[&keep, &drop, &drop, &drop]),
        );
        assert_eq!(world.state(p(8, 65, 8)), vine(&["north"]));
        // A coin that drops north leaves no side face: nothing above.
        let (mut world, at) = wall();
        world.put(p(8, 65, 7), s("stone"));
        random_tick_at(&mut world, at, &mut script(Direction::Up, &[&drop]));
        assert!(is_air(world.state(p(8, 65, 8))));
        // Up under a supporting block: the vine attaches `up`.
        let (mut world, at) = wall();
        world.put(p(8, 65, 8), s("stone"));
        random_tick_at(&mut world, at, &mut script(Direction::Up, &[]));
        assert_eq!(world.state(at), vine(&["north", "up"]));

        // Down into air: the north face copied on a true coin.
        let (mut world, at) = wall();
        random_tick_at(&mut world, at, &mut script(Direction::Down, &[&coin(true)]));
        assert_eq!(world.state(p(8, 63, 8)), vine(&["north"]));
        // A false coin copies nothing: the air stays.
        let (mut world, at) = wall();
        random_tick_at(
            &mut world,
            at,
            &mut script(Direction::Down, &[&coin(false)]),
        );
        assert!(is_air(world.state(p(8, 63, 8))));
        // A covered side (north) goes down too.
        let (mut world, at) = wall();
        random_tick_at(
            &mut world,
            at,
            &mut script(Direction::North, &[&coin(true)]),
        );
        assert_eq!(world.state(p(8, 63, 8)), vine(&["north"]));

        // Five vines in the box (itself included): no sideways spread.
        let (mut world, at) = wall();
        world.put(p(9, 64, 7), s("stone"));
        for x in [4, 5, 6, 12] {
            world.put(p(x, 65, 4), vine(&["up"]));
        }
        random_tick_at(&mut world, at, &mut script(Direction::East, &[]));
        assert!(is_air(world.state(p(9, 64, 8))));

        // A failed spread roll draws one float and does nothing.
        let (mut world, at) = wall();
        let mut random = (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|r| r.clone().next_float() >= SPREAD_CHANCE)
            .unwrap();
        let mut expected = random.clone();
        expected.next_float();
        random_tick_at(&mut world, at, &mut random);
        assert_eq!(random, expected);
        assert!(world.changed().is_empty());
    }

    #[test]
    fn spread_vines_off() {
        let (mut world, at) = wall();
        world.context().rules.spread_vines = false;
        let mut random = script(Direction::Down, &[&|r: &mut SimpleRandom| r.next_boolean()]);
        let untouched = random.clone();
        for _ in 0..64 {
            random_tick_at(&mut world, at, &mut random);
        }
        assert_eq!(random, untouched, "nothing is drawn");
        assert!(world.changed().is_empty());
        assert!(is_air(world.state(p(8, 63, 8))));
    }
}
