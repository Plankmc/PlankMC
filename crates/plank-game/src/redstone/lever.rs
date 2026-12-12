//! Levers (M9 design D27, RS §1.10): pulled by a player, 15 to all sides and strong into the block
//! they are attached to.
//!
//! A pull cycles `powered` (flags 3), then sends six-neighbour updates from the lever and from
//! the block it is attached to, then plays `block.lever.click` (volume 0.3, pitch 0.6 on, 0.5
//! off) for everyone, the puller included. A powered lever that is removed (not by a piston)
//! sends the same two updates. Explosions toggling levers are M10.
//!
//! Also here: what levers and buttons share ([`connected_direction`],
//! [`update_attached_neighbours`]).

use plank_types::BlockPos;

use super::interact::play_sound;
use crate::blocks::families::state::{get, get_bool, get_dir, with_bool};
use crate::entity::EntityRef;
use crate::interaction::place_context::Placer;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::redstone::signal::MAX_SIGNAL;
use crate::world::events::SoundSource;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, block_id, relative, updater};

/// The lever's click.
const CLICK: &str = "minecraft:block.lever.click";
/// The click's volume.
const CLICK_VOLUME: f32 = 0.3;

/// `FaceAttachedHorizontalDirectionalBlock.getConnectedDirection`: up for a lever or button on
/// the floor, down on the ceiling, its `facing` on a wall. The block it is attached to lies the
/// other way, and asks it with this direction.
pub fn connected_direction(state: u16) -> Direction {
    match get(state, "face") {
        Some("floor") => Direction::Up,
        Some("ceiling") => Direction::Down,
        _ => get_dir(state, "facing").unwrap_or(Direction::North),
    }
}

/// `updateNeighbours` of levers and buttons: six-neighbour updates from `pos`, then from the
/// block it is attached to.
pub fn update_attached_neighbours(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let block = block_id(state);
    let front = connected_direction(state).opposite();
    updater::update_neighbors_at(world, pos, block, None);
    updater::update_neighbors_at(world, relative(pos, front), block, None);
}

/// `affectNeighborsAfterRemoval` (levers): a powered lever tells its neighbours and those of
/// its block that it is gone, unless a piston moved it.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    if !moved_by_piston && get_bool(old_state, "powered") {
        update_attached_neighbours(world, old_state, pos);
    }
}

/// `isSignalSource` (levers): always.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `getSignal` (levers): 15 to every side while powered.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, pos, direction);
    if get_bool(state, "powered") {
        MAX_SIGNAL
    } else {
        0
    }
}

/// `getDirectSignal` (levers): 15 while powered, only into the block it is attached to.
pub fn direct_signal(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    if connected_direction(state) == direction {
        signal(world, state, pos, direction)
    } else {
        0
    }
}

/// `useWithoutItem` (levers): `pull`, a success with the client's swing.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    pull_with_source(world, state, pos, Some(EntityRef::Player(placer.entity_id)));
    InteractionResult::Success(SwingSource::Client)
}

/// `LeverBlock.pull` without a player: cycle `powered` (flags 3), the two six-neighbour
/// updates, then the click for everyone.
pub fn pull(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    pull_with_source(world, state, pos, None);
}

