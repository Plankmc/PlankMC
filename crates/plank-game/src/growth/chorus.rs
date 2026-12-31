//! Chorus flowers growing, branching and dying (design D12; package PL, GR §1.4), in Paper's
//! write order, with level events 1033 (grow) and 1034 (die). Chorus plants do not grow.
//!
//! A flower below age 5 with air above (and that air inside the world) decides whether to grow
//! **up**: on `#supports_chorus_flower` or on air it does; on a chorus plant it counts the
//! plant column below (up to five) and grows up when the column is shorter than 2 or not
//! taller than `next_int(4)` (`next_int(5)` when the column stands on a supporting block).
//! Growing up needs air on the four sides of the block above and air two above: Paper places
//! the flower (same age) above first, then turns this block into a plant connected to its
//! neighbours, then sends 1033 at the new flower (vanilla turns the block into a plant first).
//!
//! Otherwise a flower below age 4 makes `next_int(4)` branch attempts (one more on a column
//! that stands on a supporting block), each in a random side direction (`next_int(4)`, north,
//! east, south, west): into air with air below and air on its other three sides, a flower one
//! age older goes there (1033 there). With a branch the block becomes a connected plant;
//! without one, and at age 4, the flower dies (age 5, 1034). Every write uses
//! [`UpdateFlags::CLIENTS`].

use plank_types::BlockPos;

use crate::blocks::families::state::{
    dir_name, get_int, in_static_tag, is_air, name, with_bool, with_int,
};
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, Direction, relative};

/// A flower at this age is dead and no longer ticks.
const DEAD_AGE: i32 = 5;
/// From this age a flower no longer branches.
const NO_BRANCH_AGE: i32 = 4;
/// `LevelEvent.SOUND_CHORUS_GROW`.
pub const CHORUS_GROW: i32 = 1033;
/// `LevelEvent.SOUND_CHORUS_DEATH`.
pub const CHORUS_DEATH: i32 = 1034;

const PLANT: &str = "minecraft:chorus_plant";
const FLOWER: &str = "minecraft:chorus_flower";
const SUPPORTS_FLOWER: &str = "minecraft:supports_chorus_flower";
const SUPPORTS_PLANT: &str = "minecraft:supports_chorus_plant";

/// `Direction.Plane.HORIZONTAL` in iteration order: north, east, south, west.
const PLANE: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// The random tick of chorus plants and flowers (only flowers grow); see the module
/// documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    if name(state) != FLOWER {
        return;
    }
    let above = relative(pos, Direction::Up);
    let max_y = world.min_y() + world.height() - 1;
    if !is_air(world.state(above)) || above.y > max_y {
        return;
    }
    let age = get_int(state, "age").unwrap_or(DEAD_AGE);
    if age >= DEAD_AGE {
        return;
    }
    let mut grow_up = false;
    let mut on_support = false;
    let below = world.state(relative(pos, Direction::Down));
    if in_static_tag(below, SUPPORTS_FLOWER) {
        grow_up = true;
    } else if name(below) == PLANT {
        let mut height = 1;
        for _ in 0..4 {
            let test = world.state(BlockPos::new(pos.x, pos.y - height - 1, pos.z));
            if name(test) != PLANT {
                on_support = in_static_tag(test, SUPPORTS_FLOWER);
                break;
            }
            height += 1;
        }
        if height < 2 || height <= random.next_int_bounded(if on_support { 5 } else { 4 }) {
            grow_up = true;
        }
    } else if is_air(below) {
        grow_up = true;
    }
    let two_above = relative(above, Direction::Up);
    if grow_up && all_sides_empty(world.as_dyn(), above, None) && is_air(world.state(two_above)) {
        place_flower(world, above, age);
        turn_into_plant(world, pos);
        level_event(world, CHORUS_GROW, above);
    } else if age < NO_BRANCH_AGE {
        let attempts = random.next_int_bounded(4) + i32::from(on_support);
        let mut branched = false;
        for _ in 0..attempts {
            let direction = PLANE[usize::try_from(random.next_int_bounded(4)).unwrap_or(0)];
            let target = relative(pos, direction);
            if is_air(world.state(target))
                && is_air(world.state(relative(target, Direction::Down)))
                && all_sides_empty(world.as_dyn(), target, Some(direction.opposite()))
            {
                place_flower(world, target, age + 1);
                level_event(world, CHORUS_GROW, target);
                branched = true;
            }
        }
        if branched {
            turn_into_plant(world, pos);
        } else {
            die(world, pos);
        }
    } else {
        die(world, pos);
    }
}

