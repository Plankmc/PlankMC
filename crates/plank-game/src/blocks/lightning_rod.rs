//! Lightning rods (M11c1 LT, `LightningRodBlock`): the eight copper rods of `#lightning_rods`
//! (unwaxed rods weather like any copper block, [`super::weathering`]).
//!
//! * **Strikes** ([`on_lightning_strike`]): a bolt whose strike position (the block just below
//!   its feet) holds a rod powers it (`setBlockAndUpdate`), updates the block behind its tip
//!   (the block opposite to `facing`), schedules its tick in 8 ticks and plays the electric
//!   spark level event (3002, data the facing axis: 0 x, 1 y, 2 z). Paper asks its redstone
//!   event only when the rod was not powered yet (not modelled: no redstone event in the
//!   hooks). A powered rod struck again is powered again and its tick rescheduled (the
//!   pending tick at the earlier time stays the one that runs).
//! * **Its tick** ([`tick`]): unpowered, then the same neighbour update.
//! * **Signals**: a signal source; 15 to every side while powered, and 15 strongly into the
//!   block its `facing` points away from.
//! * **Placement** ([`on_place`]): a rod placed powered (a structure, a piston) schedules its
//!   tick unless one is pending; its removal while powered updates the block behind it.
//!
//! The point-of-interest search of the weather strikes (decision L6) is the level's
//! ([`crate::world::BlockWorld::lightning_rods_in_square`]); [`scan_rods`] is the default
//! that reads the loaded chunks.

use plank_types::{BlockPos, ChunkPos};
use plank_world::Palette;

use crate::blocks::families::state::{get_bool, get_dir, with_bool};
use crate::redstone::signal::MAX_SIGNAL;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::ticks::{TickKind, has_scheduled_tick, schedule_block_tick};
use crate::world::{BlockWorld, Direction, block_id, relative, updater};

/// `ACTIVATION_TICKS`: how long a struck rod stays powered.
pub const ACTIVATION_TICKS: i32 = 8;
/// `RANGE`: how far the weather strikes look for a rod.
pub const RANGE: i32 = 128;
/// `LevelEvent.PARTICLES_ELECTRIC_SPARK`.
pub const ELECTRIC_SPARK_EVENT: i32 = 3002;

/// Whether `state` is a lightning rod (`#lightning_rods`, the lightning rod point of interest).
/// One flag per state id, built once (the redstone dispatch asks this of every block).
pub fn is_rod(state: u16) -> bool {
    static RODS: std::sync::OnceLock<Vec<bool>> = std::sync::OnceLock::new();
    RODS.get_or_init(|| {
        let count = usize::try_from(plank_data::blocks::STATE_COUNT).unwrap_or(0);
        let mut flags = vec![false; count];
        for block in plank_data::blocks::BLOCKS
            .iter()
            .filter(|block| block.name.ends_with("lightning_rod"))
        {
            let first = usize::from(block.first_state);
            for flag in flags.iter_mut().skip(first).take(block.state_count()) {
                *flag = true;
            }
        }
        flags
    })
    .get(usize::from(state))
    .copied()
    .unwrap_or(false)
}

fn facing(state: u16) -> Direction {
    get_dir(state, "facing").unwrap_or(Direction::Up)
}

/// `Direction.getAxis().ordinal()`.
const fn axis_ordinal(direction: Direction) -> i32 {
    match direction {
        Direction::West | Direction::East => 0,
        Direction::Down | Direction::Up => 1,
        Direction::North | Direction::South => 2,
    }
}

/// `updateNeighbours`: the six-neighbour update of the block behind the rod's tip.
fn update_neighbours(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let behind = relative(pos, facing(state).opposite());
    updater::update_neighbors_at(world, behind, block_id(state), None);
}

/// `onLightningStrike` of the rod `state` at `pos` (see the module documentation).
pub fn on_lightning_strike(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    world.set_block_default(pos, with_bool(state, "powered", true), UpdateFlags::ALL);
    update_neighbours(world, state, pos);
    schedule_block_tick(world, pos, state, ACTIVATION_TICKS);
    world.context().events.push(WorldEvent::LevelEvent {
        event: ELECTRIC_SPARK_EVENT,
        pos,
        data: axis_ordinal(facing(state)),
        global: false,
        except: None,
    });
}

/// The rod's scheduled tick: unpowered, then the neighbour update.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    world.set_block_default(pos, with_bool(state, "powered", false), UpdateFlags::ALL);
    update_neighbours(world, state, pos);
}

/// `onPlace`: a rod placed powered (not replacing a rod of the same block) schedules its tick
/// unless one is pending.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, old_state: u16) {
    if block_id(state) == block_id(old_state) || !get_bool(state, "powered") {
        return;
    }
    if !has_scheduled_tick(world.as_dyn(), TickKind::Block, pos, block_id(state)) {
        schedule_block_tick(world, pos, state, ACTIVATION_TICKS);
    }
}

