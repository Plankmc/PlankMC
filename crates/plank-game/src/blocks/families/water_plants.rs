//! Seagrass, tall seagrass, kelp and kelp plants (M9 design D19, FL §1.17): placement and
//! survival in water, always water sources, fluid containers that accept nothing
//! ([`crate::fluids::hold`]), water ticks on shape updates. Kelp growth is
//! [`crate::growth::growing`]'s; a placed head gets a random age from 0 to 24 and a body turned
//! into a head one from the level random (M9b design D12, [`super::growth_plants`]).
//!
//! * **Seagrass** (`SeagrassBlock`): placed only into full water (a source or falling water);
//!   survives on a sturdy top that is not `#cannot_support_seagrass` (magma); a shape update
//!   removes it when it cannot survive, and otherwise schedules a water tick.
//! * **Tall seagrass** (`TallSeagrassBlock`, a two-high plant): the lower half survives like
//!   seagrass and only in full water, the upper half on its lower half; either half goes when
//!   the other does. It schedules no water tick of its own. It has no item: placement rules
//!   are kept for completeness.
//! * **Kelp** (`KelpBlock`, a growing plant's head growing up) and **kelp plants** (the body):
//!   placed only into full water, as a body when kelp is already above; survive on kelp, a
//!   kelp plant or a sturdy top that is not `#cannot_support_kelp` (magma). A shape update from
//!   below that finds them unsupported schedules a 1-tick block tick that destroys them (with
//!   drops); a head with kelp above becomes a body, a body without kelp above becomes a head;
//!   otherwise they schedule a water tick.
//!
//! Sea pickles are a counter family ([`super::counters`]), waterlogged like every waterloggable
//! block ([`super::with_water`]).

use plank_types::BlockPos;

use super::growth_plants;
use super::state::{get, in_static_tag, name, sturdy, with_int};
use crate::blocks::reactor::GrowingKind;
use crate::blocks::shape_update::ShapeUpdate;
use crate::fluids::state::{AMOUNT_FULL, fluid_state};
use crate::interaction::place_context::PlaceContext;
use crate::world::flags::UPDATE_LIMIT;
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, destroy_block, relative};

/// Which water plant a state is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Species {
    Seagrass,
    TallSeagrass,
    Kelp,
    KelpPlant,
}

fn plant(state: u16) -> Option<Species> {
    Some(match name(state) {
        "minecraft:seagrass" => Species::Seagrass,
        "minecraft:tall_seagrass" => Species::TallSeagrass,
        "minecraft:kelp" => Species::Kelp,
        "minecraft:kelp_plant" => Species::KelpPlant,
        _ => return None,
    })
}

/// Whether the fluid in `state` is water and full (`is(FluidTags.WATER) && isFull()`): a
/// source or falling water.
fn full_water(state: u16) -> bool {
    let fluid = fluid_state(state);
    fluid.is_water() && fluid.amount == AMOUNT_FULL
}

/// Whether `state` is kelp or a kelp plant.
fn is_kelp(state: u16) -> bool {
    matches!(plant(state), Some(Species::Kelp | Species::KelpPlant))
}

/// `getStateForPlacement` (water plants); `state` is the default state.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    match plant(state)? {
        Species::Seagrass => full_water(world.state(pos)).then_some(state),
        Species::TallSeagrass => {
            // `DoublePlantBlock`: room above, then full water there.
            let above = relative(pos, Direction::Up);
            let max_y = world.min_y() + world.height() - 1;
            let room = pos.y < max_y && super::can_be_replaced(world, world.state(above), context);
            (room && full_water(world.state(above))).then_some(state)
        }
        Species::Kelp => full_water(world.state(pos)).then(|| kelp_for_placement(world, pos)),
        Species::KelpPlant => Some(kelp_for_placement(world, pos)),
    }
}

/// `GrowingPlantBlock.getStateForPlacement`: a body under kelp, otherwise a head with its
/// random placement age ([`growth_plants::placement_head_age`]; `setPlacedBy` draws it).
fn kelp_for_placement(world: &dyn BlockWorld, pos: BlockPos) -> u16 {
    if is_kelp(world.state(relative(pos, Direction::Up))) {
        kelp_plant()
    } else {
        with_int(kelp_head(), "age", growth_plants::placement_head_age(world))
    }
}

