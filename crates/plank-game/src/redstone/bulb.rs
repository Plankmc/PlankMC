//! Copper bulbs, all eight (M9 design D27, RS §1.10): a rising power edge toggles `lit`.
//!
//! `checkAndFlip`, run by `neighborChanged` and by `onPlace` when the block changed (placement,
//! weathering, waxing): when the neighbour signal differs from `powered`, a rising edge flips
//! `lit` and plays `block.copper_bulb.turn_on` or `turn_off` for everyone; then `powered`
//! follows the signal (flags 3). A bulb placed next to power therefore lights at once.

use plank_types::BlockPos;

use super::interact::play_sound;
use crate::blocks::families::state::{get_bool, same_block, with_bool};
use crate::redstone::signal::has_neighbor_signal;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::flags::UpdateFlags;

/// `onPlace` (copper bulbs): a new block checks its power.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    if !same_block(old_state, state) {
        check_and_flip(world, state, pos);
    }
}

/// `neighborChanged` (copper bulbs).
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (source_block, moved_by_piston);
    check_and_flip(world, state, pos);
}

/// `checkAndFlip`; see the module documentation.
pub fn check_and_flip(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let signal = has_neighbor_signal(world.as_dyn(), pos);
    let powered = get_bool(state, "powered");
    if signal == powered {
        return;
    }
    let mut new_state = state;
    if !powered {
        let lit = !get_bool(state, "lit");
        new_state = with_bool(state, "lit", lit);
        let sound = if lit {
            "minecraft:block.copper_bulb.turn_on"
        } else {
            "minecraft:block.copper_bulb.turn_off"
        };
        play_sound(world, pos, sound, SoundSource::Blocks, 1.0, 1.0, None);
    }
    world.set_block_default(
        pos,
        with_bool(new_state, "powered", signal),
        UpdateFlags::ALL,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redstone::interact::testing::{lever_on_side, p, pull, s, set, sound_names};
    use crate::world::Direction;
    use crate::world::memory::MemoryWorld;

    fn lit_powered(world: &MemoryWorld, pos: BlockPos) -> (bool, bool) {
        let state = world.state(pos);
        (get_bool(state, "lit"), get_bool(state, "powered"))
    }

    #[test]
    fn bulb_rising_edge() {
        let mut world = MemoryWorld::new();
        let bulb = p(0, 0, 0);
        set(&mut world, bulb, s("copper_bulb"));
        assert_eq!(lit_powered(&world, bulb), (false, false));
        let lever = lever_on_side(&mut world, bulb, Direction::West);
        // Rising edge: lit flips on, with its sound; falling edge: only `powered` follows.
        pull(&mut world, lever);
        assert_eq!(lit_powered(&world, bulb), (true, true));
        pull(&mut world, lever);
        assert_eq!(lit_powered(&world, bulb), (true, false));
        // The next rising edge turns it off.
        pull(&mut world, lever);
        assert_eq!(lit_powered(&world, bulb), (false, true));
        pull(&mut world, lever);
        assert_eq!(lit_powered(&world, bulb), (false, false));
        assert_eq!(
            sound_names(&world)
                .into_iter()
                .filter(|name| name.contains("copper_bulb"))
                .collect::<Vec<_>>(),
            [
                "minecraft:block.copper_bulb.turn_on",
                "minecraft:block.copper_bulb.turn_off"
            ]
        );
    }

    #[test]
    fn every_bulb_placed_next_to_power_lights_at_once() {
        for name in [
            "copper_bulb",
            "exposed_copper_bulb",
            "weathered_copper_bulb",
            "oxidized_copper_bulb",
            "waxed_copper_bulb",
            "waxed_exposed_copper_bulb",
            "waxed_weathered_copper_bulb",
            "waxed_oxidized_copper_bulb",
        ] {
            let mut world = MemoryWorld::new();
            world.put(p(1, 0, 0), s("redstone_block"));
            let bulb = p(0, 0, 0);
            set(&mut world, bulb, s(name));
            assert_eq!(lit_powered(&world, bulb), (true, true), "{name}");
            // Waxing keeps the state: `onPlace` sees a new block but no edge.
            if !name.starts_with("waxed_") {
                let waxed = with_bool(s(&format!("waxed_{name}")), "lit", true);
                set(&mut world, bulb, with_bool(waxed, "powered", true));
                assert_eq!(lit_powered(&world, bulb), (true, true), "{name}");
            }
        }
    }
}