/// `allNeighborsEmpty`: air on the four sides of `pos`, except `ignore`.
fn all_sides_empty(world: &dyn BlockWorld, pos: BlockPos, ignore: Option<Direction>) -> bool {
    PLANE
        .iter()
        .filter(|side| Some(**side) != ignore)
        .all(|side| is_air(world.state(relative(pos, *side))))
}

fn place_flower(world: &mut dyn BlockWorld, pos: BlockPos, age: i32) {
    if let Some(flower) = plank_data::default_state!(FLOWER) {
        world.set_block_default(pos, with_int(flower, "age", age), UpdateFlags::CLIENTS);
    }
}

fn die(world: &mut dyn BlockWorld, pos: BlockPos) {
    place_flower(world, pos, DEAD_AGE);
    level_event(world, CHORUS_DEATH, pos);
}

/// The block at `pos` becomes a chorus plant connected to its neighbours
/// (`ChorusPlantBlock.getStateWithConnections`).
fn turn_into_plant(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(plant) = plank_data::default_state!(PLANT) else {
        return;
    };
    let connected = Direction::ALL.into_iter().fold(plant, |state, direction| {
        let neighbour = world.state(relative(pos, direction));
        let connects = name(neighbour) == PLANT
            || name(neighbour) == FLOWER
            || (direction == Direction::Down && in_static_tag(neighbour, SUPPORTS_PLANT));
        with_bool(state, dir_name(direction), connects)
    });
    world.set_block_default(pos, connected, UpdateFlags::CLIENTS);
}

