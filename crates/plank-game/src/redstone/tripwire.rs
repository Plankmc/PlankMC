//! Tripwire strings, tripwire hooks and entities (M10 design D39): any entity not ignoring
//! block triggers powers the string, and the hooks arm and fire. The visual part (connections,
//! the hook's wall) is M9's [`crate::blocks::families::tier2_tripwire`]; the arming logic
//! (`TripWireHookBlock.calculateState`) and the string's source updates are here.
//!
//! **String.** `entityInside` of an unpowered string checks the entity alone, but only when
//! no tick of the string is pending: a release schedules a one-tick pause, during which a
//! crossing is ignored. The scheduled re-check of a powered string queries the string's shape
//! box. A change of `powered` is written with flags 3 and the hooks are told (`updateSource`:
//! south, then west, up to 41 blocks along strings, the first hook facing back); a powered
//! string re-checks in 10 ticks, a released one once after 1 tick. A placed string (a new
//! block) and a removed one (not by a piston, as if powered) update their source too.
//!
//! **Hook** (`calculateState(destroying, canUpdate, wireSource, wireSourceState)`): the line
//! of up to 41 blocks in front of the hook is scanned for strings until the first hook; the
//! hook is attached when every block before a facing hook (more than one block away) is a
//! string (not disarmed at the source), and powered when attached and a string that is not
//! disarmed is powered. The receiving hook is written (flags 3) and its neighbours told, then
//! the sounds of both, then the hook itself (flags 3, its neighbours told when `canUpdate`,
//! and only while the source position still holds a hook: Paper's placement validation,
//! `skip-tripwire-hook-placement-validation` being off by default);
//! when the attachment changed every string of the line gets `attached` (flags 3). A hook
//! told by its source string re-checks in 10 ticks. Hooks are signal sources: 15 when
//! powered, strongly into the wall. Presses, releases and (de)attachments post game events.
//!
//! Who ignores block triggers: see [`crate::redstone::plate`].

use plank_data::shapes::Aabb;
use plank_types::BlockPos;

use super::plate::{at_block, triggering_entities, triggers_blocks};
use crate::blocks::families::state::{get_bool, get_dir, name, with_bool, with_dir};
use crate::entity::EntityRef;
use crate::entity::index::IndexEntry;
use crate::entity::physics::inside::InsideEffectCollector;
use crate::loot::random::RandomSource;
use crate::redstone::interact::play_sound;
use crate::redstone::signal::MAX_SIGNAL;
use crate::world::events::SoundSource;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::ticks::{TickKind, has_scheduled_tick, schedule_block_tick};
use crate::world::{BlockWorld, Direction, block_id, updater};

const TRIPWIRE: &str = "minecraft:tripwire";
const HOOK: &str = "minecraft:tripwire_hook";

/// The longest line a hook scans (`WIRE_DIST_MAX`): blocks 1 to 41.
const WIRE_DIST_MAX: i32 = 42;

/// The re-check delay of a powered string and of a hook told by its source (`RECHECK_PERIOD`).
pub const RECHECK_PERIOD: i32 = 10;

/// Whether `state` is a tripwire hook.
pub fn is_hook(state: u16) -> bool {
    name(state) == HOOK
}

/// Whether `state` is a tripwire string.
pub fn is_string(state: u16) -> bool {
    name(state) == TRIPWIRE
}

/// `pos` moved `distance` blocks towards `direction`.
fn offset(pos: BlockPos, direction: Direction, distance: i32) -> BlockPos {
    let (dx, dy, dz) = match direction {
        Direction::Down => (0, -1, 0),
        Direction::Up => (0, 1, 0),
        Direction::North => (0, 0, -1),
        Direction::South => (0, 0, 1),
        Direction::West => (-1, 0, 0),
        Direction::East => (1, 0, 0),
    };
    BlockPos::new(
        pos.x + dx * distance,
        pos.y + dy * distance,
        pos.z + dz * distance,
    )
}

