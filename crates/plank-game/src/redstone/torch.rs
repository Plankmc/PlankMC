//! Redstone torches and wall torches (M9 design D27, RS §1.7).
//!
//! * Input: a standing torch reads the block it stands on (`hasSignal(below, DOWN)`), a wall
//!   torch its wall (`hasSignal(wall, towards the wall)`).
//! * `neighborChanged`: when `lit` equals the input (the torch must flip) and no tick of the
//!   torch was collected for this game tick ([`will_tick_this_tick`]), a tick in 2.
//! * The tick first drops the level's toggles older than 60 ticks from the front of the burnout
//!   list ([`RedstoneState::torch_toggles`](super::RedstoneState)). A lit, powered torch turns
//!   off (flags 3) and records a toggle; with 8 toggles of this position in the list it burns
//!   out: level event 1502 and a tick in 160 (dropped when one is already scheduled). An unlit,
//!   unpowered torch with fewer than 8 toggles (counted without adding) turns on (flags 3).
//! * `onPlace` (every state change, so every flip) and a removal that is not a piston move:
//!   six-neighbour updates from each of the six neighbours, D U N S W E.
//! * Signal: 15 to every side but the block it hangs on (a standing torch: not to the block
//!   below); strong only to the block above.
//!
//! The burnout list is per level and in memory only (not saved), like vanilla's and Paper's.

use plank_types::BlockPos;

use crate::blocks::families::state::{get_bool, get_dir, with_bool};
use crate::redstone::signal::{MAX_SIGNAL, has_signal};
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::ticks::{TickKind, schedule_block_tick, will_tick_this_tick};
use crate::world::{BlockWorld, Direction, block_id, relative, updater};

/// `TOGGLE_DELAY`: a torch flips 2 ticks after its input changed.
pub const TOGGLE_DELAY: i32 = 2;
/// `RECENT_TOGGLE_TIMER`: toggles older than this many ticks leave the burnout list.
pub const RECENT_TOGGLE_TIMER: i64 = 60;
/// `MAX_RECENT_TOGGLES`: this many recent toggles of one torch burn it out.
pub const MAX_RECENT_TOGGLES: usize = 8;
/// `RESTART_DELAY`: a burnt-out torch looks at its input again after this many ticks.
pub const RESTART_DELAY: i32 = 160;
/// Level event: a torch burnt out (`block.redstone_torch.burnout` and smoke).
pub const LEVEL_EVENT_BURNOUT: i32 = 1502;

/// One recent toggle of a torch (`RedstoneTorchBlock.Toggle`), kept in
/// [`RedstoneState::torch_toggles`](super::RedstoneState) and pruned after 60 ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Toggle {
    /// The torch.
    pub pos: BlockPos,
    /// The game time of the toggle.
    pub when: i64,
}

/// The direction from the torch to the block it reads: below a standing torch, the wall of a
/// wall torch (its `facing` points away from the wall).
fn input_direction(state: u16) -> Direction {
    get_dir(state, "facing").map_or(Direction::Down, Direction::opposite)
}

/// `hasNeighborSignal` of a torch: whether the block it stands or hangs on signals into it.
fn has_input(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let direction = input_direction(state);
    has_signal(world, relative(pos, direction), direction)
}

/// `notifyNeighbors`: a six-neighbour update from each of the six neighbours, D U N S W E.
fn notify_neighbors(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    let block = block_id(state);
    for direction in Direction::ALL {
        updater::update_neighbors_at(world, relative(pos, direction), block, None);
    }
}

/// `onPlace` (redstone torches): every state change, including each flip, tells the
/// neighbours of the six neighbours.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (old_state, moved_by_piston);
    notify_neighbors(world, pos, state);
}

/// `affectNeighborsAfterRemoval` (redstone torches): the same updates as `onPlace`, unless a
/// piston moved it.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    if !moved_by_piston {
        notify_neighbors(world, pos, old_state);
    }
}

/// `neighborChanged` (redstone torches): a torch whose `lit` equals its input schedules its
/// flip in 2 ticks, unless a tick of it already runs this game tick.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (source_block, moved_by_piston);
    if get_bool(state, "lit") == has_input(world.as_dyn(), state, pos)
        && !will_tick_this_tick(world.as_dyn(), TickKind::Block, pos, block_id(state))
    {
        schedule_block_tick(world, pos, state, TOGGLE_DELAY);
    }
}

/// The scheduled block tick (redstone torches); see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let powered = has_input(world.as_dyn(), state, pos);
    let now = world.game_time();
    let toggles = &mut world.context().redstone.torch_toggles;
    let old = toggles
        .iter()
        .take_while(|toggle| now - toggle.when > RECENT_TOGGLE_TIMER)
        .count();
    toggles.drain(..old);
    if get_bool(state, "lit") {
        if powered {
            world.set_block_default(pos, with_bool(state, "lit", false), UpdateFlags::ALL);
            if toggled_too_frequently(world, pos, true) {
                world.context().events.push(WorldEvent::LevelEvent {
                    event: LEVEL_EVENT_BURNOUT,
                    pos,
                    data: 0,
                    global: false,
                    except: None,
                });
                let current = world.state(pos);
                schedule_block_tick(world, pos, current, RESTART_DELAY);
            }
        }
    } else if !powered && !toggled_too_frequently(world, pos, false) {
        world.set_block_default(pos, with_bool(state, "lit", true), UpdateFlags::ALL);
    }
}

