//! Buttons (M9 design D27, RS §1.10; M10b design B39): pressed by a player or by an arrow,
//! released by their tick (stone and polished blackstone 20 ticks, every other button 30).
//!
//! A press (only of an unpowered button; a pressed one consumes the click) writes `powered`
//! (flags 3), sends the lever's two six-neighbour updates
//! ([`update_attached_neighbours`]), schedules the
//! release and plays the set's click-on sound for everyone but the presser.
//!
//! `checkPressed` ([`check_pressed`]) runs from the tick of a pressed button and from the
//! `entityInside` of an unpowered wooden button (any entity inside: the check looks for
//! arrows): the button should be pressed while an arrow, a spectral arrow or a trident
//! (`AbstractArrow`) intersects the bounds of its outline shape, and only buttons whose set
//! can be pressed by arrows (every button but stone and polished blackstone) look. A change
//! writes `powered` (flags 3), runs the same updates and plays the click-on or click-off sound
//! for everyone; while pressed the re-check is scheduled again. The press durations and the
//! sound sets are hand tables (D33).

use plank_data::shapes::Aabb;
use plank_types::BlockPos;

use super::interact::play_sound;
use super::lever::{connected_direction, update_attached_neighbours};
use crate::blocks::families::state::{get_bool, name, with_bool};
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::Placer;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::redstone::signal::MAX_SIGNAL;
use crate::world::events::SoundSource;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction};

/// `ticksToStayPressed`: 20 for the stone and polished blackstone buttons, 30 for the wooden
/// ones.
pub fn ticks_to_stay_pressed(state: u16) -> i32 {
    match name(state) {
        "minecraft:stone_button" | "minecraft:polished_blackstone_button" => 20,
        _ => 30,
    }
}

/// `BlockSetType.canButtonBeActivatedByArrows`: every set but stone and polished blackstone.
pub fn activated_by_arrows(state: u16) -> bool {
    !matches!(
        name(state),
        "minecraft:stone_button" | "minecraft:polished_blackstone_button"
    )
}

/// The button's `BlockSetType` sound family (`block.<family>_button.click_on`).
fn sound_family(state: u16) -> &'static str {
    let block = name(state);
    if matches!(
        block,
        "minecraft:stone_button" | "minecraft:polished_blackstone_button"
    ) {
        "stone"
    } else if block.contains("cherry") {
        "cherry_wood"
    } else if block.contains("bamboo") {
        "bamboo_wood"
    } else if block.contains("crimson") || block.contains("warped") {
        "nether_wood"
    } else {
        "wooden"
    }
}

/// `getSound(pressed)`: the set's click-on or click-off sound.
fn click_sound(state: u16, pressed: bool) -> String {
    let suffix = if pressed { "on" } else { "off" };
    format!(
        "minecraft:block.{}_button.click_{suffix}",
        sound_family(state)
    )
}

/// `playSound(player, pos, pressed)`: volume 1, pitch 1; the presser (`except`) does not hear
/// a press, everyone hears a release.
fn play_click(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    pressed: bool,
    except: Option<i32>,
) {
    play_sound(
        world,
        pos,
        &click_sound(state, pressed),
        SoundSource::Blocks,
        1.0,
        1.0,
        except,
    );
}

/// `affectNeighborsAfterRemoval` (buttons): a pressed button tells its neighbours and those of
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

/// The scheduled block tick (buttons): [`check_pressed`] of a pressed button (with no arrow
/// in it, released with flags 3, the two updates, the click-off for everyone).
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if get_bool(state, "powered") {
        check_pressed(world, state, pos);
    }
}

/// `ButtonBlock.entityInside` (B39): an entity inside an unpowered button that arrows can
/// press runs [`check_pressed`].
pub fn entity_inside(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if activated_by_arrows(state) && !get_bool(state, "powered") {
        check_pressed(world, state, pos);
    }
}

