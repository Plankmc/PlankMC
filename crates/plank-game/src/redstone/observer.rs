//! Observers (`ObserverBlock`, M9 design D28, RS §1.9): properties `facing` (towards the
//! observed block) and `powered`; the output goes out of the back (`pos − facing`), 15 weak
//! and strong while powered. An observer is never a conductor (the probe's flag).
//!
//! * Detection: a shape update from the observed side while unpowered schedules a tick in 2
//!   (normal priority) unless one is pending. Any state change of the observed block that
//!   sends shape updates triggers it, as does `updateFromNeighbourShapes` when a moved block
//!   lands next to it.
//! * The tick: powered → unpowered; unpowered → powered and a tick in 2 (both flags 2); then
//!   the back block is updated (a neighbour update, then a six-neighbour update around it
//!   except the face back towards the observer). One pulse is 2 ticks on.
//! * Moved observers: an observer that arrives (a new block at the position) powered with no
//!   tick pending — moved while powered — is written unpowered with flags 18 and updates its
//!   back; an observer removed (also by a piston) while powered with its tick pending updates
//!   its back as if unpowered. Neither rule looks at the piston flag.

use plank_types::BlockPos;

use super::diode;
use crate::blocks::families::state::{same_block, with_bool, with_dir};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::flags::UpdateFlags;
use crate::world::ticks::TickPriority;
use crate::world::{BlockWorld, Direction, block_id};

/// The observer's tick delay (on, then off).
pub const DELAY: i32 = 2;

/// The strongest output.
const OUTPUT: i32 = 15;

/// Flags of the "arrived powered" write: clients and known shape (18).
const ARRIVED_FLAGS: UpdateFlags = UpdateFlags(18);

/// `getStateForPlacement` (observers); `state` is the default state, fitted to water: facing
/// where the player looks, so the back (the output) is towards the player.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = world;
    Some(with_dir(
        state,
        "facing",
        context.nearest_looking_direction(),
    ))
}

/// `updateShape` (observers): a change on the observed side while unpowered starts the
/// signal; the state is kept.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    if diode::facing(state) == update.direction && !diode::powered(state) {
        start_signal(world, state, update.pos);
    }
    state
}

/// `startSignal`: a tick in 2 unless one is pending.
fn start_signal(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if !diode::has_scheduled_tick(world.as_dyn(), state, pos) {
        diode::schedule(world, state, pos, DELAY, TickPriority::Normal);
    }
}

/// `updateNeighborsInFront` (the observer's back): see
/// [`diode::update_neighbors_in_front`].
fn update_back(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    diode::update_neighbors_in_front(world, pos, diode::facing(state), block_id(state));
}

/// `onPlace` (observers): an observer that arrives powered (a new block at `pos`) with no tick
/// pending is written unpowered (flags 18) and updates its back.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    if same_block(state, old_state)
        || !diode::powered(state)
        || diode::has_scheduled_tick(world.as_dyn(), state, pos)
    {
        return;
    }
    let unpowered = with_bool(state, "powered", false);
    world.set_block_default(pos, unpowered, ARRIVED_FLAGS);
    update_back(world, unpowered, pos);
}

/// `affectNeighborsAfterRemoval` (observers, moved by a piston or not): a powered observer
/// with its tick pending updates its back.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    if diode::powered(old_state) && diode::has_scheduled_tick(world.as_dyn(), old_state, pos) {
        update_back(world, with_bool(old_state, "powered", false), pos);
    }
}

/// The scheduled block tick (observers): flip `powered` (flags 2; turning on schedules the
/// turn off in 2), then update the back.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if diode::powered(state) {
        world.set_block_default(
            pos,
            with_bool(state, "powered", false),
            UpdateFlags::CLIENTS,
        );
    } else {
        world.set_block_default(pos, with_bool(state, "powered", true), UpdateFlags::CLIENTS);
        diode::schedule(world, state, pos, DELAY, TickPriority::Normal);
    }
    update_back(world, state, pos);
}

/// `isSignalSource` (observers): always.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `getSignal` (observers): 15 out of the back while powered.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, pos);
    diode::signal_towards(state, direction, OUTPUT)
}

/// `getDirectSignal` (observers): the same as [`signal`].
pub fn direct_signal(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    signal(world, state, pos, direction)
}

