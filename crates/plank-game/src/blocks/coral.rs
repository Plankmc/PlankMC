//! Coral death (design D19, D33; package CA): the scheduled tick of a living coral block,
//! plant, fan or wall fan turns it into its dead variant when it is still dry. The schedules
//! (60 + `nextInt(40)` from the level random, while dry) are
//! [`crate::blocks::families::coral`]'s.
//!
//! "Wet" is that family's [`has_water`]: one of the six neighbours holds water (a source or
//! flowing), or, for plants and fans, the coral itself is waterlogged. A dry coral becomes the
//! default state of its `dead_` block, written with flags 2 (clients only: no neighbour
//! updates, though the neighbours' shapes are updated): plants and fans not waterlogged, wall
//! fans keeping their facing. A coral that got wet again while its tick was pending stays
//! alive. Paper's fade event is not modelled (D2).

use plank_types::BlockPos;

use crate::blocks::families::coral::has_water;
use crate::blocks::families::state::{default_of, get_dir, name, with_bool, with_dir};
use crate::blocks::reactor::{CoralKind, Reactor, reactor};
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;

/// The scheduled tick of a living coral: dead when dry (see the module documentation).
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let Reactor::Coral(kind) = reactor(state) else {
        return;
    };
    if has_water(world.as_dyn(), state, pos) {
        return;
    }
    if let Some(dead) = dead_state(state, kind) {
        world.set_block_default(pos, dead, UpdateFlags::CLIENTS);
    }
}

/// The state a dry living coral `state` of `kind` dies into: its `dead_` block's default
/// state, not waterlogged for plants and fans, with the facing of a wall fan.
pub fn dead_state(state: u16, kind: CoralKind) -> Option<u16> {
    let living = name(state).strip_prefix("minecraft:")?;
    let dead = default_of(&format!("minecraft:dead_{living}"))?;
    Some(match kind {
        CoralKind::Block => dead,
        CoralKind::Plant | CoralKind::Fan => with_bool(dead, "waterlogged", false),
        CoralKind::WallFan => {
            let dry = with_bool(dead, "waterlogged", false);
            get_dir(state, "facing").map_or(dry, |facing| with_dir(dry, "facing", facing))
        }
    })
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::blocks::families::state::{get_bool, with};
    use crate::world::memory::MemoryWorld;
    use crate::world::{Direction, relative};

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const C: BlockPos = BlockPos::new(8, 64, 8);

    /// Every coral shape, dry and wet, by a direct call of the tick: the dry ones die with
    /// flags 2 (one client update, no water left in plants and fans, the wall fan's facing
    /// kept) and draw nothing; a water neighbour (source or flowing) or a waterlogged plant or
    /// fan keeps them alive; dead corals and other blocks do nothing.
    #[test]
    fn coral_dies_dry_lives_wet() {
        let dry = |state: u16| with_bool(state, "waterlogged", false);
        let cases = [
            (s("tube_coral_block"), s("dead_tube_coral_block")),
            (dry(s("brain_coral")), dry(s("dead_brain_coral"))),
            (dry(s("bubble_coral_fan")), dry(s("dead_bubble_coral_fan"))),
            (
                dry(with(s("fire_coral_wall_fan"), "facing", "east")),
                dry(with(s("dead_fire_coral_wall_fan"), "facing", "east")),
            ),
        ];
        for (living, dead) in cases {
            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(8, 63, 8), s("stone"));
            world.put(C, living);
            let random = world.context_ref().random.clone();
            tick(&mut world, living, C);
            assert_eq!(world.state(C), dead, "{}", name(living));
            assert!(!get_bool(world.state(C), "waterlogged"));
            assert_eq!(world.changed(), &[C], "flags 2 send it");
            assert_eq!(world.context_ref().random, random, "the tick draws nothing");

            for (side, water) in [
                (Direction::Up, s("water")),
                (Direction::West, with(s("water"), "level", "3")),
                (Direction::South, s("water")),
            ] {
                let mut world = MemoryWorld::new();
                world.put(C, living);
                world.put(relative(C, side), water);
                tick(&mut world, living, C);
                assert_eq!(world.state(C), living, "{} wet from {side:?}", name(living));
                assert!(world.changed().is_empty());
            }
        }
        for living in [
            s("horn_coral"),
            s("tube_coral_fan"),
            s("brain_coral_wall_fan"),
        ] {
            assert!(get_bool(living, "waterlogged"));
            let mut world = MemoryWorld::new();
            world.put(C, living);
            tick(&mut world, living, C);
            assert_eq!(world.state(C), living, "{} is wet by itself", name(living));
        }
        for other in [
            s("dead_tube_coral_block"),
            dry(s("dead_brain_coral")),
            s("stone"),
        ] {
            let mut world = MemoryWorld::new();
            world.put(C, other);
            tick(&mut world, other, C);
            assert_eq!(world.state(C), other);
        }
    }

    /// End to end through the schedules: a dry plant placed on stone dies between 60 and 99
    /// ticks later (FA's schedule, then this tick); one that is wet again before its tick
    /// lives.
    #[test]
    fn coral_schedule_then_tick_end_to_end() {
        let plant = with_bool(s("tube_coral"), "waterlogged", false);
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(8, 63, 8), s("stone"));
        world.set_block_default(C, plant, UpdateFlags::ALL);
        world.step(59);
        assert_eq!(world.state(C), plant, "the shortest delay is 60");
        world.step(40);
        assert_eq!(
            world.state(C),
            with_bool(s("dead_tube_coral"), "waterlogged", false)
        );

        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(8, 63, 8), s("stone"));
        world.set_block_default(C, plant, UpdateFlags::ALL);
        world.put(BlockPos::new(9, 64, 8), s("water"));
        world.step(100);
        assert_eq!(world.state(C), plant, "wet again before the tick");
    }
}
