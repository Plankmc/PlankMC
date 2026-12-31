//! Bubble columns (`BubbleColumnBlock`, M9 design D19, FL §1.15): `updateColumn` (flag 2
//! writes walking up), the tick, the shape-update rules and the bucket pickup. Entity effects
//! are M10.
//!
//! A bubble column is always a water source. A cell can hold a column when it is a column or
//! a water block at level 0 ([`can_occupy`]; waterlogged blocks and kelp never). Columns are
//! built from below:
//!
//! * a water source over soul sand (`#enables_bubble_column_push_up`) or magma
//!   (`#enables_bubble_column_drag_down`) runs [`update_column`] from its 20-tick block tick
//!   ([`super::block`]);
//! * [`update_column`] writes the column state (taken from the column below, `drag = false`
//!   over soul sand, `drag = true` over magma, and water when a column lost its base) with
//!   **flag 2** (clients and shape updates, no neighbour updates), then walks up writing the
//!   same state while the next cell can hold a column, stopping at the first write that changes
//!   nothing;
//! * a column re-checks itself with a 5-tick block tick when a shape update finds it without
//!   a base, comes from below, or comes from above where a water source could take the column
//!   further ([`update_shape`]); every shape update also schedules the column's water tick.
//!
//! `BubbleColumnBlock` has no `onPlace` and no `neighborChanged` of its own.

use plank_items::ItemStack;
use plank_types::BlockPos;

use super::WATER;
use super::state::{fluid_state, is_liquid_block};
use crate::blocks::families::schedule_water_tick;
use crate::blocks::families::state::{in_static_tag, name, with_bool};
use crate::blocks::shape_update::ShapeUpdate;
use crate::world::flags::UpdateFlags;
use crate::world::ticks;
use crate::world::{BlockWorld, Direction, relative};

/// The delay of a column's re-check (`BubbleColumnBlock.CHECK_PERIOD`).
pub const CHECK_PERIOD: i32 = 5;

/// `#minecraft:enables_bubble_column_push_up` (soul sand).
const PUSH_UP: &str = "minecraft:enables_bubble_column_push_up";
/// `#minecraft:enables_bubble_column_drag_down` (magma blocks).
const DRAG_DOWN: &str = "minecraft:enables_bubble_column_drag_down";

/// `BubbleColumnBlock.onPlace`: the base class's, nothing.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// The bubble column's block tick: [`update_column`] from itself, with the block below.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let below = world.state(relative(pos, Direction::Down));
    update_column_from(world, pos, state, below);
}

/// `BubbleColumnBlock.updateShape`: the water tick (5) always; the re-check (a block tick in
/// [`CHECK_PERIOD`]) when the column cannot survive, the change came from below, or it came
/// from above and the new block there is not a column but could hold one. The state is kept.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    // The water tick is scheduled whatever happens, and before the re-check.
    schedule_water_tick(world, update.pos);
    let neighbour = update.neighbor_state;
    // A column without its base needs the re-check whichever side changed.
    let unsettled = !can_survive(world.as_dyn(), update.state, update.pos)
        || match update.direction {
            Direction::Down => true,
            Direction::Up => !is_column(neighbour) && can_occupy(neighbour),
            _ => false,
        };
    if unsettled {
        ticks::schedule_block_tick(world, update.pos, update.state, CHECK_PERIOD);
    }
    update.state
}

/// `BubbleColumnBlock.canSurvive`: a bubble column, magma or soul sand below.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let _ = state;
    let below = world.state(relative(pos, Direction::Down));
    is_column(below) || is_column_base(below)
}

/// `BubbleColumnBlock.updateColumn(level, pos, belowState)`: rebuilds the column from `pos`
/// (whatever is there now) up, given `below`, the state under `pos`.
pub fn update_column(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    let occupy = world.state(pos);
    update_column_from(world, pos, occupy, state);
}

/// `updateColumn(level, occupyAt, occupyState, belowState)`: when `occupy` (the state at
/// `pos`) can hold a column, writes the column state with flag 2 at `pos`, then walks up while
/// the next cell can hold one; a write that changes nothing ends the walk.
fn update_column_from(world: &mut dyn BlockWorld, pos: BlockPos, occupy: u16, below: u16) {
    if !can_occupy(occupy) {
        return;
    }
    let column = column_state(below, occupy);
    world.set_block_default(pos, column, UpdateFlags::CLIENTS);
    let mut at = relative(pos, Direction::Up);
    while can_occupy(world.state(at)) {
        if !world.set_block_default(at, column, UpdateFlags::CLIENTS) {
            return;
        }
        at = relative(at, Direction::Up);
    }
}