/// Whether redstone wire connects to this block from `direction` (`shouldConnectTo`,
/// observers): only a wire behind it, looking along `facing`.
pub fn wire_connects(state: u16, direction: Option<Direction>) -> bool {
    direction == Some(diode::facing(state))
}

#[cfg(test)]
mod tests {
    use plank_items::{ItemId, ItemStack};
    use plank_types::{BlockPos, GameMode, Vec3};

    use super::super::diode::testing::{Traced, pending, state};
    use super::*;
    use crate::blocks::families::state::get;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place::place_block_item;
    use crate::interaction::place_context::{Hand, Hit, Placer};
    use crate::world::memory::MemoryWorld;
    use crate::world::{relative, remove_block};

    const Y: i32 = 64;

    fn p(x: i32, z: i32) -> BlockPos {
        BlockPos::new(x, Y, z)
    }

    fn observer(facing: &str, powered: bool) -> u16 {
        state(
            "observer",
            &[
                ("facing", facing),
                ("powered", if powered { "true" } else { "false" }),
            ],
        )
    }

    fn powered(world: &MemoryWorld, pos: BlockPos) -> bool {
        diode::powered(world.state(pos))
    }

    #[test]
    fn observer_pulse_two_on_two_off() {
        let traced = Traced::leak();
        let mut world = MemoryWorld::with_behaviour(traced);
        // Facing east: it watches (1, 0) and outputs west, to (-1, 0).
        let at = p(0, 0);
        let back = p(-1, 0);
        world.put(at, observer("east", false));
        // The watched block changes (with shape updates) at game time 0.
        assert!(world.set_block_default(p(1, 0), state("stone", &[]), UpdateFlags::ALL));
        assert_eq!(pending(&world, at), Some((2, TickPriority::Normal as i32)));
        traced.take();
        let mut trace = Vec::new();
        for _ in 0..6 {
            world.step(1);
            trace.push((powered(&world, at), traced.heard_at(back)));
        }
        // Off at 1, on at 2 and 3 (the back updated at 2), off again at 4 (updated again).
        assert_eq!(
            trace,
            [
                (false, 0),
                (true, 1),
                (true, 0),
                (false, 1),
                (false, 0),
                (false, 0)
            ]
        );
        // The back block: weak and strong 15 while powered, towards the back only.
        let on = observer("east", true);
        for direction in Direction::ALL {
            let expected = if direction == Direction::East { 15 } else { 0 };
            assert_eq!(signal(&world, on, at, direction), expected);
            assert_eq!(direct_signal(&world, on, at, direction), expected);
        }
        assert!(is_signal_source(on));
        assert!(wire_connects(on, Some(Direction::East)));
        assert!(!wire_connects(on, Some(Direction::West)));
        assert!(!wire_connects(on, None));
    }

    #[test]
    fn observer_ignores_other_sides_and_pending_ticks() {
        let mut world = MemoryWorld::new();
        let at = p(0, 0);
        world.put(at, observer("east", false));
        // A change beside or behind it: nothing.
        for side in [p(0, 1), p(0, -1), p(-1, 0), relative(at, Direction::Up)] {
            assert!(world.set_block_default(side, state("stone", &[]), UpdateFlags::ALL));
        }
        assert_eq!(pending(&world, at), None);
        // A change without shape updates (known shape): nothing.
        assert!(world.set_block_default(
            p(1, 0),
            state("stone", &[]),
            UpdateFlags::ALL | UpdateFlags::KNOWN_SHAPE
        ));
        assert_eq!(pending(&world, at), None);
        // Two changes in a row keep the first tick.
        assert!(world.set_block_default(p(1, 0), state("dirt", &[]), UpdateFlags::ALL));
        world.step(1);
        assert!(world.set_block_default(p(1, 0), state("granite", &[]), UpdateFlags::ALL));
        assert_eq!(pending(&world, at), Some((2, TickPriority::Normal as i32)));
        // While powered, a change is not seen.
        world.step(1);
        assert!(powered(&world, at));
        assert!(world.set_block_default(p(1, 0), state("stone", &[]), UpdateFlags::ALL));
        world.step(2);
        assert!(!powered(&world, at));
        assert_eq!(pending(&world, at), None);
    }

