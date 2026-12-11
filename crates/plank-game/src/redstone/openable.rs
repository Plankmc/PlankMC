//! Powered doors, trapdoors and fence gates (M9 design D27, RS §1.10, §2): `neighborChanged`
//! reads the power. Their placement reading power lives in the families (`double`, `stairs`,
//! `connect`).
//!
//! * Doors: powered when either half has a neighbour signal; an update whose source is this
//!   door's own block is ignored. On a change of `powered`: the open or close sound when `open`
//!   changes (pitch 0.9–1.0 from the level random), then `powered` and `open` written with
//!   flags 2; the other half follows through its shape update.
//! * Trapdoors: on a change of `powered`, the sound when `open` changes, then the write (flags
//!   2) and a water tick when waterlogged. Paper's rule first: a trapdoor about to open by power
//!   with redstone wire on top removes the wire (air, flags 3, its removal updates run) and pops
//!   one redstone, before anything else; if that changed the trapdoor, it stops there. Vanilla
//!   would open first and let the wire break through its shape update (level event 2001).
//! * Fence gates: on a change of `powered`, the write (flags 2), then the sound when `open`
//!   changed.
//!
//! Sounds come from the block set (doors, trapdoors) or wood type (gates), for everyone.

use plank_types::BlockPos;

use crate::blocks::families::state::{get, get_bool, name, with_bool};
use crate::blocks::families::{schedule_water_tick, waterlogged};
use crate::blocks::reactor::{Reactor, reactor};
use crate::loot::random::RandomSource;
use crate::redstone::signal::has_neighbor_signal;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, block_id, relative};

/// `neighborChanged` (doors, trapdoors and fence gates); see the module documentation.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    match reactor(state) {
        Reactor::Door => door_neighbor_changed(world, state, pos, source_block),
        Reactor::Trapdoor => trapdoor_neighbor_changed(world, state, pos),
        Reactor::FenceGate => gate_neighbor_changed(world, state, pos),
        _ => {}
    }
}

/// The direction from a door half to its other half.
fn other_half(state: u16) -> Direction {
    if get(state, "half") == Some("upper") {
        Direction::Down
    } else {
        Direction::Up
    }
}

/// Whether a door is powered: the half at `pos` or the other half (towards `other`) has a
/// neighbour signal. Placement asks it for the lower half before the door exists.
pub fn door_powered(world: &dyn BlockWorld, pos: BlockPos, other: Direction) -> bool {
    has_neighbor_signal(world, pos) || has_neighbor_signal(world, relative(pos, other))
}

fn door_neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, source: u32) {
    let powered = door_powered(world.as_dyn(), pos, other_half(state));
    if source == block_id(state) || powered == get_bool(state, "powered") {
        return;
    }
    if powered != get_bool(state, "open") {
        play_toggle_sound(world, state, pos, powered);
        post_open_event(world, pos, powered);
    }
    let new_state = with_bool(with_bool(state, "powered", powered), "open", powered);
    world.set_block_default(pos, new_state, UpdateFlags::CLIENTS);
}

fn trapdoor_neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let signal = has_neighbor_signal(world.as_dyn(), pos);
    if signal == get_bool(state, "powered") {
        return;
    }
    let opens_or_closes = get_bool(state, "open") != signal;
    if signal && opens_or_closes && pop_wire_on_top(world, pos) && world.state(pos) != state {
        return;
    }
    let mut new_state = state;
    if opens_or_closes {
        new_state = with_bool(new_state, "open", signal);
        play_toggle_sound(world, state, pos, signal);
        post_open_event(world, pos, signal);
    }
    let new_state = with_bool(new_state, "powered", signal);
    world.set_block_default(pos, new_state, UpdateFlags::CLIENTS);
    if waterlogged(new_state) {
        schedule_water_tick(world, pos);
    }
}

/// Paper's early wire break: redstone wire on top of a trapdoor about to open becomes air
/// (flags 3) and drops its redstone (`popResource`, which the wire's loot table gives) with
/// no break effects. Returns whether there was a wire.
fn pop_wire_on_top(world: &mut dyn BlockWorld, pos: BlockPos) -> bool {
    let above = relative(pos, Direction::Up);
    let wire = world.state(above);
    if reactor(wire) != Reactor::Wire {
        return false;
    }
    world.set_block_default(above, 0, UpdateFlags::ALL);
    world.context().events.push(WorldEvent::DropResources {
        pos: above,
        state: wire,
        block_entity: None,
        breaker: None,
    });
    true
}