/// `ButtonBlock.checkPressed`: the button should be pressed while an `AbstractArrow` (arrow,
/// spectral arrow, trident) intersects the bounds of its outline shape at `pos` (only for sets
/// that arrows press); a change writes `powered` (flags 3), runs the two updates and plays the
/// click sound for everyone; a pressed button checks again after its press duration.
pub fn check_pressed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let arrow = if activated_by_arrows(state) {
        first_arrow(world.as_dyn(), state, pos)
    } else {
        None
    };
    let pressed = arrow.is_some();
    if pressed != get_bool(state, "powered") {
        world.set_block_default(pos, with_bool(state, "powered", pressed), UpdateFlags::ALL);
        update_attached_neighbours(world, state, pos);
        play_click(world, state, pos, pressed, None);
        let event = if pressed {
            GameEvent::BLOCK_ACTIVATE
        } else {
            GameEvent::BLOCK_DEACTIVATE
        };
        let context = arrow.map_or_else(GameEventContext::default, |arrow| {
            GameEventContext::of(EntityRef::Stored(arrow))
        });
        world.post_game_event(event, block_center(pos), &context);
    }
    if pressed {
        schedule_block_tick(world, pos, state, ticks_to_stay_pressed(state));
    }
}

/// The first arrow, spectral arrow or trident record intersecting the bounds of the outline
/// shape of `state` at `pos` (`getEntitiesOfClass(AbstractArrow, bounds).stream().findFirst()`).
fn first_arrow(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> Option<i32> {
    let bounds = shape_bounds(state, pos)?;
    world
        .context_ref()
        .entities
        .entities_in(&bounds, |entity| match &entity.kind {
            EntityKind::Projectile(projectile) => projectile.kind.is_arrow(),
            _ => false,
        })
        .first()
        .copied()
}

/// `getShape(level, pos).bounds().move(pos)`: the bounds of the outline shape of `state`
/// placed at `pos`; `None` for an empty shape.
fn shape_bounds(state: u16, pos: BlockPos) -> Option<Aabb> {
    let shape = plank_data::physics::state(state).map_or(&[][..], |p| p.outline_shape());
    let first = shape.first()?;
    let bounds = shape.iter().fold(*first, |acc, b| {
        [
            acc[0].min(b[0]),
            acc[1].min(b[1]),
            acc[2].min(b[2]),
            acc[3].max(b[3]),
            acc[4].max(b[4]),
            acc[5].max(b[5]),
        ]
    });
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    Some([
        bounds[0] + x,
        bounds[1] + y,
        bounds[2] + z,
        bounds[3] + x,
        bounds[4] + y,
        bounds[5] + z,
    ])
}

/// `isSignalSource` (buttons): always.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `getSignal` (buttons): 15 to every side while pressed.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, pos, direction);
    if get_bool(state, "powered") {
        MAX_SIGNAL
    } else {
        0
    }
}

/// `getDirectSignal` (buttons): 15 while pressed, only into the block it is attached to.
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

/// `useWithoutItem` (buttons): a pressed button consumes the click; otherwise `press`, a
/// success with the client's swing.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    if get_bool(state, "powered") {
        return InteractionResult::Consume;
    }
    press(world, state, pos, Some(placer.entity_id));
    InteractionResult::Success(SwingSource::Client)
}