fn kelp_plant() -> u16 {
    plank_data::default_state!("minecraft:kelp_plant").unwrap_or(0)
}

fn kelp_head() -> u16 {
    plank_data::default_state!("minecraft:kelp").unwrap_or(0)
}

/// `canSurvive` (water plants).
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let below = world.state(relative(pos, Direction::Down));
    match plant(state) {
        Some(Species::Seagrass) => seagrass_soil(below),
        Some(Species::TallSeagrass) => {
            if get(state, "half") == Some("upper") {
                plant(below) == Some(Species::TallSeagrass) && get(below, "half") == Some("lower")
            } else {
                seagrass_soil(below) && full_water(world.state(pos))
            }
        }
        Some(Species::Kelp | Species::KelpPlant) => {
            !in_static_tag(below, "minecraft:cannot_support_kelp")
                && (is_kelp(below) || sturdy(below, Direction::Up))
        }
        None => true,
    }
}

/// `SeagrassBlock.mayPlaceOn`: a sturdy top that is not `#cannot_support_seagrass`.
fn seagrass_soil(below: u16) -> bool {
    sturdy(below, Direction::Up) && !in_static_tag(below, "minecraft:cannot_support_seagrass")
}

/// `updateShape` (water plants).
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let pos = update.pos;
    let direction = update.direction;
    let neighbour = update.neighbor_state;
    match plant(state) {
        Some(Species::Seagrass) => {
            if !can_survive(world.as_dyn(), state, pos) {
                return 0;
            }
            super::schedule_water_tick(world, pos);
            state
        }
        Some(Species::TallSeagrass) => {
            let half = get(state, "half");
            let lower = half == Some("lower");
            let vertical = matches!(direction, Direction::Up | Direction::Down);
            let other_half_gone = vertical
                && lower == (direction == Direction::Up)
                && !(plant(neighbour) == Some(Species::TallSeagrass)
                    && get(neighbour, "half") != half);
            if other_half_gone || !can_survive(world.as_dyn(), state, pos) {
                0
            } else {
                state
            }
        }
        Some(Species::Kelp) => {
            // `GrowingPlantHeadBlock.updateShape`, growing up.
            if direction == Direction::Down {
                if !can_survive(world.as_dyn(), state, pos) {
                    schedule_block_tick(world, pos, state, 1);
                } else if is_kelp(world.state(relative(pos, Direction::Up))) {
                    return kelp_plant();
                }
            }
            if direction != Direction::Up || !is_kelp(neighbour) {
                super::schedule_water_tick(world, pos);
                state
            } else {
                kelp_plant()
            }
        }
        Some(Species::KelpPlant) => {
            // `GrowingPlantBodyBlock.updateShape`, growing up.
            if direction == Direction::Down && !can_survive(world.as_dyn(), state, pos) {
                schedule_block_tick(world, pos, state, 1);
            }
            if direction == Direction::Up && !is_kelp(neighbour) {
                // `getStateForPlacement(random)` with the level random.
                return growth_plants::random_head(world, GrowingKind::Kelp);
            }
            super::schedule_water_tick(world, pos);
            state
        }
        None => state,
    }
}