/// The bounds of the string's outline shape (`getShape(level, pos).bounds()`).
fn shape_bounds(state: u16) -> Aabb {
    let shape = plank_data::physics::state(state).map_or(&[][..], |p| p.outline_shape());
    shape.iter().fold(
        [
            f64::INFINITY,
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ],
        |acc, b| {
            [
                acc[0].min(b[0]),
                acc[1].min(b[1]),
                acc[2].min(b[2]),
                acc[3].max(b[3]),
                acc[4].max(b[4]),
                acc[5].max(b[5]),
            ]
        },
    )
}

/// The index entry of an entity a block hook names.
const fn entry_of(entity: EntityRef) -> IndexEntry {
    match entity {
        EntityRef::Stored(id) => IndexEntry::Entity(id),
        EntityRef::Player(id) => IndexEntry::Player(id),
    }
}

/// `TripWireBlock.entityInside`: an unpowered string checks the entity inside, unless a tick
/// of the string is pending (the one-tick pause after a release).
pub fn entity_inside(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    entity: EntityRef,
    collector: &mut InsideEffectCollector,
) {
    let _ = collector;
    if !get_bool(state, "powered")
        && !has_scheduled_tick(world.as_dyn(), TickKind::Block, pos, block_id(state))
    {
        let pressed = triggers_blocks(world.as_dyn(), entry_of(entity));
        check_pressed(world, pos, pressed);
    }
}

/// `TripWireBlock.tick`: the scheduled re-check of a powered string (its shape box queried).
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = state;
    let current = world.state(pos);
    if is_string(current) && get_bool(current, "powered") {
        let aabb = at_block(&shape_bounds(current), pos);
        let pressed = !triggering_entities(world.as_dyn(), &aabb, |_| true).is_empty();
        check_pressed(world, pos, pressed);
    }
}

/// `TripWireBlock.checkPressed` with whether an entity that does not ignore block triggers is
/// on the string.
fn check_pressed(world: &mut dyn BlockWorld, pos: BlockPos, pressed: bool) {
    let mut state = world.state(pos);
    if !is_string(state) {
        return;
    }
    let was_pressed = get_bool(state, "powered");
    if pressed != was_pressed {
        state = with_bool(state, "powered", pressed);
        world.set_block_default(pos, state, UpdateFlags::ALL);
        update_source(world, pos, state);
    }
    if pressed {
        schedule_block_tick(world, pos, state, RECHECK_PERIOD);
    } else if was_pressed {
        schedule_block_tick(world, pos, state, 1);
    }
}

/// `TripWireBlock.updateSource`: south, then west, the first hook facing back along strings
/// recalculates with this string (`state`) as its source.
pub fn update_source(world: &mut dyn BlockWorld, string_pos: BlockPos, source_state: u16) {
    for side in [Direction::South, Direction::West] {
        // The first block past the run of strings in this direction, reached in step
        // order. The other side is scanned only after this side is settled, because
        // telling a hook can change the world the next scan reads.
        let first_non_string = (1..WIRE_DIST_MAX).find_map(|steps_out| {
            let probed_pos = offset(string_pos, side, steps_out);
            let probed_state = world.state(probed_pos);
            if is_string(probed_state) {
                None
            } else {
                Some((probed_pos, probed_state, steps_out))
            }
        });
        if let Some((hook_pos, hook_state, distance)) = first_non_string
            && is_hook(hook_state)
            && get_dir(hook_state, "facing") == Some(side.opposite())
        {
            calculate_state(
                world,
                hook_pos,
                hook_state,
                false,
                true,
                distance,
                Some(source_state),
            );
        }
    }
}

/// `TripWireBlock.onPlace`: a new string tells its hooks.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, old_state: u16) {
    if !is_string(old_state) {
        update_source(world, pos, state);
    }
}

/// `TripWireBlock.affectNeighborsAfterRemoval`: a removed string (not by a piston) tells its
/// hooks as if it were powered.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    if !moved_by_piston {
        update_source(world, pos, with_bool(old_state, "powered", true));
    }
}

