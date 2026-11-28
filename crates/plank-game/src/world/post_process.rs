//! Chunk post-processing (`LevelChunk.postProcessGeneration`): the positions world generation
//! marked (fluids that must flow, bubble columns, blocks whose shape depends on a neighbour
//! written later) are revisited once, when the chunk first becomes block ticking.
//!
//! For each marked position, in the order given, with the state read once at the start:
//!
//! * a position holding a fluid runs that fluid's tick at once ([`BlockBehaviour::fluid_tick`]),
//!   which spreads or settles it and schedules the follow-up fluid ticks;
//! * a liquid block then runs its block tick (the bubble column check); any other block is
//!   given a shape update from each of its six neighbours in [`UPDATE_SHAPE_ORDER`]
//!   (`Block.updateFromNeighbourShapes`), and the result replaces it when it differs, with
//!   `INVISIBLE | KNOWN_SHAPE | SKIP_BLOCK_ENTITY_SIDE_EFFECTS` (vanilla's flags 276: clients
//!   get the finished chunk, and no further neighbour updates follow).
//!
//! [`BlockBehaviour::fluid_tick`]: crate::blocks::BlockBehaviour::fluid_tick

use plank_types::BlockPos;

use super::flags::{UPDATE_LIMIT, UpdateFlags};
use super::{BlockWorld, UPDATE_SHAPE_ORDER, relative};
use crate::blocks::shape_update::ShapeUpdate;
use crate::fluids::EMPTY;
use crate::fluids::state::{fluid_type, is_liquid_block};

/// The flags vanilla writes post-processed blocks with (276).
const POST_PROCESS_FLAGS: UpdateFlags = UpdateFlags(
    UpdateFlags::INVISIBLE.0
        | UpdateFlags::KNOWN_SHAPE.0
        | UpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS.0,
);

/// Post-processes `positions` in order (see the module documentation).
pub fn post_process(world: &mut dyn BlockWorld, positions: &[BlockPos]) {
    for &pos in positions {
        post_process_position(world, pos);
    }
}

fn post_process_position(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    let behaviour = world.behaviour();
    let fluid = fluid_type(state);
    if fluid != EMPTY {
        behaviour.fluid_tick(world, pos, state, fluid);
    }
    if is_liquid_block(state) {
        behaviour.tick(world, state, pos);
        return;
    }
    let mut updated = state;
    for direction in UPDATE_SHAPE_ORDER {
        let neighbor_pos = relative(pos, direction);
        let update = ShapeUpdate {
            pos,
            state: updated,
            direction,
            neighbor_pos,
            neighbor_state: world.state(neighbor_pos),
        };
        updated = behaviour.update_shape(world, &update);
    }
    if updated != state {
        world.set_block(pos, updated, POST_PROCESS_FLAGS, UPDATE_LIMIT);
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};

    use super::*;
    use crate::fluids::{FLOWING_WATER, WATER};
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

    const P: BlockPos = BlockPos::new(0, 64, 0);

    #[test]
    fn marked_water_over_air_flows_down_at_once() {
        let mut world = MemoryWorld::new();
        world.put(P, s("water"));
        post_process(&mut world, &[P]);
        // The source spreads: the cell below becomes falling water and sides get flowing water.
        let below = world.state(relative(P, crate::world::Direction::Down));
        assert_ne!(below, 0, "water fell into the air below");
        assert_eq!(fluid_type(below), FLOWING_WATER);
        assert!(has_scheduled_tick(
            &world,
            TickKind::Fluid,
            relative(P, crate::world::Direction::Down),
            FLOWING_WATER
        ));
        assert_eq!(world.state(P), s("water"), "the source stays");
    }

    #[test]
    fn marked_water_inside_stone_does_nothing() {
        let mut world = MemoryWorld::new();
        for direction in UPDATE_SHAPE_ORDER {
            world.put(relative(P, direction), s("stone"));
        }
        world.put(P, s("water"));
        post_process(&mut world, &[P]);
        for direction in UPDATE_SHAPE_ORDER {
            assert_eq!(world.state(relative(P, direction)), s("stone"));
        }
        assert!(!has_scheduled_tick(&world, TickKind::Fluid, P, WATER));
    }

    #[test]
    fn a_marked_water_source_over_magma_builds_the_bubble_column_check() {
        let mut world = MemoryWorld::new();
        let below = relative(P, crate::world::Direction::Down);
        world.put(below, s("magma_block"));
        world.put(P, s("water"));
        post_process(&mut world, &[P]);
        // `LiquidBlock.tick` runs at once: the column forms above the magma, in the water.
        assert_eq!(world.state(P), sw("bubble_column", &[("drag", "true")]));
    }

    #[test]
    fn a_marked_block_takes_its_shape_from_the_neighbours() {
        // A fence next to another fence connects after post-processing.
        let mut world = MemoryWorld::new();
        let east = relative(P, crate::world::Direction::East);
        world.put(P, s("oak_fence"));
        world.put(east, s("oak_fence"));
        post_process(&mut world, &[P]);
        assert_eq!(world.state(P), sw("oak_fence", &[("east", "true")]));
        // The neighbour was not marked: it stays as it was.
        assert_eq!(world.state(east), s("oak_fence"));
    }

    #[test]
    fn a_marked_block_without_shape_changes_stays() {
        let mut world = MemoryWorld::new();
        world.put(P, s("stone"));
        post_process(&mut world, &[P]);
        assert_eq!(world.state(P), s("stone"));
        assert!(world.changed().is_empty());
    }
}