    #[test]
    fn observer_moved_rules() {
        let traced = Traced::leak();
        let mut world = MemoryWorld::with_behaviour(traced);
        let at = p(0, 0);
        let back = p(-1, 0);
        // Arriving powered with no tick pending (moved while powered; the piston flag makes no
        // difference): written unpowered with flags 18, its back updated once.
        for moved in [false, true] {
            world.put(at, 0);
            let mut flags = UpdateFlags::ALL;
            if moved {
                flags |= UpdateFlags::MOVE_BY_PISTON;
            }
            traced.take();
            assert!(world.set_block_default(at, observer("east", true), flags));
            assert_eq!(world.state(at), observer("east", false), "moved {moved}");
            assert_eq!(pending(&world, at), None);
            assert_eq!(traced.heard_at(back), 1, "moved {moved}");
        }
        // With its tick pending, it stays powered.
        world.put(at, 0);
        diode::schedule(
            &mut world,
            observer("east", true),
            at,
            2,
            TickPriority::Normal,
        );
        assert!(world.set_block_default(at, observer("east", true), UpdateFlags::ALL));
        assert!(powered(&world, at));
        // A powered observer that only changes state (facing) is not a new block: it stays.
        world.put(p(0, 3), observer("north", true));
        assert!(world.set_block_default(p(0, 3), observer("east", true), UpdateFlags::ALL));
        assert_eq!(world.state(p(0, 3)), observer("east", true));
        // Placed normally it is unpowered and does nothing.
        world.put(p(0, 6), 0);
        traced.take();
        assert!(world.set_block_default(p(0, 6), observer("east", false), UpdateFlags::ALL));
        assert_eq!(
            traced.heard_at(p(-1, 6)),
            1,
            "the six-neighbour update only"
        );

        // Removal while powered with the tick pending (by a piston or not): the back is
        // updated as if unpowered, then by the removal's own six-neighbour update.
        for (z, moved) in [(9, false), (12, true)] {
            let pos = p(0, z);
            world.put(pos, observer("east", true));
            diode::schedule(
                &mut world,
                observer("east", true),
                pos,
                2,
                TickPriority::Normal,
            );
            traced.take();
            assert!(remove_block(&mut world, pos, moved));
            assert_eq!(traced.heard_at(p(-1, z)), 2, "moved {moved}");
        }
        // Powered without a pending tick, or unpowered with one: only the removal's update.
        let pos = p(0, 15);
        world.put(pos, observer("east", true));
        traced.take();
        assert!(remove_block(&mut world, pos, false));
        assert_eq!(traced.heard_at(p(-1, 15)), 1);
        let pos = p(0, 18);
        world.put(pos, observer("east", false));
        diode::schedule(
            &mut world,
            observer("east", false),
            pos,
            2,
            TickPriority::Normal,
        );
        traced.take();
        assert!(remove_block(&mut world, pos, false));
        assert_eq!(traced.heard_at(p(-1, 18)), 1);
    }

    #[test]
    fn placed_facing_where_the_player_looks() {
        // Looking down (pitch 90): facing down, the output up. Looking west (yaw 90, level):
        // facing west, the output east, towards the player.
        for (x, yaw, pitch, facing) in [(0, 0.0, 90.0, "down"), (4, 90.0, 0.0, "west")] {
            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(x, Y - 1, 0), state("stone", &[]));
            let who = Placer {
                entity_id: 7,
                uuid: 0xAB,
                mode: GameMode::Creative,
                yaw,
                pitch,
                eyes: Vec3::new(f64::from(x) + 3.5, f64::from(Y) + 1.62, 0.5),
                feet: Vec3::new(f64::from(x) + 3.5, f64::from(Y), 0.5),
                secondary_use: false,
                op_level: 0,
            };
            let mut stack = ItemStack::of(ItemId::from_name("minecraft:observer").unwrap(), 1);
            let hit = Hit {
                pos: BlockPos::new(x, Y - 1, 0),
                face: Direction::Up,
                location: Vec3::new(f64::from(x) + 0.5, f64::from(Y), 0.5),
                inside: false,
            };
            place_block_item(
                &mut world,
                &who,
                Hand::Main,
                &mut stack,
                hit,
                &mut SignEditors::new(),
                true,
            );
            let placed = world.state(p(x, 0));
            assert_eq!(get(placed, "facing"), Some(facing));
            assert_eq!(get(placed, "powered"), Some("false"));
        }
    }
}