/// `TripWireHookBlock.calculateState`; see the module documentation. `wire_source` is the
/// distance of the string that asked (−1 for none), `wire_source_state` its state.
#[allow(
    clippy::too_many_lines,
    clippy::fn_params_excessive_bools,
    reason = "vanilla's calculateState, step by step"
)]
pub fn calculate_state(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    being_destroyed: bool,
    can_update: bool,
    wire_source: i32,
    wire_source_state: Option<u16>,
) {
    let Some(direction) = get_dir(state, "facing") else {
        return;
    };
    let was_attached = get_bool(state, "attached");
    let was_powered = get_bool(state, "powered");
    let mut attached = !being_destroyed;
    let mut powered = false;
    let mut receiver = 0;
    let mut wires: [Option<u16>; WIRE_DIST_MAX as usize] = [None; WIRE_DIST_MAX as usize];
    for i in 1..WIRE_DIST_MAX {
        let test_pos = offset(pos, direction, i);
        let mut test = world.state(test_pos);
        if is_hook(test) {
            if get_dir(test, "facing") == Some(direction.opposite()) {
                receiver = i;
            }
            break;
        }
        let index = usize::try_from(i).unwrap_or(0);
        if !is_string(test) && i != wire_source {
            wires[index] = None;
            attached = false;
        } else {
            if i == wire_source {
                test = wire_source_state.unwrap_or(test);
            }
            let armed = !get_bool(test, "disarmed");
            powered |= armed && get_bool(test, "powered");
            wires[index] = Some(test);
            if i == wire_source {
                schedule_block_tick(world, pos, state, RECHECK_PERIOD);
                attached &= armed;
            }
        }
    }
    attached &= receiver > 1;
    powered &= attached;
    let hook = plank_data::blocks::default_state(HOOK).unwrap_or(state);
    let fresh = with_bool(with_bool(hook, "attached", attached), "powered", powered);
    if receiver > 0 {
        let receiver_pos = offset(pos, direction, receiver);
        let opposite = direction.opposite();
        world.set_block_default(
            receiver_pos,
            with_dir(fresh, "facing", opposite),
            UpdateFlags::ALL,
        );
        notify_neighbors(world, fresh, receiver_pos, opposite);
        emit_state(
            world,
            receiver_pos,
            (attached, powered),
            (was_attached, was_powered),
        );
    }
    emit_state(world, pos, (attached, powered), (was_attached, was_powered));
    if !being_destroyed {
        // Paper's placement validation (on by default): the hook state is written back only
        // when the position still holds a tripwire hook, so a hook removed while this call
        // ran (the receiver update above sends neighbour updates first) is not resurrected.
        if is_hook(world.state(pos)) {
            world.set_block_default(pos, with_dir(fresh, "facing", direction), UpdateFlags::ALL);
        }
        if can_update {
            notify_neighbors(world, fresh, pos, direction);
        }
    }
    if was_attached != attached {
        for i in 1..receiver {
            let wire_pos = offset(pos, direction, i);
            let Some(wire) = wires[usize::try_from(i).unwrap_or(0)] else {
                continue;
            };
            let now = world.state(wire_pos);
            if is_string(now) || is_hook(now) {
                world.set_block_default(
                    wire_pos,
                    with_bool(wire, "attached", attached),
                    UpdateFlags::ALL,
                );
            }
        }
    }
}