/// `ButtonBlock.press`: `powered` (flags 3), the two updates, the release tick, the click-on
/// sound for everyone but `presser`.
pub fn press(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, presser: Option<i32>) {
    world.set_block_default(pos, with_bool(state, "powered", true), UpdateFlags::ALL);
    update_attached_neighbours(world, state, pos);
    schedule_block_tick(world, pos, state, ticks_to_stay_pressed(state));
    play_click(world, state, pos, true, presser);
    let context = presser.map_or_else(GameEventContext::default, |presser| {
        GameEventContext::of(EntityRef::Player(presser))
    });
    world.post_game_event(GameEvent::BLOCK_ACTIVATE, block_center(pos), &context);
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::BLOCKS;
    use plank_types::Vec3;

    use super::*;
    use crate::blocks::reactor::{Reactor, reactor};
    use crate::redstone::interact::testing::{p, placer, s, sound_names, sounds, sw};
    use crate::redstone::signal::has_neighbor_signal;
    use crate::world::memory::{GameEventPost, MemoryWorld};

    #[test]
    fn button_20_and_30() {
        let mut timings = Vec::new();
        for block in BLOCKS {
            let state = block.default_state;
            if reactor(state) == Reactor::Button {
                timings.push((block.name, ticks_to_stay_pressed(state)));
                let sound = click_sound(state, true);
                assert!(
                    crate::blocks::sign::sound_id(&sound).is_some(),
                    "{}: {sound}",
                    block.name
                );
                assert!(crate::blocks::sign::sound_id(&click_sound(state, false)).is_some());
            }
        }
        assert_eq!(timings.len(), 15);
        for (name, ticks) in timings {
            let stone = matches!(
                name,
                "minecraft:stone_button" | "minecraft:polished_blackstone_button"
            );
            assert_eq!(ticks, if stone { 20 } else { 30 }, "{name}");
        }
        // Pressed at game time 0: a stone button is released at 20, an oak one at 30.
        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("stone"));
        world.put(p(5, -1, 0), s("stone"));
        let stone = p(0, 0, 0);
        let oak = p(5, 0, 0);
        world.put(stone, sw("stone_button", &[("face", "floor")]));
        world.put(oak, sw("oak_button", &[("face", "floor")]));
        for pos in [stone, oak] {
            let state = world.state(pos);
            use_without_item(&mut world, &placer(), state, pos);
        }
        // A click on a pressed button consumes it and changes nothing.
        let pressed = world.state(stone);
        assert_eq!(
            use_without_item(&mut world, &placer(), pressed, stone),
            InteractionResult::Consume
        );
        assert!(has_neighbor_signal(&world, p(0, -1, 1)));
        let pressed_at =
            |world: &MemoryWorld| [stone, oak].map(|pos| get_bool(world.state(pos), "powered"));
        world.step(19);
        assert_eq!(pressed_at(&world), [true, true]);
        world.step(1);
        assert_eq!(pressed_at(&world), [false, true]);
        world.step(9);
        assert_eq!(pressed_at(&world), [false, true]);
        world.step(1);
        assert_eq!(pressed_at(&world), [false, false]);
        assert!(!has_neighbor_signal(&world, p(0, -1, 1)));
        // Click-on sounds skip the presser; click-off sounds are for everyone.
        assert_eq!(
            sound_names(&world),
            [
                "minecraft:block.stone_button.click_on",
                "minecraft:block.wooden_button.click_on",
                "minecraft:block.stone_button.click_off",
                "minecraft:block.wooden_button.click_off",
            ]
        );
        let excepts: Vec<Option<i32>> = sounds(&world).iter().map(|h| h.except).collect();
        assert_eq!(excepts, [Some(7), Some(7), None, None]);
    }

    /// GX: a player's press posts `block_activate` with the player as source; the release
    /// posts `block_deactivate` with no source.
    #[test]
    fn button_posts_activate_and_deactivate() {
        let mut world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        world.put(p(0, -1, 0), s("stone"));
        world.put(pos, sw("oak_button", &[("face", "floor")]));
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
        world.step(30);
        assert_eq!(
            world.take_game_events(),
            [GameEventPost {
                event: GameEvent::BLOCK_DEACTIVATE,
                origin: Vec3::new(0.5, 0.5, 0.5),
                context: GameEventContext::default(),
            }]
        );
        // With no listener, nothing is recorded (the early exit).
        let mut world = MemoryWorld::new();
        world.put(pos, sw("oak_button", &[("face", "floor")]));
        let state = world.state(pos);
        use_without_item(&mut world, &placer(), state, pos);
        assert!(world.game_events().is_empty());
    }

    #[test]
    fn button_sound_families() {
        let family = |name: &str| sound_family(s(name));
        assert_eq!(family("polished_blackstone_button"), "stone");
        assert_eq!(family("cherry_button"), "cherry_wood");
        assert_eq!(family("bamboo_button"), "bamboo_wood");
        assert_eq!(family("warped_button"), "nether_wood");
        assert_eq!(family("pale_oak_button"), "wooden");
        assert_eq!(family("poplar_button"), "wooden");
    }

    #[test]
    fn pressed_button_signals() {
        let world = MemoryWorld::new();
        let pos = p(0, 0, 0);
        let up = sw("oak_button", &[("face", "ceiling"), ("powered", "true")]);
        for direction in Direction::ALL {
            assert_eq!(signal(&world, up, pos, direction), 15);
            let strong = if direction == Direction::Down { 15 } else { 0 };
            assert_eq!(direct_signal(&world, up, pos, direction), strong);
        }
        let released = with_bool(up, "powered", false);
        assert_eq!(signal(&world, released, pos, Direction::Down), 0);
        assert!(is_signal_source(released));
    }
}