/// `affectNeighborsAfterRemoval`: a powered rod tells the block behind it.
pub fn affect_neighbors_after_removal(world: &mut dyn BlockWorld, old_state: u16, pos: BlockPos) {
    if get_bool(old_state, "powered") {
        update_neighbours(world, old_state, pos);
    }
}

/// `getSignal`: 15 to every side while powered.
pub fn signal(state: u16) -> i32 {
    if get_bool(state, "powered") {
        MAX_SIGNAL
    } else {
        0
    }
}

/// `getDirectSignal`: 15 while powered, towards `facing` only.
pub fn direct_signal(state: u16, direction: Direction) -> i32 {
    if facing(state) == direction {
        signal(state)
    } else {
        0
    }
}

/// Whether a section palette may hold a rod.
fn palette_may_hold_rod(palette: &Palette) -> bool {
    let rod = |id: &u32| u16::try_from(*id).is_ok_and(is_rod);
    match palette {
        Palette::Single(id) => rod(id),
        Palette::Indirect(ids) => ids.iter().any(rod),
        Palette::Global => true,
    }
}

/// The default [`crate::world::BlockWorld::lightning_rods_in_square`]: the rods of the loaded
/// chunks whose X and Z lie within `radius` of `center`'s, in the sections from
/// `(center.y − radius) >> 4` to `(center.y + radius) >> 4`; chunk rows by z, chunks by x,
/// sections from the bottom, blocks by y, then z, then x.
pub fn scan_rods(world: &dyn BlockWorld, center: BlockPos, radius: i32) -> Vec<BlockPos> {
    let low = |v: i32| v.saturating_sub(radius) >> 4;
    let high = |v: i32| v.saturating_add(radius) >> 4;
    let mut out = Vec::new();
    for cz in low(center.z)..=high(center.z) {
        for cx in low(center.x)..=high(center.x) {
            let Some(chunk) = world.chunk_at(ChunkPos::new(cx, cz)) else {
                continue;
            };
            let first_section = chunk.min_y() >> 4;
            for (index, section) in chunk.sections().iter().enumerate() {
                let section_y = first_section + i32::try_from(index).unwrap_or(0);
                if section_y < low(center.y)
                    || section_y > high(center.y)
                    || !palette_may_hold_rod(section.blocks().palette())
                {
                    continue;
                }
                for y in 0..16_usize {
                    for z in 0..16_usize {
                        for x in 0..16_usize {
                            if !is_rod(section.block(x, y, z)) {
                                continue;
                            }
                            let at = |v: usize| i32::try_from(v).unwrap_or(0);
                            let pos = BlockPos::new(
                                (cx << 4) + at(x),
                                (section_y << 4) + at(y),
                                (cz << 4) + at(z),
                            );
                            if (pos.x - center.x).abs() <= radius
                                && (pos.z - center.z).abs() <= radius
                            {
                                out.push(pos);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::redstone::signal::get_signal;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const ROD: BlockPos = BlockPos::new(8, 65, 8);

    #[test]
    fn rods_are_the_eight_copper_rods() {
        for name in [
            "lightning_rod",
            "exposed_lightning_rod",
            "weathered_lightning_rod",
            "oxidized_lightning_rod",
            "waxed_lightning_rod",
            "waxed_exposed_lightning_rod",
            "waxed_weathered_lightning_rod",
            "waxed_oxidized_lightning_rod",
        ] {
            assert!(is_rod(s(name)), "{name}");
        }
        assert!(!is_rod(s("end_rod")));
        assert!(!is_rod(s("copper_block")));
    }

    /// A strike powers the rod for 8 ticks with the spark event; its signal goes out while
    /// powered.
    #[test]
    fn struck_rod_is_powered_for_eight_ticks() {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(8, 64, 8), s("stone"));
        let rod = s("lightning_rod");
        world.put(ROD, rod);
        on_lightning_strike(&mut world, rod, ROD);
        assert!(get_bool(world.state(ROD), "powered"));
        assert_eq!(get_signal(&world, ROD, Direction::Up), MAX_SIGNAL);
        assert!(world.context_ref().events.events().iter().any(|e| matches!(
            e,
            WorldEvent::LevelEvent {
                event: ELECTRIC_SPARK_EVENT,
                pos: ROD,
                data: 1,
                ..
            }
        )));
        world.step(7);
        assert!(get_bool(world.state(ROD), "powered"), "still powered at 7");
        world.step(1);
        assert!(!get_bool(world.state(ROD), "powered"), "off after 8 ticks");
    }

    #[test]
    fn scan_finds_rods_in_the_square() {
        let mut world = MemoryWorld::new();
        world.put(ROD, s("waxed_lightning_rod"));
        world.put(BlockPos::new(200, 65, 8), s("lightning_rod"));
        assert_eq!(scan_rods(&world, BlockPos::new(0, 64, 0), RANGE), vec![ROD]);
        assert!(scan_rods(&world, BlockPos::new(0, 300, 0), RANGE).is_empty());
    }
}