/// `getColumnState`: the column below's state, a rising column over soul sand, a dragging one
/// over magma; without a base, water where a column was and the cell itself otherwise.
fn column_state(below: u16, occupy: u16) -> u16 {
    if is_column(below) {
        return below;
    }
    let column = plank_data::default_state!("minecraft:bubble_column").unwrap_or(0);
    if in_static_tag(below, PUSH_UP) {
        with_bool(column, "drag", false)
    } else if in_static_tag(below, DRAG_DOWN) {
        with_bool(column, "drag", true)
    } else if is_column(occupy) {
        plank_data::default_state!("minecraft:water").unwrap_or(0)
    } else {
        occupy
    }
}

/// `canOccupy`: a bubble column, or a water block holding a full source (`#bubble_column_can_occupy`
/// is the water source).
pub fn can_occupy(state: u16) -> bool {
    if is_column(state) {
        return true;
    }
    let fluid = fluid_state(state);
    is_liquid_block(state) && fluid.fluid == WATER && fluid.is_source()
}

/// Whether `state` is a bubble column.
pub fn is_column(state: u16) -> bool {
    name(state) == "minecraft:bubble_column"
}

/// Whether `state` starts a column: soul sand or magma (the two `enables_bubble_column` tags).
pub fn is_column_base(state: u16) -> bool {
    in_static_tag(state, PUSH_UP) || in_static_tag(state, DRAG_DOWN)
}