/// `LeverBlock.pull` with the entity that pulled it (`None` from an explosion): the click,
/// then `block_activate` when the lever is now on and `block_deactivate` when it is off.
pub fn pull_with_source(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source: Option<EntityRef>,
) {
    let powered = !get_bool(state, "powered");
    let state = with_bool(state, "powered", powered);
    world.set_block_default(pos, state, UpdateFlags::ALL);
    update_attached_neighbours(world, state, pos);
    let pitch = if powered { 0.6 } else { 0.5 };
    play_sound(
        world,
        pos,
        CLICK,
        SoundSource::Blocks,
        CLICK_VOLUME,
        pitch,
        None,
    );
    let event = if powered {
        GameEvent::BLOCK_ACTIVATE
    } else {
        GameEvent::BLOCK_DEACTIVATE
    };
    let context = source.map_or_else(GameEventContext::default, GameEventContext::of);
    world.post_game_event(event, block_center(pos), &context);
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::redstone::interact::testing::{
        Traced, lever_on_side, p, placer, s, set, six, sounds, stone_floor, sw,
    };
    use crate::redstone::signal::{get_signal, has_neighbor_signal};
    use crate::world::memory::{GameEventPost, MemoryWorld};

    #[test]
    fn connected_direction_by_face() {
        assert_eq!(
            connected_direction(sw("lever", &[("face", "floor")])),
            Direction::Up
        );
        assert_eq!(
            connected_direction(sw("lever", &[("face", "ceiling")])),
            Direction::Down
        );
        assert_eq!(
            connected_direction(sw("lever", &[("face", "wall"), ("facing", "west")])),
            Direction::West
        );
        assert_eq!(
            connected_direction(sw("stone_button", &[("face", "floor")])),
            Direction::Up
        );
    }

    /// GX: a player's pull posts `block_activate` with the player as source, the next pull
    /// `block_deactivate`; no listener means no work.
    #[test]
    fn lever_posts_activate_and_deactivate() {
        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        world.put(p(0, -1, 0), s("stone"));
        world.put(pos, sw("lever", &[("face", "floor")]));
        world.listen(pos, 16);
        let state = world.state(pos);
        use_without_item(&mut world, &placer(), state, pos);
        assert_eq!(
            world.take_game_events(),
            [GameEventPost {
                event: GameEvent::BLOCK_ACTIVATE,
                origin: Vec3::new(0.5, 0.5, 0.5),
                context: GameEventContext::of(EntityRef::Player(7)),
            }]
        );
        let state = world.state(pos);
        use_without_item(&mut world, &placer(), state, pos);
        assert_eq!(
            world.take_game_events(),
            [GameEventPost {
                event: GameEvent::BLOCK_DEACTIVATE,
                origin: Vec3::new(0.5, 0.5, 0.5),
                context: GameEventContext::of(EntityRef::Player(7)),
            }]
        );
    }

    #[test]
    fn powered_lever_signals_and_strongly_powers_its_block() {
        let mut world = MemoryWorld::new();
        let block = p(0, 0, 0);
        world.put(block, s("stone"));
        let lever = lever_on_side(&mut world, block, Direction::Up);
        let off = world.state(lever);
        assert!(is_signal_source(off));
        assert_eq!(signal(&world, off, lever, Direction::Up), 0);
        world.put(lever, with_bool(off, "powered", true));
        let on = world.state(lever);
        for direction in Direction::ALL {
            assert_eq!(signal(&world, on, lever, direction), 15);
            let strong = if direction == Direction::Up { 15 } else { 0 };
            assert_eq!(direct_signal(&world, on, lever, direction), strong);
        }
        // The stone under it conducts the strong signal to its other neighbours.
        assert_eq!(get_signal(&world, block, Direction::West), 15);
        assert!(has_neighbor_signal(&world, p(1, 0, 0)));
        assert!(!has_neighbor_signal(&world, p(2, 0, 0)));
    }

    /// The order of a lever pull (S1's stream without the wire): `set_block`'s six-neighbour
    /// update, then the lever's, then the attached block's; the click comes after them, for
    /// everyone, at 0.6 (on) and 0.5 (off).
    #[test]
    fn lever_and_button_traces() {
        let traced = Traced::leak();
        let mut world = MemoryWorld::with_behaviour(traced);
        stone_floor(&mut world);
        let lever = p(0, 0, 0);
        world.put(
            lever,
            sw("lever", &[("face", "floor"), ("facing", "north")]),
        );
        let below = p(0, -1, 0);
        let expected = [six(lever), six(lever), six(below)].concat();
        for (powered, pitch) in [(true, 0.6), (false, 0.5)] {
            traced.take();
            world.context().events.drain();
            let state = world.state(lever);
            let result = use_without_item(&mut world, &placer(), state, lever);
            assert_eq!(result, InteractionResult::Success(SwingSource::Client));
            assert_eq!(get_bool(world.state(lever), "powered"), powered);
            assert_eq!(traced.take(), expected);
            let heard = sounds(&world);
            assert_eq!(heard.len(), 1);
            assert_eq!(heard[0].name, "minecraft:block.lever.click");
            assert_eq!(
                (heard[0].volume, heard[0].pitch, heard[0].except),
                (0.3, pitch, None)
            );
        }
        // A wall button pressed: the same three updates, the wall block's last.
        let wall = p(3, 0, 0);
        world.put(wall, s("stone"));
        let button = p(2, 0, 0);
        world.put(
            button,
            sw("stone_button", &[("face", "wall"), ("facing", "west")]),
        );
        traced.take();
        world.context().events.drain();
        let state = world.state(button);
        let result =
            crate::redstone::button::use_without_item(&mut world, &placer(), state, button);
        assert_eq!(result, InteractionResult::Success(SwingSource::Client));
        assert_eq!(
            traced.take(),
            [six(button), six(button), six(wall)].concat()
        );
        // Released by its tick: the updates again, then the click-off for everyone.
        world.context().events.drain();
        world.step(20);
        assert!(!get_bool(world.state(button), "powered"));
        assert_eq!(
            traced.take(),
            [six(button), six(button), six(wall)].concat()
        );
        let heard = sounds(&world);
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].name, "minecraft:block.stone_button.click_off");
        assert_eq!(heard[0].except, None);
    }

    #[test]
    fn removing_a_powered_lever_updates_both_blocks() {
        let traced = Traced::leak();
        let mut world = MemoryWorld::with_behaviour(traced);
        let block = p(0, 0, 0);
        world.put(block, s("stone"));
        let lever = lever_on_side(&mut world, block, Direction::South);
        let on = with_bool(world.state(lever), "powered", true);
        world.put(lever, on);
        traced.take();
        set(&mut world, lever, 0);
        // `set_block`'s removal hook (the lever's two updates), then its own update.
        assert_eq!(traced.take(), [six(lever), six(block), six(lever)].concat());
        // Unpowered: only `set_block`'s update.
        world.put(lever, with_bool(on, "powered", false));
        traced.take();
        set(&mut world, lever, 0);
        assert_eq!(traced.take(), six(lever));
    }
}