/// `TripWireHookBlock.emitState`: the click, attach and detach sounds (volume 0.4), then the
/// matching game event.
fn emit_state(
    world: &mut dyn BlockWorld,
    hook_pos: BlockPos,
    (armed_now, firing_now): (bool, bool),
    (armed_before, firing_before): (bool, bool),
) {
    // The transition table, top row first: where several transitions coincide the
    // earliest row wins, and only the detach row draws a pitch random.
    let (click_name, click_pitch, posted_event) =
        match (firing_now, firing_before, armed_now, armed_before) {
            (true, false, _, _) => (
                "minecraft:block.tripwire.click_on",
                0.6,
                GameEvent::BLOCK_ACTIVATE,
            ),
            (false, true, _, _) => (
                "minecraft:block.tripwire.click_off",
                0.5,
                GameEvent::BLOCK_DEACTIVATE,
            ),
            (_, _, true, false) => (
                "minecraft:block.tripwire.attach",
                0.7,
                GameEvent::BLOCK_ATTACH,
            ),
            (_, _, false, true) => {
                let random_draw = world.context().random.next_float();
                (
                    "minecraft:block.tripwire.detach",
                    1.2 / (random_draw * 0.2 + 0.9),
                    GameEvent::BLOCK_DETACH,
                )
            }
            _ => return,
        };
    play_sound(
        world,
        hook_pos,
        click_name,
        SoundSource::Blocks,
        0.4,
        click_pitch,
        None,
    );
    world.post_game_event(
        posted_event,
        block_center(hook_pos),
        &GameEventContext::default(),
    );
}

/// `TripWireHookBlock.notifyNeighbors`: six-neighbour updates around the hook, then around its
/// wall (`facing` points away from the wall).
fn notify_neighbors(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, facing: Direction) {
    let block = block_id(state);
    updater::update_neighbors_at(world, pos, block, None);
    updater::update_neighbors_at(world, offset(pos, facing.opposite(), 1), block, None);
}

/// `TripWireHookBlock.tick`: the re-check after a string told the hook.
pub fn hook_tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    calculate_state(world, pos, state, false, true, -1, None);
}

/// `TripWireHookBlock.setPlacedBy`: a placed hook arms when its line is complete.
pub fn hook_set_placed_by(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    calculate_state(world, pos, state, false, false, -1, None);
}

/// `TripWireHookBlock.affectNeighborsAfterRemoval`: a removed attached or powered hook (not by
/// a piston) disarms the line; a powered one tells its neighbours and its wall.
pub fn hook_affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    if moved_by_piston {
        return;
    }
    let attached = get_bool(old_state, "attached");
    let powered = get_bool(old_state, "powered");
    if attached || powered {
        calculate_state(world, pos, old_state, true, false, -1, None);
    }
    if powered && let Some(facing) = get_dir(old_state, "facing") {
        notify_neighbors(world, old_state, pos, facing);
    }
}

/// `TripWireHookBlock.isSignalSource`: always.
pub fn hook_is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `TripWireHookBlock.getSignal`: 15 when powered.
pub fn hook_signal(state: u16, direction: Direction) -> i32 {
    let _ = direction;
    if get_bool(state, "powered") {
        MAX_SIGNAL
    } else {
        0
    }
}