/// `isToggledTooFrequently`: records a toggle of `pos` at the current game time when `add`,
/// then whether the list holds at least 8 toggles of `pos`.
fn toggled_too_frequently(world: &mut dyn BlockWorld, pos: BlockPos, add: bool) -> bool {
    let when = world.game_time();
    let toggles = &mut world.context().redstone.torch_toggles;
    if add {
        toggles.push(Toggle { pos, when });
    }
    toggles.iter().filter(|toggle| toggle.pos == pos).count() >= MAX_RECENT_TOGGLES
}

/// `isSignalSource` (redstone torches): always, lit or not.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `getSignal` (redstone torches): 15 while lit towards every receiver but the block the torch
/// stands or hangs on (the receiver at `pos - direction`).
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, pos);
    let towards_support = match get_dir(state, "facing") {
        // A wall torch faces away from its wall: the wall asks with the facing.
        Some(facing) => facing == direction,
        // The block below a standing torch asks upwards.
        None => direction == Direction::Up,
    };
    if get_bool(state, "lit") && !towards_support {
        MAX_SIGNAL
    } else {
        0
    }
}

/// `getDirectSignal` (redstone torches): the weak signal, only towards the block above (asked
/// downwards).
pub fn direct_signal(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    if direction == Direction::Down {
        signal(world, state, pos, direction)
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redstone::interact::testing::{
        level_events, lever_on_side, p, pull, s, stone_floor, sw,
    };
    use crate::world::memory::MemoryWorld;
    use crate::world::ticks::has_scheduled_tick;

    fn lit(world: &MemoryWorld, pos: BlockPos) -> bool {
        get_bool(world.state(pos), "lit")
    }

    #[test]
    fn signals_of_standing_and_wall_torches() {
        let world = MemoryWorld::new();
        let pos = p(0, 1, 0);
        let torch = s("redstone_torch");
        // Weak to every side but the block below (which asks upwards); strong only upwards.
        for direction in Direction::ALL {
            let weak = if direction == Direction::Up { 0 } else { 15 };
            assert_eq!(signal(&world, torch, pos, direction), weak, "{direction:?}");
            let strong = if direction == Direction::Down { 15 } else { 0 };
            assert_eq!(direct_signal(&world, torch, pos, direction), strong);
        }
        let off = with_bool(torch, "lit", false);
        assert!(
            Direction::ALL
                .iter()
                .all(|&d| signal(&world, off, pos, d) == 0)
        );
        assert!(is_signal_source(off));
        // A wall torch facing east hangs on the block to its west, which asks eastwards.
        let wall = sw(
            "redstone_wall_torch",
            &[("facing", "east"), ("lit", "true")],
        );
        for direction in Direction::ALL {
            let weak = if direction == Direction::East { 0 } else { 15 };
            assert_eq!(signal(&world, wall, pos, direction), weak, "{direction:?}");
            let strong = if direction == Direction::Down { 15 } else { 0 };
            assert_eq!(direct_signal(&world, wall, pos, direction), strong);
        }
        assert_eq!(input_direction(wall), Direction::West);
        assert_eq!(input_direction(torch), Direction::Down);
    }

    /// A tower: stone S0 at y 0 with a lever on its side, torch T1 on it, stone S1, torch T2,
    /// stone S2, torch T3. Each torch strongly powers the stone above it, so the torches
    /// alternate; pulling the lever flips them one after another, 2 ticks apart.
    #[test]
    fn torch_tower_two_tick_flips() {
        let mut world = MemoryWorld::new();
        stone_floor(&mut world);
        let torches = [p(0, 1, 0), p(0, 3, 0), p(0, 5, 0)];
        for y in [0, 2, 4] {
            world.put(p(0, y, 0), s("stone"));
        }
        for (i, &pos) in torches.iter().enumerate() {
            world.put(pos, with_bool(s("redstone_torch"), "lit", i % 2 == 0));
        }
        let lever = lever_on_side(&mut world, p(0, 0, 0), Direction::East);
        pull(&mut world, lever);
        // The pull asked T1 to flip in 2 ticks; nothing else is scheduled.
        let torch = block_id(s("redstone_torch"));
        assert!(has_scheduled_tick(
            &world,
            TickKind::Block,
            torches[0],
            torch
        ));
        assert!(!has_scheduled_tick(
            &world,
            TickKind::Block,
            torches[1],
            torch
        ));
        let mut history = Vec::new();
        for _ in 0..7 {
            world.step(1);
            history.push(torches.map(|t| lit(&world, t)));
        }
        assert_eq!(
            history,
            [
                [true, false, true],
                [false, false, true],
                [false, false, true],
                [false, true, true],
                [false, true, true],
                [false, true, false],
                [false, true, false],
            ]
        );
        // Pulling it back flips the tower back the same way.
        pull(&mut world, lever);
        world.step(2);
        assert_eq!(torches.map(|t| lit(&world, t)), [true, true, false]);
        world.step(2);
        assert_eq!(torches.map(|t| lit(&world, t)), [true, false, false]);
        world.step(2);
        assert_eq!(torches.map(|t| lit(&world, t)), [true, false, true]);
        assert!(level_events(&world).is_empty());
    }

    #[test]
    fn wall_torch_reads_its_wall() {
        let mut world = MemoryWorld::new();
        let wall = p(0, 0, 0);
        world.put(wall, s("stone"));
        let torch = p(1, 0, 0);
        world.put(
            torch,
            sw(
                "redstone_wall_torch",
                &[("facing", "east"), ("lit", "true")],
            ),
        );
        let lever = lever_on_side(&mut world, wall, Direction::North);
        pull(&mut world, lever);
        world.step(2);
        assert!(!lit(&world, torch));
        pull(&mut world, lever);
        world.step(1);
        assert!(!lit(&world, torch));
        world.step(1);
        assert!(lit(&world, torch));
    }

    #[test]
    fn no_flip_no_tick() {
        let mut world = MemoryWorld::new();
        world.put(p(0, 0, 0), s("stone"));
        let torch = p(0, 1, 0);
        let state = s("redstone_torch");
        world.put(torch, state);
        // Unpowered and lit: nothing to flip.
        neighbor_changed(&mut world, state, torch, 0, false);
        assert!(!has_scheduled_tick(
            &world,
            TickKind::Block,
            torch,
            block_id(state)
        ));
        // Unlit and unpowered: it must flip.
        let off = with_bool(state, "lit", false);
        world.put(torch, off);
        neighbor_changed(&mut world, off, torch, 0, false);
        assert!(has_scheduled_tick(
            &world,
            TickKind::Block,
            torch,
            block_id(state)
        ));
    }

    /// A lever toggled every 2 ticks makes the torch on its block flip off 8 times within 60
    /// ticks: the 8th turn-off burns it out (level event 1502) and schedules its restart in
    /// 160 ticks; the turn-on attempt in between finds 8 toggles and keeps it off.
    #[test]
    fn burnout_8_in_60_then_1502_and_160_restart() {
        let mut world = MemoryWorld::new();
        let base = p(0, 0, 0);
        let torch = p(0, 1, 0);
        world.put(base, s("stone"));
        world.put(torch, s("redstone_torch"));
        let lever = lever_on_side(&mut world, base, Direction::East);
        let mut offs = Vec::new();
        for cycle in 0..8 {
            pull(&mut world, lever); // on: the torch turns off 2 ticks later
            world.step(2);
            assert!(!lit(&world, torch), "cycle {cycle}");
            offs.push(world.game_time());
            assert_eq!(level_events(&world).is_empty(), cycle < 7, "cycle {cycle}");
            pull(&mut world, lever); // off
            world.step(2);
            assert_eq!(lit(&world, torch), cycle < 7, "cycle {cycle}");
        }
        let burnt_at = offs[7];
        assert_eq!(level_events(&world), [(torch, LEVEL_EVENT_BURNOUT)]);
        // Eight toggles of this torch, all younger than 60 ticks.
        let toggles = &world.context_ref().redstone.torch_toggles;
        assert_eq!(toggles.len(), 8);
        assert!(toggles.iter().all(|t| t.pos == torch));
        assert_eq!(toggles.last().map(|t| t.when), Some(burnt_at));
        assert!(burnt_at - toggles[0].when < RECENT_TOGGLE_TIMER);
        // The restart is the pending tick: it runs 160 ticks after the burnout, when every
        // toggle is older than 60 ticks, and the unpowered torch lights again.
        let now = world.game_time();
        let wait = burnt_at + i64::from(RESTART_DELAY) - now;
        world.step(u32::try_from(wait - 1).unwrap());
        assert!(!lit(&world, torch));
        world.step(1);
        assert!(lit(&world, torch));
        assert!(world.context_ref().redstone.torch_toggles.is_empty());
    }

    #[test]
    fn toggles_older_than_60_are_pruned_from_the_front() {
        let mut world = MemoryWorld::new();
        let other = p(9, 1, 9);
        world.set_game_time(100);
        world.context().redstone.torch_toggles = vec![
            Toggle {
                pos: other,
                when: 39,
            },
            Toggle {
                pos: other,
                when: 40,
            },
            // Out of order on purpose: pruning stops at the first young entry.
            Toggle {
                pos: other,
                when: 10,
            },
        ];
        world.put(p(0, 0, 0), s("stone"));
        let torch = p(0, 1, 0);
        let state = with_bool(s("redstone_torch"), "lit", false);
        world.put(torch, state);
        tick(&mut world, state, torch);
        // 100 - 39 > 60 goes; 100 - 40 = 60 stays, and so does the older entry behind it.
        let whens: Vec<i64> = world
            .context_ref()
            .redstone
            .torch_toggles
            .iter()
            .map(|t| t.when)
            .collect();
        assert_eq!(whens, [40, 10]);
        assert!(lit(&world, torch));
    }
}