fn gate_neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let signal = has_neighbor_signal(world.as_dyn(), pos);
    if signal == get_bool(state, "powered") {
        return;
    }
    let new_state = with_bool(with_bool(state, "powered", signal), "open", signal);
    world.set_block_default(pos, new_state, UpdateFlags::CLIENTS);
    if get_bool(state, "open") != signal {
        play_toggle_sound(world, state, pos, signal);
        post_open_event(world, pos, signal);
    }
}

/// The `block_open`/`block_close` of a powered door, trapdoor or fence gate (`null` source).
fn post_open_event(world: &mut dyn BlockWorld, pos: BlockPos, open: bool) {
    let event = if open {
        GameEvent::BLOCK_OPEN
    } else {
        GameEvent::BLOCK_CLOSE
    };
    world.post_game_event(event, block_center(pos), &GameEventContext::default());
}

/// The sound family of a door or trapdoor (`BlockSetType`) or a gate (`WoodType`).
fn sound_family(block: &str) -> &'static str {
    if block.contains("iron") {
        "iron"
    } else if block.contains("copper") {
        "copper"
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

/// The open or close sound of a door, trapdoor or fence gate.
pub fn toggle_sound(state: u16, open: bool) -> String {
    let family = sound_family(name(state));
    let suffix = if open { "open" } else { "close" };
    match reactor(state) {
        Reactor::Door => format!("minecraft:block.{family}_door.{suffix}"),
        Reactor::Trapdoor => format!("minecraft:block.{family}_trapdoor.{suffix}"),
        _ if family == "wooden" => format!("minecraft:block.fence_gate.{suffix}"),
        _ => format!("minecraft:block.{family}_fence_gate.{suffix}"),
    }
}

/// The toggle sound for everyone, volume 1, pitch `nextFloat() × 0.1 + 0.9` of the level
/// random.
fn play_toggle_sound(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, open: bool) {
    let pitch = world.context().random.next_float() * 0.1 + 0.9;
    super::interact::play_sound(
        world,
        pos,
        &toggle_sound(state, open),
        SoundSource::Blocks,
        1.0,
        pitch,
        None,
    );
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::BLOCKS;
    use plank_items::{ItemId, ItemStack};
    use plank_types::Vec3;

    use super::*;
    use crate::blocks::sign::{SignEditors, sound_id};
    use crate::interaction::place::place_block_item;
    use crate::interaction::place_context::{Hand, Hit};
    use crate::redstone::interact::testing::{
        clear_events, level_events, lever_beside, p, placer, pull, s, set, sound_names, sounds,
        stone_floor, sw,
    };
    use crate::world::memory::MemoryWorld;

    fn open_powered(world: &MemoryWorld, pos: BlockPos) -> (bool, bool) {
        let state = world.state(pos);
        (get_bool(state, "open"), get_bool(state, "powered"))
    }

    #[test]
    fn every_toggle_sound_exists() {
        for block in BLOCKS {
            let state = block.default_state;
            if matches!(
                reactor(state),
                Reactor::Door | Reactor::Trapdoor | Reactor::FenceGate
            ) {
                for open in [true, false] {
                    let sound = toggle_sound(state, open);
                    assert!(sound_id(&sound).is_some(), "{}: {sound}", block.name);
                }
            }
        }
        assert_eq!(
            toggle_sound(s("iron_door"), true),
            "minecraft:block.iron_door.open"
        );
        assert_eq!(
            toggle_sound(s("waxed_oxidized_copper_trapdoor"), false),
            "minecraft:block.copper_trapdoor.close"
        );
        assert_eq!(
            toggle_sound(s("pale_oak_fence_gate"), true),
            "minecraft:block.fence_gate.open"
        );
        assert_eq!(
            toggle_sound(s("crimson_fence_gate"), true),
            "minecraft:block.nether_wood_fence_gate.open"
        );
    }

    fn door(world: &mut MemoryWorld, name: &str, lower: BlockPos) -> BlockPos {
        let upper = relative(lower, Direction::Up);
        world.put(lower, sw(name, &[("half", "lower"), ("facing", "north")]));
        world.put(upper, sw(name, &[("half", "upper"), ("facing", "north")]));
        upper
    }

    #[test]
    fn door_halves_powered() {
        let mut world = MemoryWorld::new();
        stone_floor(&mut world);
        let lower = p(0, 0, 0);
        let upper = door(&mut world, "iron_door", lower);
        // Power next to the upper half opens both halves, with one sound.
        set(&mut world, p(1, 1, 0), s("redstone_block"));
        assert_eq!(open_powered(&world, upper), (true, true));
        assert_eq!(open_powered(&world, lower), (true, true));
        assert_eq!(get(world.state(lower), "half"), Some("lower"));
        let heard = sounds(&world);
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].name, "minecraft:block.iron_door.open");
        assert!((0.9..1.0).contains(&heard[0].pitch));
        assert_eq!((heard[0].volume, heard[0].except), (1.0, None));
        // An update from the door's own block is ignored, power or not.
        world.put(p(1, 1, 0), 0);
        let state = world.state(upper);
        neighbor_changed(&mut world, state, upper, block_id(state), false);
        assert_eq!(open_powered(&world, upper), (true, true));
        // Any other source: both halves close.
        clear_events(&mut world);
        let state = world.state(lower);
        neighbor_changed(&mut world, state, lower, block_id(s("stone")), false);
        assert_eq!(open_powered(&world, lower), (false, false));
        assert_eq!(open_powered(&world, upper), (false, false));
        assert_eq!(sound_names(&world), ["minecraft:block.iron_door.close"]);
        // A door opened by hand and then powered: `powered` changes, `open` stays, no sound.
        clear_events(&mut world);
        world.put(lower, with_bool(world.state(lower), "open", true));
        world.put(upper, with_bool(world.state(upper), "open", true));
        let lever = lever_beside(&mut world, lower, Direction::East);
        pull(&mut world, lever);
        assert_eq!(open_powered(&world, lower), (true, true));
        assert_eq!(open_powered(&world, upper), (true, true));
        assert_eq!(sound_names(&world), ["minecraft:block.lever.click"]);
    }

    /// GX: a powered door posts `block_open` from the half the update reached, and
    /// `block_close` when power goes.
    #[test]
    fn powered_door_posts_open_and_close() {
        let mut world = MemoryWorld::new();
        stone_floor(&mut world);
        let lower = p(0, 0, 0);
        door(&mut world, "iron_door", lower);
        let upper = relative(lower, Direction::Up);
        world.listen(lower, 16);
        set(&mut world, p(1, 1, 0), s("redstone_block"));
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::BLOCK_OPEN);
        assert_eq!(posts[0].origin, block_center(upper));
        world.put(p(1, 1, 0), 0);
        let state = world.state(lower);
        neighbor_changed(&mut world, state, lower, block_id(s("stone")), false);
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::BLOCK_CLOSE);
        assert_eq!(posts[0].origin, block_center(lower));
    }

    #[test]
    fn trapdoor_and_gate_follow_power() {
        let mut world = MemoryWorld::new();
        let trapdoor = p(0, 0, 0);
        world.put(trapdoor, sw("oak_trapdoor", &[("waterlogged", "true")]));
        let lever = lever_beside(&mut world, trapdoor, Direction::West);
        pull(&mut world, lever);
        assert_eq!(open_powered(&world, trapdoor), (true, true));
        assert!(crate::world::ticks::has_scheduled_tick(
            &world,
            crate::world::ticks::TickKind::Fluid,
            trapdoor,
            crate::fluids::WATER
        ));
        pull(&mut world, lever);
        assert_eq!(open_powered(&world, trapdoor), (false, false));
        assert_eq!(
            sound_names(&world),
            [
                "minecraft:block.wooden_trapdoor.open",
                "minecraft:block.lever.click",
                "minecraft:block.wooden_trapdoor.close",
                "minecraft:block.lever.click",
            ]
        );
        // The gate writes first, then plays.
        clear_events(&mut world);
        let gate = p(5, 0, 0);
        world.put(gate, s("cherry_fence_gate"));
        let lever = lever_beside(&mut world, gate, Direction::South);
        pull(&mut world, lever);
        assert_eq!(open_powered(&world, gate), (true, true));
        assert_eq!(
            sound_names(&world),
            [
                "minecraft:block.cherry_wood_fence_gate.open",
                "minecraft:block.lever.click",
            ]
        );
    }

    /// Paper's trapdoor rule: the wire on top is removed and its redstone dropped before the
    /// trapdoor opens, without break effects (vanilla breaks it afterwards with level event
    /// 2001).
    #[test]
    fn paper_trapdoor_pops_wire_first() {
        let mut world = MemoryWorld::new();
        let trapdoor = p(0, 0, 0);
        world.put(
            trapdoor,
            sw("oak_trapdoor", &[("half", "top"), ("facing", "north")]),
        );
        let wire = p(0, 1, 0);
        let wire_state = s("redstone_wire");
        world.put(wire, wire_state);
        // Powered from the side inside a run (as a contraption would).
        set(&mut world, p(1, 0, 0), s("redstone_block"));
        assert_eq!(world.state(wire), 0);
        assert_eq!(open_powered(&world, trapdoor), (true, true));
        assert!(level_events(&world).is_empty());
        let events = world.context_ref().events.events();
        let drop = events
            .iter()
            .position(|e| matches!(e, WorldEvent::DropResources { pos, state, .. } if *pos == wire && *state == wire_state));
        let sound = events
            .iter()
            .position(|e| matches!(e, WorldEvent::Sound { .. }));
        assert!(drop.unwrap() < sound.unwrap(), "{events:?}");
        // Called directly, outside a run: the wire's removal updates the trapdoor at once,
        // which opens it; the outer call then sees a changed trapdoor and stops.
        let mut world = MemoryWorld::new();
        let closed = sw("oak_trapdoor", &[("half", "top"), ("facing", "north")]);
        world.put(trapdoor, closed);
        world.put(wire, wire_state);
        world.put(p(1, 0, 0), s("redstone_block"));
        neighbor_changed(&mut world, closed, trapdoor, 0, false);
        assert_eq!(world.state(wire), 0);
        assert_eq!(open_powered(&world, trapdoor), (true, true));
        assert_eq!(
            sound_names(&world),
            ["minecraft:block.wooden_trapdoor.open"]
        );
        // A closing trapdoor keeps its wire.
        let mut world = MemoryWorld::new();
        let open = with_bool(with_bool(closed, "open", true), "powered", true);
        world.put(trapdoor, open);
        world.put(wire, wire_state);
        neighbor_changed(&mut world, open, trapdoor, 0, false);
        assert_eq!(world.state(wire), wire_state);
        assert_eq!(open_powered(&world, trapdoor), (false, false));
    }

    fn place(world: &mut MemoryWorld, item: &str, hit: Hit) -> BlockPos {
        let mut stack = ItemStack::of(ItemId::from_name(item).unwrap(), 1);
        let mut signs = SignEditors::new();
        let mut who = placer();
        who.mode = plank_types::GameMode::Creative;
        let placed = place_block_item(world, &who, Hand::Main, &mut stack, hit, &mut signs, true);
        assert!(placed.result.consumes_action(), "{item}: {placed:?}");
        relative(hit.pos, hit.face)
    }

    fn top(pos: BlockPos) -> Hit {
        Hit {
            pos,
            face: Direction::Up,
            location: Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 1.0,
                f64::from(pos.z) + 0.5,
            ),
            inside: false,
        }
    }

    /// Doors, trapdoors, fence gates and lamps placed next to power start open (powered) or
    /// lit; a door is powered by a signal at either half. No sound plays for it.
    #[test]
    fn placed_powered_door_trapdoor_gate_lamp() {
        let mut world = MemoryWorld::new();
        stone_floor(&mut world);
        // Redstone blocks next to the gate, the door and the trapdoor placed at (0, 0, z), and
        // one next to the upper half only of a door placed at (-1, 0, 3).
        for z in [-2, 0, 2] {
            world.put(p(1, 0, z), s("redstone_block"));
        }
        world.put(p(-2, 1, 3), s("redstone_block"));
        let door = place(&mut world, "minecraft:oak_door", top(p(0, -1, 0)));
        let upper = relative(door, Direction::Up);
        assert_eq!(open_powered(&world, door), (true, true));
        assert_eq!(open_powered(&world, upper), (true, true));
        let trapdoor = place(&mut world, "minecraft:spruce_trapdoor", top(p(0, -1, 2)));
        assert_eq!(open_powered(&world, trapdoor), (true, true));
        let gate = place(&mut world, "minecraft:birch_fence_gate", top(p(0, -1, -2)));
        assert_eq!(open_powered(&world, gate), (true, true));
        // A door powered only at its upper half (the block next to it at y 1).
        let high = place(&mut world, "minecraft:iron_door", top(p(-1, -1, 3)));
        assert_eq!(high, p(-1, 0, 3));
        assert!(!has_neighbor_signal(&world, high));
        assert_eq!(open_powered(&world, high), (true, true));
        assert_eq!(
            open_powered(&world, relative(high, Direction::Up)),
            (true, true)
        );
        // Lamps.
        world.put(p(3, 0, 0), s("redstone_block"));
        let lamp = place(&mut world, "minecraft:redstone_lamp", top(p(3, -1, 1)));
        assert!(get_bool(world.state(lamp), "lit"));
        let dark = place(&mut world, "minecraft:redstone_lamp", top(p(-3, -1, -3)));
        assert!(!get_bool(world.state(dark), "lit"));
        // Unpowered placements stay closed.
        let closed = place(&mut world, "minecraft:oak_trapdoor", top(p(-3, -1, 0)));
        assert_eq!(open_powered(&world, closed), (false, false));
        // Placing makes no toggle sound, only place sounds.
        assert!(
            sound_names(&world)
                .iter()
                .all(|name| !name.contains("door.") && !name.contains("fence_gate."))
        );
    }
}