/// `TripWireHookBlock.getDirectSignal`: 15 into the wall when powered.
pub fn hook_direct_signal(state: u16, direction: Direction) -> i32 {
    if get_bool(state, "powered") && get_dir(state, "facing") == Some(direction) {
        MAX_SIGNAL
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::redstone::interact::testing::{clear_events, p, s, sound_names, sounds, sw};
    use crate::redstone::plate::tests::item_at;
    use crate::world::memory::MemoryWorld;

    /// Two hooks facing each other along X with `len` strings between them, the hooks on
    /// stone walls; returns the world and the hooks' positions (west, east).
    fn line(len: i32) -> (MemoryWorld, BlockPos, BlockPos) {
        let mut world = MemoryWorld::new();
        let west = p(0, 64, 0);
        let east = p(len + 1, 64, 0);
        for x in -1..=len + 2 {
            world.put(p(x, 63, 0), s("stone"));
        }
        world.put(p(-1, 64, 0), s("stone"));
        world.put(p(len + 2, 64, 0), s("stone"));
        world.put(west, sw("tripwire_hook", &[("facing", "east")]));
        world.put(east, sw("tripwire_hook", &[("facing", "west")]));
        for x in 1..=len {
            world.put(
                p(x, 64, 0),
                sw("tripwire", &[("east", "true"), ("west", "true")]),
            );
        }
        (world, west, east)
    }

    /// D39: a placed hook arms a complete line (attach sounds, every string attached); an
    /// item on a string powers it, the hooks fire (click-on, powered, signal into the wall);
    /// the scheduled re-checks release it once the item is gone.
    #[test]
    fn tripwire_entity_powers_hooks() {
        let (mut world, west, east) = line(3);
        let state = world.state(west);
        hook_set_placed_by(&mut world, state, west);
        assert!(get_bool(world.state(west), "attached"));
        assert!(get_bool(world.state(east), "attached"));
        for x in 1..=3 {
            assert!(get_bool(world.state(p(x, 64, 0)), "attached"), "string {x}");
        }
        assert_eq!(
            sound_names(&world),
            [
                "minecraft:block.tripwire.attach",
                "minecraft:block.tripwire.attach"
            ]
        );
        clear_events(&mut world);

        let string = p(2, 64, 0);
        let item = item_at(&mut world, Vec3::new(2.5, 64.0, 0.5));
        let state = world.state(string);
        let mut collector = InsideEffectCollector::new();
        entity_inside(
            &mut world,
            state,
            string,
            EntityRef::Stored(item),
            &mut collector,
        );
        assert!(get_bool(world.state(string), "powered"));
        for hook in [west, east] {
            let hook_state = world.state(hook);
            assert!(get_bool(hook_state, "powered"), "{hook:?}");
            assert_eq!(hook_signal(hook_state, Direction::Up), 15);
        }
        assert_eq!(hook_direct_signal(world.state(west), Direction::East), 15);
        assert_eq!(hook_direct_signal(world.state(west), Direction::West), 0);
        assert_eq!(
            sound_names(&world),
            [
                "minecraft:block.tripwire.click_on",
                "minecraft:block.tripwire.click_on"
            ]
        );
        // Still pressed at the re-check; released once the item is gone.
        world.step(10);
        assert!(get_bool(world.state(string), "powered"));
        crate::entity::remove_entity(&mut world, item, crate::entity::RemovalReason::Discarded);
        world.step(10);
        assert!(!get_bool(world.state(string), "powered"));
        assert!(!get_bool(world.state(west), "powered"));
        assert!(!get_bool(world.state(east), "powered"));
        assert!(get_bool(world.state(west), "attached"));
    }

    /// The release is followed by a one-tick pause: a string that just released ignores an
    /// entity crossing it during that tick, so no second pulse is emitted; after the pause the
    /// normal trip sequence works again.
    #[test]
    fn tripwire_release_pause_blocks_a_second_trip() {
        let (mut world, west, east) = line(3);
        let state = world.state(west);
        hook_set_placed_by(&mut world, state, west);
        clear_events(&mut world);

        let string = p(2, 64, 0);
        let mut collector = InsideEffectCollector::new();
        let first = item_at(&mut world, Vec3::new(2.5, 64.0, 0.5));
        let state = world.state(string);
        entity_inside(
            &mut world,
            state,
            string,
            EntityRef::Stored(first),
            &mut collector,
        );
        assert!(get_bool(world.state(string), "powered"));
        clear_events(&mut world);

        // The entity leaves; the scheduled re-check releases the string and schedules the pause.
        crate::entity::remove_entity(&mut world, first, crate::entity::RemovalReason::Discarded);
        world.step(10);
        assert!(!get_bool(world.state(string), "powered"));
        assert!(
            has_scheduled_tick(
                &world,
                TickKind::Block,
                string,
                block_id(world.state(string))
            ),
            "the release schedules a one-tick pause"
        );
        clear_events(&mut world);

        // A second entity crosses during the pause tick and leaves again: ignored, no extra
        // pulse.
        let second = item_at(&mut world, Vec3::new(2.5, 64.0, 0.5));
        let state = world.state(string);
        entity_inside(
            &mut world,
            state,
            string,
            EntityRef::Stored(second),
            &mut collector,
        );
        crate::entity::remove_entity(&mut world, second, crate::entity::RemovalReason::Discarded);
        assert!(
            !get_bool(world.state(string), "powered"),
            "no trip during the release tick"
        );
        for hook in [west, east] {
            assert!(!get_bool(world.state(hook), "powered"), "{hook:?}");
        }
        assert!(sound_names(&world).is_empty(), "no extra pulse");

        // The pause tick changes nothing, and afterwards the string trips normally again.
        world.step(1);
        assert!(!get_bool(world.state(string), "powered"));
        let third = item_at(&mut world, Vec3::new(2.5, 64.0, 0.5));
        let state = world.state(string);
        entity_inside(
            &mut world,
            state,
            string,
            EntityRef::Stored(third),
            &mut collector,
        );
        assert!(get_bool(world.state(string), "powered"));
        assert_eq!(
            sound_names(&world),
            [
                "minecraft:block.tripwire.click_on",
                "minecraft:block.tripwire.click_on"
            ]
        );
        crate::entity::remove_entity(&mut world, third, crate::entity::RemovalReason::Discarded);
        world.step(10);
        assert!(!get_bool(world.state(string), "powered"));
        world.step(1);
    }

    /// GX: arming a complete line posts `block_attach` from both hooks, an entity on a string
    /// posts `block_activate` from both, and the release posts `block_deactivate`.
    #[test]
    fn tripwire_posts_attach_activate_deactivate() {
        let (mut world, west, _) = line(2);
        world.listen(west, 64);
        let state = world.state(west);
        hook_set_placed_by(&mut world, state, west);
        let events: Vec<GameEvent> = world
            .take_game_events()
            .iter()
            .map(|post| post.event)
            .collect();
        assert_eq!(events, [GameEvent::BLOCK_ATTACH, GameEvent::BLOCK_ATTACH]);
        let string = p(1, 64, 0);
        let item = item_at(&mut world, Vec3::new(1.5, 64.0, 0.5));
        let state = world.state(string);
        let mut collector = InsideEffectCollector::new();
        entity_inside(
            &mut world,
            state,
            string,
            EntityRef::Stored(item),
            &mut collector,
        );
        let events: Vec<GameEvent> = world
            .take_game_events()
            .iter()
            .map(|post| post.event)
            .collect();
        assert_eq!(
            events,
            [GameEvent::BLOCK_ACTIVATE, GameEvent::BLOCK_ACTIVATE]
        );
        crate::entity::remove_entity(&mut world, item, crate::entity::RemovalReason::Discarded);
        world.step(10);
        let events: Vec<GameEvent> = world
            .take_game_events()
            .iter()
            .map(|post| post.event)
            .collect();
        assert_eq!(
            events,
            [GameEvent::BLOCK_DEACTIVATE, GameEvent::BLOCK_DEACTIVATE]
        );
    }

    /// Paper validates that the source position still holds a hook before writing the
    /// updated hook state back: a hook replaced during the update is left alone.
    #[test]
    fn a_changed_source_hook_is_not_overwritten() {
        let (mut world, west, _) = line(2);
        let state = world.state(west);
        world.put(west, s("stone"));
        calculate_state(&mut world, west, state, false, true, -1, None);
        assert_eq!(name(world.state(west)), "minecraft:stone");
    }

    /// A hook recalculation whose own position no longer holds a hook does not write the hook
    /// state back: the position keeps whatever replaced it, while the receiving hook across
    /// the line is still written.
    #[test]
    fn calculate_state_does_not_write_back_a_replaced_hook() {
        let (mut world, west, east) = line(2);
        let stale = world.state(west);
        world.put(west, s("stone"));
        calculate_state(&mut world, west, stale, false, true, -1, None);
        assert_eq!(
            name(world.state(west)),
            "minecraft:stone",
            "the replaced hook is not written back"
        );
        assert!(is_hook(world.state(east)));
        assert!(get_bool(world.state(east), "attached"));
    }

    /// A disarmed string does not power the hooks; a gap in the line leaves them detached.
    #[test]
    fn tripwire_disarmed_and_gaps() {
        let (mut world, west, east) = line(2);
        world.put(
            p(1, 64, 0),
            sw(
                "tripwire",
                &[("east", "true"), ("west", "true"), ("disarmed", "true")],
            ),
        );
        let state = world.state(west);
        hook_set_placed_by(&mut world, state, west);
        assert!(get_bool(world.state(west), "attached"));
        let disarmed = p(1, 64, 0);
        let state = world.state(disarmed);
        let mut collector = InsideEffectCollector::new();
        entity_inside(
            &mut world,
            state,
            disarmed,
            EntityRef::Player(9),
            &mut collector,
        );
        assert!(get_bool(world.state(disarmed), "powered"));
        assert!(!get_bool(world.state(east), "powered"));

        let (mut world, west, _) = line(3);
        world.put(p(2, 64, 0), s("air"));
        let state = world.state(west);
        hook_set_placed_by(&mut world, state, west);
        assert!(!get_bool(world.state(west), "attached"));
    }

    /// The emission branches keep their precedence where transitions coincide, and only
    /// the detach branch draws its pitch random.
    #[test]
    fn emit_state_precedence_and_detach_draw() {
        fn seeded() -> MemoryWorld {
            let mut world = MemoryWorld::new();
            world.context().seed_lockstep(7);
            world
        }
        let at = p(0, 64, 0);
        // Powering up while detaching: the power branch wins and no draw is consumed.
        let mut world = seeded();
        emit_state(&mut world, at, (false, true), (true, false));
        assert_eq!(sound_names(&world), ["minecraft:block.tripwire.click_on"]);
        assert_eq!(
            world.context().random.next_float(),
            seeded().context().random.next_float()
        );
        // Powering down while attaching: the power branch wins over the attach branch.
        let mut world = seeded();
        emit_state(&mut world, at, (true, false), (false, true));
        assert_eq!(sound_names(&world), ["minecraft:block.tripwire.click_off"]);
        // Detach alone: exactly one draw, spent on the pitch.
        let mut world = seeded();
        emit_state(&mut world, at, (false, false), (true, false));
        let heard = sounds(&world);
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].name, "minecraft:block.tripwire.detach");
        let mut fresh = seeded();
        let draw = fresh.context().random.next_float();
        assert_eq!(heard[0].pitch, 1.2 / (draw * 0.2 + 0.9));
        assert_eq!(
            world.context().random.next_float(),
            fresh.context().random.next_float()
        );
        // No transition: silent, and the random is untouched.
        let mut world = seeded();
        emit_state(&mut world, at, (true, true), (true, true));
        assert!(sounds(&world).is_empty());
        assert_eq!(
            world.context().random.next_float(),
            seeded().context().random.next_float()
        );
    }

    /// An entity that ignores block triggers does not trip a string.
    #[test]
    fn tripwire_ignores_entities_that_ignore_block_triggers() {
        let (mut world, _, _) = line(3);
        let string = p(2, 64, 0);
        let ids =
            crate::redstone::plate::tests::non_triggering(&mut world, Vec3::new(2.5, 64.0, 0.5));
        for id in ids {
            let state = world.state(string);
            let mut collector = InsideEffectCollector::new();
            entity_inside(
                &mut world,
                state,
                string,
                EntityRef::Stored(id),
                &mut collector,
            );
        }
        assert!(!get_bool(world.state(string), "powered"));
        // The scheduled re-check of a string that was powered releases it too.
        let powered = with_bool(world.state(string), "powered", true);
        world.put(string, powered);
        tick(&mut world, powered, string);
        assert!(!get_bool(world.state(string), "powered"));
    }
}
