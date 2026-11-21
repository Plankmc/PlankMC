//! The hopper's `enabled` state (M9 design D27, RS §1.12): powered hoppers are disabled. A
//! disabled hopper's ticker moves nothing ([`crate::block_entity::hopper`], M9b design D29).
//!
//! `checkPoweredState`, run by `onPlace` when the block changed (so a hopper placed next to
//! power is disabled at once) and by every `neighborChanged`: `enabled` becomes "no neighbour
//! signal", written with flags 2 when it changes.

use plank_types::BlockPos;

use crate::blocks::families::state::{get_bool, same_block, with_bool};
use crate::redstone::signal::has_neighbor_signal;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;

/// `onPlace` (hoppers): a new hopper checks its power.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    if !same_block(old_state, state) {
        check_powered_state(world, state, pos);
    }
}

/// `neighborChanged` (hoppers).
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (source_block, moved_by_piston);
    check_powered_state(world, state, pos);
}

/// `checkPoweredState`: `enabled` is "no neighbour signal" (flags 2).
fn check_powered_state(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let enabled = !has_neighbor_signal(world.as_dyn(), pos);
    if enabled != get_bool(state, "enabled") {
        world.set_block_default(
            pos,
            with_bool(state, "enabled", enabled),
            UpdateFlags::CLIENTS,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redstone::interact::testing::{lever_beside, p, pull, s, set};
    use crate::world::Direction;
    use crate::world::memory::MemoryWorld;

    fn enabled(world: &MemoryWorld, pos: BlockPos) -> bool {
        get_bool(world.state(pos), "enabled")
    }

    #[test]
    fn hopper_enabled() {
        let mut world = MemoryWorld::new();
        let hopper = p(0, 0, 0);
        set(&mut world, hopper, s("hopper"));
        assert!(enabled(&world, hopper));
        assert!(world.block_entity(hopper).is_some());
        let lever = lever_beside(&mut world, hopper, Direction::North);
        pull(&mut world, lever);
        assert!(!enabled(&world, hopper));
        pull(&mut world, lever);
        assert!(enabled(&world, hopper));
        // Placed next to power: disabled by its own `onPlace`, keeping its block entity.
        let powered = p(4, 0, 0);
        world.put(p(5, 0, 0), s("redstone_block"));
        set(&mut world, powered, s("hopper"));
        assert!(!enabled(&world, powered));
        assert!(world.block_entity(powered).is_some());
        // A state change of the same block (its facing) does not re-check.
        world.put(p(5, 0, 0), 0);
        let turned = crate::blocks::families::state::with(world.state(powered), "facing", "east");
        set(&mut world, powered, turned);
        assert!(!enabled(&world, powered));
    }
}