/// `level.levelEvent(event, pos, 0)`: for every player in range.
fn level_event(world: &mut dyn BlockWorld, event: i32, pos: BlockPos) {
    world.context().events.push(WorldEvent::LevelEvent {
        event,
        pos,
        data: 0,
        global: false,
        except: None,
    });
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::blocks::families::state::get_bool;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn flower(age: i32) -> u16 {
        with_int(s("chorus_flower"), "age", age)
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn random_tick_at(world: &mut MemoryWorld, pos: BlockPos, random: &mut SimpleRandom) {
        let state = world.state(pos);
        world.behaviour().random_tick(world, state, pos, random);
    }

    /// A random whose first bounded draws equal `draws` (`(bound, value)` in order).
    fn script(draws: &[(i32, i32)]) -> SimpleRandom {
        (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|random| {
                let mut copy = random.clone();
                draws
                    .iter()
                    .all(|&(bound, value)| copy.next_int_bounded(bound) == value)
            })
            .unwrap()
    }

    fn level_events(world: &MemoryWorld) -> Vec<(i32, BlockPos)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                WorldEvent::LevelEvent { event, pos, .. } => Some((*event, *pos)),
                _ => None,
            })
            .collect()
    }

    /// End stone at y 63 and a flower of `age` on it at (8, 64, 8).
    fn on_end_stone(age: i32) -> (MemoryWorld, BlockPos) {
        let mut world = MemoryWorld::new();
        world.put(p(8, 63, 8), s("end_stone"));
        let at = p(8, 64, 8);
        world.put(at, flower(age));
        (world, at)
    }

    #[test]
    fn chorus_grow_branch_die_paper_order() {
        // Up from end stone: the flower above first, then the plant (connected down to the
        // end stone and up to the flower), then 1033 at the flower; nothing drawn.
        let (mut world, at) = on_end_stone(2);
        let mut random = SimpleRandom::new(9);
        let untouched = random.clone();
        random_tick_at(&mut world, at, &mut random);
        let above = p(8, 65, 8);
        assert_eq!(world.state(above), flower(2));
        let plant = world.state(at);
        assert_eq!(name(plant), PLANT);
        assert!(get_bool(plant, "down") && get_bool(plant, "up") && !get_bool(plant, "north"));
        assert_eq!(world.changed()[..2], [above, at]);
        assert_eq!(level_events(&world), vec![(CHORUS_GROW, above)]);
        assert_eq!(random, untouched);

        // On a column of 2 plants standing on end stone: up only when 2 <= next_int(5).
        let column = |world: &mut MemoryWorld| {
            world.put(p(8, 63, 8), s("chorus_plant"));
            world.put(p(8, 62, 8), s("chorus_plant"));
            world.put(p(8, 61, 8), s("end_stone"));
        };
        let mut world = MemoryWorld::new();
        column(&mut world);
        world.put(at, flower(1));
        random_tick_at(&mut world, at, &mut script(&[(5, 2)]));
        assert_eq!(world.state(above), flower(1));
        // A draw of 1 is below the height: a branch instead. The draws: next_int(4) = 0 plus
        // one for the support (one attempt), then the direction east (1).
        let mut world = MemoryWorld::new();
        column(&mut world);
        world.put(at, flower(1));
        random_tick_at(&mut world, at, &mut script(&[(5, 1), (4, 0), (4, 1)]));
        let east = p(9, 64, 8);
        assert_eq!(world.state(east), flower(2));
        assert_eq!(name(world.state(at)), PLANT);
        assert!(get_bool(world.state(at), "east") && get_bool(world.state(at), "down"));
        assert!(is_air(world.state(above)));
        assert_eq!(world.changed()[..2], [east, at]);
        assert_eq!(level_events(&world), vec![(CHORUS_GROW, east)]);

        // Blocked above (stone two above): branch attempts; one west and one blocked north.
        let (mut world, at) = on_end_stone(0);
        world.put(p(8, 66, 8), s("stone"));
        world.put(p(8, 64, 6), s("stone"));
        random_tick_at(&mut world, at, &mut script(&[(4, 2), (4, 3), (4, 0)]));
        assert_eq!(world.state(p(7, 64, 8)), flower(1));
        assert!(
            is_air(world.state(p(8, 64, 7))),
            "north is not empty around"
        );
        assert_eq!(name(world.state(at)), PLANT);
        assert_eq!(level_events(&world), vec![(CHORUS_GROW, p(7, 64, 8))]);

        // No attempt succeeds (zero attempts): the flower dies with 1034.
        let (mut world, at) = on_end_stone(3);
        world.put(p(8, 66, 8), s("stone"));
        random_tick_at(&mut world, at, &mut script(&[(4, 0)]));
        assert_eq!(world.state(at), flower(DEAD_AGE));
        assert_eq!(level_events(&world), vec![(CHORUS_DEATH, at)]);

        // Age 4 cannot branch: it dies without drawing.
        let (mut world, at) = on_end_stone(4);
        world.put(p(8, 66, 8), s("stone"));
        let mut random = SimpleRandom::new(4);
        let untouched = random.clone();
        random_tick_at(&mut world, at, &mut random);
        assert_eq!(world.state(at), flower(DEAD_AGE));
        assert_eq!(random, untouched);

        // A block above stops everything; a dead flower does nothing.
        let (mut world, at) = on_end_stone(1);
        world.put(above, s("stone"));
        random_tick_at(&mut world, at, &mut SimpleRandom::new(1));
        assert_eq!(world.state(at), flower(1));
        let (mut world, at) = on_end_stone(DEAD_AGE);
        random_tick_at(&mut world, at, &mut SimpleRandom::new(1));
        assert_eq!(world.state(at), flower(DEAD_AGE));
        assert!(level_events(&world).is_empty());
    }
}