/// `BubbleColumnBlock.pickupBlock`: the column becomes air (flags 11), a water bucket.
pub fn pickup_block(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) -> Option<ItemStack> {
    let _ = state;
    world.set_block_default(pos, 0, UpdateFlags::ALL_IMMEDIATE);
    super::block::filled("minecraft:water_bucket")
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::blocks::families::state::get_bool;
    use crate::world::memory::MemoryWorld;
    use crate::world::ticks::{TickKind, has_scheduled_tick};
    use crate::world::updater::UpdateListener;

    const BASE: BlockPos = BlockPos::new(0, 63, 0);

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn up(n: i32) -> BlockPos {
        BlockPos::new(BASE.x, BASE.y + n, BASE.z)
    }

    /// A stone well with four water sources at `up(1)..=up(4)` and stone at `BASE`.
    fn well() -> MemoryWorld {
        let mut world = MemoryWorld::new();
        for y in BASE.y - 1..=BASE.y + 6 {
            for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                world.put(BlockPos::new(dx, y, dz), s("stone"));
            }
        }
        world.put(BlockPos::new(0, BASE.y - 1, 0), s("stone"));
        world.put(BASE, s("stone"));
        for n in 1..=4 {
            world.put(up(n), s("water"));
        }
        world
    }

    fn column(world: &MemoryWorld) -> Vec<u16> {
        (1..=5).map(|n| world.state(up(n))).collect()
    }

    fn drag(value: bool) -> u16 {
        with_bool(s("bubble_column"), "drag", value)
    }

    #[test]
    fn bubble_column_20_then_5() {
        let mut world = well();
        let water = s("water");
        // Soul sand under the water: the water's 20-tick block tick builds the column.
        world.set_block_default(BASE, s("soul_sand"), UpdateFlags::ALL);
        world.step(19);
        assert_eq!(column(&world), [water, water, water, water, 0]);
        world
            .context()
            .updater
            .set_listener(UpdateListener::Collect(Vec::new()));
        world.step(1);
        let rising = drag(false);
        assert_eq!(column(&world), [rising, rising, rising, rising, 0]);
        // Flag 2: each of the four writes updates the six neighbour shapes and no neighbour
        // (a flag-3 write would also report its six neighbour updates).
        let trace = world.context().updater.take_trace();
        assert_eq!(trace.len(), 4 * 6, "{trace:?}");
        world.context().updater.set_listener(UpdateListener::Off);
        assert!(world.changed().ends_with(&[up(1), up(2), up(3), up(4)]));

        // The base goes: the bottom cell re-checks after 5 ticks and the column becomes water
        // all the way up.
        world.set_block_default(BASE, s("stone"), UpdateFlags::ALL);
        let column_block = crate::world::block_id(rising);
        assert!(has_scheduled_tick(
            &world,
            TickKind::Block,
            up(1),
            column_block
        ));
        world.step(4);
        assert_eq!(column(&world), [rising, rising, rising, rising, 0]);
        world.step(1);
        assert_eq!(column(&world), [water, water, water, water, 0]);
    }

    #[test]
    fn drag_from_magma() {
        let mut world = well();
        world.set_block_default(BASE, s("magma_block"), UpdateFlags::ALL);
        world.step(20);
        let dragging = drag(true);
        assert_eq!(column(&world), [dragging, dragging, dragging, dragging, 0]);
        assert!(get_bool(world.state(up(1)), "drag"));

        // Soul sand replacing the magma: the column below decides, re-checked from below.
        world.set_block_default(BASE, s("soul_sand"), UpdateFlags::ALL);
        world.step(5);
        assert_eq!(
            column(&world),
            [drag(false); 4].into_iter().chain([0]).collect::<Vec<_>>()
        );

        // The column stops under a block that cannot hold one, and a water source put back on
        // top of it is taken over after the re-check from above.
        let mut world = well();
        world.put(up(3), s("stone"));
        world.set_block_default(BASE, s("magma_block"), UpdateFlags::ALL);
        world.step(20);
        assert_eq!(
            column(&world),
            [dragging, dragging, s("stone"), s("water"), 0]
        );
        world.set_block_default(up(3), s("water"), UpdateFlags::ALL);
        assert!(has_scheduled_tick(
            &world,
            TickKind::Block,
            up(2),
            crate::world::block_id(dragging)
        ));
        world.step(5);
        assert_eq!(
            column(&world),
            [dragging; 4].into_iter().chain([0]).collect::<Vec<_>>()
        );
    }

    #[test]
    fn occupy_survive_and_column_state() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let water = s("water");
        assert!(can_occupy(water) && can_occupy(drag(true)));
        let flowing = plank_data::blocks::block("minecraft:water")
            .unwrap()
            .state_with(&[("level", "8")])
            .unwrap();
        assert!(
            !can_occupy(flowing),
            "falling water is full but not a source"
        );
        let wet_slab = plank_data::blocks::block("minecraft:oak_slab")
            .unwrap()
            .state_with(&[("waterlogged", "true")])
            .unwrap();
        assert!(!can_occupy(wet_slab) && !can_occupy(s("kelp")) && !can_occupy(0));
        assert_eq!(column_state(s("soul_sand"), water), drag(false));
        assert_eq!(column_state(s("magma_block"), water), drag(true));
        assert_eq!(column_state(drag(true), water), drag(true));
        assert_eq!(column_state(s("stone"), drag(true)), water);
        assert_eq!(column_state(s("stone"), water), water);

        let mut world = MemoryWorld::new();
        let pos = up(1);
        for (below, survives) in [
            (s("soul_sand"), true),
            (s("magma_block"), true),
            (drag(false), true),
            (water, false),
            (s("stone"), false),
        ] {
            world.put(BASE, below);
            assert_eq!(can_survive(&world, drag(false), pos), survives);
        }

        // Shape updates: the water tick always; the re-check from below, from above with a
        // water source, or without a base.
        let shape = |direction: Direction, neighbour: u16| ShapeUpdate {
            pos,
            state: drag(false),
            direction,
            neighbor_pos: relative(pos, direction),
            neighbor_state: neighbour,
        };
        let column_block = crate::world::block_id(drag(false));
        for (direction, neighbour, base, recheck) in [
            (Direction::North, s("stone"), s("soul_sand"), false),
            (Direction::Down, s("soul_sand"), s("soul_sand"), true),
            (Direction::Up, water, s("soul_sand"), true),
            (Direction::Up, drag(false), s("soul_sand"), false),
            (Direction::Up, s("stone"), s("soul_sand"), false),
            (Direction::North, s("stone"), s("stone"), true),
        ] {
            let mut world = MemoryWorld::new();
            world.put(BASE, base);
            world.put(pos, drag(false));
            assert_eq!(
                update_shape(&mut world, &shape(direction, neighbour)),
                drag(false)
            );
            assert!(has_scheduled_tick(&world, TickKind::Fluid, pos, WATER));
            assert_eq!(
                has_scheduled_tick(&world, TickKind::Block, pos, column_block),
                recheck,
                "{direction:?} {neighbour}"
            );
        }
    }
}