/// The scheduled block tick (water plants): kelp and kelp plants that cannot survive are
/// destroyed with drops (`GrowingPlantBlock.tick`); seagrass has no block tick.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if is_kelp(state) && !can_survive(world.as_dyn(), state, pos) {
        destroy_block(world, pos, true, None, UPDATE_LIMIT);
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};
    use plank_items::{ItemId, ItemStack};
    use plank_types::{GameMode, Vec3};

    use super::*;
    use crate::blocks::families::state::same_block;
    use crate::blocks::families::{self, Family, family};
    use crate::blocks::sign::SignEditors;
    use crate::fluids::WATER;
    use crate::interaction::place::{Placed, place_block_item};
    use crate::interaction::place_context::{Hand, Hit, Placer};
    use crate::loot::random::RandomSource;
    use crate::world::events::WorldEvent;
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;
    use crate::world::ticks::{TickKind, has_scheduled_tick};

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn placer() -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode: GameMode::Creative,
            yaw: 0.0,
            pitch: 90.0,
            eyes: Vec3::new(0.5, 66.62, 0.5),
            feet: Vec3::new(0.5, 65.0, 0.5),
            secondary_use: false,
            op_level: 0,
        }
    }

    /// Clicks the top of `pos` with `item`.
    fn place_on(world: &mut MemoryWorld, item: &str, pos: BlockPos) -> Placed {
        let mut stack = ItemStack::of(ItemId::from_name(item).unwrap(), 16);
        let mut signs = SignEditors::new();
        let hit = Hit {
            pos,
            face: Direction::Up,
            location: Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 1.0,
                f64::from(pos.z) + 0.5,
            ),
            inside: false,
        };
        place_block_item(
            world,
            &placer(),
            Hand::Main,
            &mut stack,
            hit,
            &mut signs,
            true,
        )
    }

    fn water_tick(world: &MemoryWorld, pos: BlockPos) -> bool {
        has_scheduled_tick(world, TickKind::Fluid, pos, WATER)
    }

    fn shape(state: u16, pos: BlockPos, direction: Direction, neighbour: u16) -> ShapeUpdate {
        ShapeUpdate {
            pos,
            state,
            direction,
            neighbor_pos: relative(pos, direction),
            neighbor_state: neighbour,
        }
    }

    #[test]
    fn seagrass_kelp_placement_and_survival() {
        let floor = p(0, 63, 0);
        let at = p(0, 64, 0);
        // Seagrass and kelp go into full water only (a source or falling water), on a sturdy
        // top that is not magma.
        for (liquid, placed) in [
            (s("water"), true),
            (sw("water", &[("level", "8")]), true),
            (sw("water", &[("level", "2")]), false),
            (0, false),
        ] {
            for item in ["seagrass", "kelp"] {
                let mut world = MemoryWorld::new();
                world.put(floor, s("stone"));
                world.put(at, liquid);
                place_on(&mut world, &format!("minecraft:{item}"), floor);
                // Kelp heads get a random age (M9b), so compare the block.
                assert_eq!(
                    same_block(world.state(at), s(item)),
                    placed,
                    "{item} into {liquid}"
                );
            }
        }
        for item in ["seagrass", "kelp"] {
            let mut world = MemoryWorld::new();
            world.put(floor, s("magma_block"));
            world.put(at, s("water"));
            place_on(&mut world, &format!("minecraft:{item}"), floor);
            assert_eq!(world.state(at), s("water"), "{item} on magma");
            world.put(floor, s("sand"));
            place_on(&mut world, &format!("minecraft:{item}"), floor);
            assert!(same_block(world.state(at), s(item)), "{item} on sand");
        }
        // Kelp placed under kelp is a body; kelp grows on kelp.
        let mut world = MemoryWorld::new();
        world.put(floor, s("stone"));
        world.put(at, s("water"));
        world.put(p(0, 65, 0), s("kelp"));
        assert_eq!(
            state_for_placement(
                &world,
                s("kelp"),
                &crate::interaction::place_context::PlaceContext::new(
                    &world,
                    &placer(),
                    Hand::Main,
                    &ItemStack::of(ItemId::from_name("minecraft:kelp").unwrap(), 1),
                    Hit {
                        pos: at,
                        face: Direction::Up,
                        location: Vec3::new(0.5, 64.5, 0.5),
                        inside: false,
                    },
                ),
            ),
            Some(s("kelp_plant"))
        );
        world.put(at, s("kelp_plant"));
        assert!(can_survive(&world, s("kelp"), p(0, 65, 0)));
        assert!(!can_survive(&world, s("kelp"), p(5, 64, 0)), "on air");

        // Tall seagrass: the lower half needs seagrass soil and full water, the upper its
        // lower half.
        let lower = sw("tall_seagrass", &[("half", "lower")]);
        let upper = sw("tall_seagrass", &[("half", "upper")]);
        let mut world = MemoryWorld::new();
        world.put(floor, s("stone"));
        world.put(at, lower);
        world.put(p(0, 65, 0), upper);
        assert!(can_survive(&world, lower, at) && can_survive(&world, upper, p(0, 65, 0)));
        world.put(floor, s("magma_block"));
        assert!(!can_survive(&world, lower, at));
        // Water plants are water sources and family `WaterPlant`.
        for name in ["seagrass", "tall_seagrass", "kelp", "kelp_plant"] {
            assert_eq!(family(s(name)), Family::WaterPlant);
            assert!(fluid_state(s(name)).is_source(), "{name}");
        }
    }

    #[test]
    fn water_plants_by_shape_update() {
        let floor = p(0, 63, 0);
        let at = p(0, 64, 0);
        let lower = sw("tall_seagrass", &[("half", "lower")]);
        let upper = sw("tall_seagrass", &[("half", "upper")]);
        // Survival by shape update: seagrass is removed with its floor (leaving water), and
        // schedules a water tick while it stays.
        let mut world = MemoryWorld::new();
        world.put(floor, s("stone"));
        world.put(at, s("seagrass"));
        world.set_block_default(p(1, 64, 0), s("stone"), UpdateFlags::ALL);
        assert_eq!(world.state(at), s("seagrass"));
        assert!(water_tick(&world, at));
        world.context().events.drain();
        world.set_block_default(floor, 0, UpdateFlags::ALL);
        assert_eq!(world.state(at), s("water"), "the seagrass's water stays");
        let events: Vec<WorldEvent> = world.context().events.drain().collect();
        assert!(
            events.iter().any(
                |e| matches!(e, WorldEvent::LevelEvent { event: 2001, pos, .. } if *pos == at)
            )
        );

        // Tall seagrass: removing the lower half takes the upper one; no water tick of its own.
        let mut world = MemoryWorld::new();
        world.put(floor, s("stone"));
        world.put(at, lower);
        world.put(p(0, 65, 0), upper);
        assert_eq!(
            update_shape(
                &mut world,
                &shape(upper, p(0, 65, 0), Direction::North, s("stone"))
            ),
            upper
        );
        assert!(!water_tick(&world, p(0, 65, 0)));
        world.set_block_default(at, s("water"), UpdateFlags::ALL);
        assert_eq!(world.state(p(0, 65, 0)), s("water"));

        // Kelp: a column of a body and a head on stone. Removing the floor schedules the
        // 1-tick destroy; the head with nothing above schedules water ticks.
        let mut world = MemoryWorld::new();
        world.put(floor, s("stone"));
        world.put(at, s("kelp_plant"));
        world.put(p(0, 65, 0), s("kelp"));
        world.put(p(0, 66, 0), s("water"));
        world.set_block_default(floor, s("dirt"), UpdateFlags::ALL);
        assert!(water_tick(&world, at));
        world.set_block_default(floor, 0, UpdateFlags::ALL);
        let body = crate::world::block_id(s("kelp_plant"));
        assert!(has_scheduled_tick(&world, TickKind::Block, at, body));
        world.step(1);
        assert_eq!(world.state(at), s("water"), "the body went");
        world.step(1);
        assert_eq!(
            world.state(p(0, 65, 0)),
            s("water"),
            "then the head, a tick later"
        );

        // A head under new kelp becomes a body; a body that loses its head becomes a head
        // with a random age from the level random (M9b).
        let mut world = MemoryWorld::new();
        world.put(floor, s("stone"));
        world.put(at, s("kelp"));
        assert_eq!(
            update_shape(&mut world, &shape(s("kelp"), at, Direction::Up, s("kelp"))),
            s("kelp_plant")
        );
        world.put(at, s("kelp_plant"));
        let expected = world.context_ref().random.clone().next_int_bounded(25);
        let head = update_shape(
            &mut world,
            &shape(s("kelp_plant"), at, Direction::Up, s("water")),
        );
        assert!(same_block(head, s("kelp")));
        assert_eq!(get(head, "age"), Some(expected.to_string().as_str()));
        assert!(
            !water_tick(&world, at),
            "turning into a head schedules no water tick"
        );
        assert_eq!(
            update_shape(
                &mut world,
                &shape(s("kelp_plant"), at, Direction::Up, s("kelp"))
            ),
            s("kelp_plant")
        );
        assert!(water_tick(&world, at));
        // The kelp tick leaves supported kelp alone.
        world.put(at, s("kelp"));
        tick(&mut world, s("kelp"), at);
        assert_eq!(world.state(at), s("kelp"));
    }

    #[test]
    fn waterlogged_tick_not_scheduled_for_removed_blocks() {
        // FL §5 audit: classes that check survival before they schedule the water tick of a
        // waterlogged state (sea pickles, ladders, signs, hanging roots, living corals)
        // schedule nothing when the shape update removes them; the others (lanterns, dead
        // corals, amethyst clusters, ...) schedule it first, removed or not.
        let at = p(0, 64, 0);
        let wet = |name: &str, properties: &[(&str, &str)]| {
            let mut all = properties.to_vec();
            all.push(("waterlogged", "true"));
            sw(name, &all)
        };
        let cases: [(u16, Direction, bool); 12] = [
            (
                wet("sea_pickle", &[("pickles", "1")]),
                Direction::Down,
                false,
            ),
            (
                wet("ladder", &[("facing", "north")]),
                Direction::South,
                false,
            ),
            (
                wet("oak_sign", &[("rotation", "0")]),
                Direction::Down,
                false,
            ),
            (
                wet("oak_wall_sign", &[("facing", "north")]),
                Direction::South,
                false,
            ),
            (
                wet(
                    "oak_hanging_sign",
                    &[("rotation", "0"), ("attached", "false")],
                ),
                Direction::Up,
                false,
            ),
            (wet("hanging_roots", &[]), Direction::Up, false),
            (wet("tube_coral", &[]), Direction::Down, false),
            (
                wet("tube_coral_wall_fan", &[("facing", "north")]),
                Direction::South,
                false,
            ),
            (wet("dead_tube_coral", &[]), Direction::Down, true),
            (
                wet("dead_tube_coral_wall_fan", &[("facing", "north")]),
                Direction::South,
                true,
            ),
            (
                wet("lantern", &[("hanging", "false")]),
                Direction::Down,
                true,
            ),
            (
                wet("amethyst_cluster", &[("facing", "up")]),
                Direction::Down,
                true,
            ),
        ];
        for (state, direction, scheduled) in cases {
            let mut world = MemoryWorld::new();
            world.put(at, state);
            let update = shape(state, at, direction, 0);
            assert_eq!(
                families::update_shape(&mut world, &update),
                0,
                "{state} not removed"
            );
            assert_eq!(water_tick(&world, at), scheduled, "{state}");
        }
        // A waterlogged block that stays always schedules.
        let mut world = MemoryWorld::new();
        world.put(p(0, 63, 0), s("stone"));
        let pickle = wet("sea_pickle", &[("pickles", "2")]);
        world.put(at, pickle);
        let update = shape(pickle, at, Direction::North, s("stone"));
        assert_eq!(families::update_shape(&mut world, &update), pickle);
        assert!(water_tick(&world, at));
        // A dry one never does.
        let mut world = MemoryWorld::new();
        world.put(p(0, 63, 0), s("stone"));
        let dry = sw("sea_pickle", &[("pickles", "1"), ("waterlogged", "false")]);
        world.put(at, dry);
        assert_eq!(
            families::update_shape(&mut world, &shape(dry, at, Direction::North, 0)),
            dry
        );
        assert!(!water_tick(&world, at));
    }

    #[test]
    fn sea_pickles_in_water() {
        let at = p(0, 64, 0);
        let wet = sw("sea_pickle", &[("pickles", "1"), ("waterlogged", "true")]);
        let dry = sw("sea_pickle", &[("pickles", "1"), ("waterlogged", "false")]);
        // The removed pickle's water gets its tick from the water block's `onPlace`.
        let mut world = MemoryWorld::new();
        world.put(p(0, 63, 0), s("stone"));
        world.put(at, wet);
        world.set_block_default(p(0, 63, 0), 0, UpdateFlags::ALL);
        assert_eq!(world.state(at), s("water"));
        assert!(water_tick(&world, at));
        // Sea pickles placed into water are waterlogged, outside it they are dead.
        let mut world = MemoryWorld::new();
        world.put(p(0, 63, 0), s("stone"));
        world.put(at, s("water"));
        place_on(&mut world, "minecraft:sea_pickle", p(0, 63, 0));
        assert_eq!(world.state(at), wet);
        let mut world = MemoryWorld::new();
        world.put(p(0, 63, 0), s("stone"));
        place_on(&mut world, "minecraft:sea_pickle", p(0, 63, 0));
        assert_eq!(world.state(at), dry);
    }
}
