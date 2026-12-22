//! Potent sulfur (the last deferred class, M11): its state follows the water above and the
//! geyser blocks below.
//!
//! `validBlockState`, run by `getStateForPlacement` and `updateShape`:
//!
//! * the block above is not a water source: `dry`;
//! * the block below is in `#minecraft:causes_continuous_geyser_eruptions` (and its fluid is
//!   empty or a source): `continuous`;
//! * the block below is in `#minecraft:causes_periodic_geyser_eruptions` (same fluid rule):
//!   `erupting` stays, anything else becomes `dormant` (vanilla also resets the block entity's
//!   countdown here; the block entity is not modelled);
//! * otherwise `wet`.
//!
//! A change to `erupting` or `continuous` starts the geyser ([`on_place`]).
//!
//! The geyser itself (the block entity's plume, launches and nausea) is not modelled yet.

use plank_types::BlockPos;

use super::state::{self, get, in_tag, is_water_source, with};
use crate::blocks::sign::play_block_sound;
use crate::world::BlockWorld;
use crate::world::block_events::block_event;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// The state property.
const PROPERTY: &str = "potent_sulfur_state";
/// `minecraft:causes_continuous_geyser_eruptions`.
pub const CAUSES_CONTINUOUS_GEYSER_ERUPTIONS: &str = "minecraft:causes_continuous_geyser_eruptions";
/// `minecraft:causes_periodic_geyser_eruptions`.
pub const CAUSES_PERIODIC_GEYSER_ERUPTIONS: &str = "minecraft:causes_periodic_geyser_eruptions";

/// The state value.
fn value(state: u16) -> Option<&'static str> {
    get(state, PROPERTY)
}

/// `PotentSulfurBlock.onPlace`, on every state change: a state that becomes an erupting or
/// continuous geyser queues its block event, plays the start sound and posts
/// `block_activate`.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let sound = match value(state) {
        Some("erupting") => "minecraft:block.potent_sulfur.geyser_eruption",
        Some("continuous") => "minecraft:block.potent_sulfur.geyser_continuous_eruption",
        _ => return,
    };
    block_event(world, pos, state, 0, 0);
    play_block_sound(world, pos, sound);
    world.post_game_event(
        GameEvent::BLOCK_ACTIVATE,
        block_center(pos),
        &GameEventContext::of_state(state),
    );
}

/// `PotentSulfurBlock.validBlockState`; see the module documentation.
pub fn valid_block_state(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    if !is_water_source(world.state(above)) {
        return with(state, PROPERTY, "dry");
    }
    let below_pos = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let below = world.state(below_pos);
    let source_if_fluid = state::fluid_empty(below) || state::fluid_source(below);
    if in_tag(below, CAUSES_CONTINUOUS_GEYSER_ERUPTIONS) && source_if_fluid {
        return with(state, PROPERTY, "continuous");
    }
    if in_tag(below, CAUSES_PERIODIC_GEYSER_ERUPTIONS) && source_if_fluid {
        return if value(state) == Some("erupting") {
            state
        } else {
            with(state, PROPERTY, "dormant")
        };
    }
    with(state, PROPERTY, "wet")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, props: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(props)
            .unwrap()
    }

    fn at(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn potent() -> u16 {
        s("potent_sulfur")
    }

    #[test]
    fn state_follows_water_and_geyser_tags() {
        let mut world = MemoryWorld::new();
        let pos = at(0, 64, 0);
        let above = at(0, 65, 0);
        let below = at(0, 63, 0);
        // No water above: dry.
        world.put(above, 0);
        assert_eq!(value(valid_block_state(&world, potent(), pos)), Some("dry"));
        // Water above, plain floor: wet.
        world.put(above, s("water"));
        assert_eq!(value(valid_block_state(&world, potent(), pos)), Some("wet"));
        // Magma below (periodic): dormant; an erupting sulfur stays erupting.
        world.put(below, s("magma_block"));
        assert_eq!(
            value(valid_block_state(&world, potent(), pos)),
            Some("dormant")
        );
        let erupting = with(potent(), PROPERTY, "erupting");
        assert_eq!(
            value(valid_block_state(&world, erupting, pos)),
            Some("erupting")
        );
        // Lava below (continuous): continuous.
        world.put(below, s("lava"));
        assert_eq!(
            value(valid_block_state(&world, potent(), pos)),
            Some("continuous")
        );
        // Flowing lava is not a source: wet.
        world.put(below, sw("lava", &[("level", "1")]));
        assert_eq!(value(valid_block_state(&world, potent(), pos)), Some("wet"));
    }
}
