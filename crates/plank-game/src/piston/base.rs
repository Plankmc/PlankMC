//! The piston base (`PistonBaseBlock`, M9 design D32, RS §1.13.1–§1.13.4, spikes S3 and S4).
//!
//! # Power and queuing
//!
//! A piston is powered when a neighbour other than the one in front signals into it (D U N S
//! W E), when it signals into itself from below (never: pistons are not conductors), or when a
//! neighbour of the block *above* it other than the piston signals into that block
//! (quasi-connectivity, [`neighbor_signal`]). It only looks when it is updated (a neighbour or
//! placement update, or a change of block at its position without a block entity there), so
//! power reaching the block above without updating the piston leaves it "budded".
//!
//! `checkIfExtend` queues block events: powered and retracted, and an extension would resolve
//! → event 0; unpowered and extended → event 1, or 2 when the block two ahead is a moving
//! piston of the same facing still extending whose previous progress is below 0.5, or that
//! already ticked this game tick, or while the level handles its tick (`handling_tick`, the
//! block ticks to the block events). Equal events are queued once.
//!
//! # The events (`triggerEvent`)
//!
//! Paper first drops an event whose facing is not the piston's current facing. Then a powered
//! piston turns a retraction into an `extended` write with flags 2 and an unpowered one ignores
//! an extension (no packet either way). Event 0 moves the blocks ([`move_blocks`]), writes the
//! base extended (flags 67) and plays `block.piston.extend` (volume 0.5, pitch 0.6 + 0.25 ×
//! the level random). Events 1 and 2 finish an arm still moving in front, turn the base into a
//! moving piston (flags 276) carrying the retracted piston, update its neighbours and their
//! shapes, then: a sticky piston finishes a block two ahead still moving out (the block is
//! "spat" there), or pulls the block two ahead back (event 1 only, a block that moves with
//! push-pull or a retracted piston), or else removes its head; a non-sticky piston removes its
//! head — Paper: only when it is exactly the default head of this facing, otherwise it resends
//! the head's position to clients. `block.piston.contract` follows (0.5, 0.6 + 0.15 × random).
//! Every event that gets this far returns `true`: the `block_event` packet goes out after the
//! sound.
//!
//! Game events: an extension that moved posts `block_activate` after its sound (the extended
//! base), a retraction `block_deactivate` after its sound (the moving piston the base became),
//! and every block a move destroys posts `block_destroy` as soon as it is air, before anything
//! is pushed.
//!
//! # The move ([`move_blocks`])
//!
//! Vanilla's sequence with Paper's change; see the function.

use plank_data::physics::PushReaction;
use plank_types::BlockPos;

use super::moving::{self, MovingPiston};
use super::resolver::{self, is_pushable, push_reaction};
use super::{
    data_3d, facing, from_3d_data, head_block, head_state, is_base, is_head, is_moving,
    is_sticky_base, moving_state, offset,
};
use crate::blocks::families::state::{default_state, get_bool, is_air, with_bool, with_dir};
use crate::blocks::shape_update::update_neighbour_shapes;
use crate::interaction::place_context::{PlaceContext, Placer};
use crate::loot::random::RandomSource;
use crate::redstone::interact::play_sound;
use crate::redstone::signal::has_signal;
use crate::util::java_hash::BlockPosMap;
use crate::world::block_events::block_event;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, block_id, relative, remove_block, updater};

/// The air state.
const AIR: u16 = 0;

/// Flags of the extended base: neighbours, clients, piston move (67).
const EXTENDED: UpdateFlags = UpdateFlags(67);

/// Flags of the base becoming a moving piston on a retraction, and of the head removed before
/// a pull: invisible, known shape, no block-entity side effects (276).
const QUIET: UpdateFlags = UpdateFlags(276);

/// Flags of a moving piston written by a move: invisible, piston move, no block-entity side
/// effects (324). Shape updates run.
const MOVING: UpdateFlags = UpdateFlags(324);

/// Flags of a destroyed block's air: clients, known shape (18).
const DESTROYED: UpdateFlags = UpdateFlags(18);

/// Flags of Paper's air at a moved block's old position: clients, known shape, piston move, no
/// `onPlace` (594).
const LEFT: UpdateFlags = UpdateFlags(594);

/// Flags of a vacated position's air: clients, known shape, piston move (82).
const VACATED: UpdateFlags = UpdateFlags(82);

/// `getStateForPlacement` (pistons): facing away from where the player looks, retracted.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = world;
    let facing = context.nearest_looking_direction().opposite();
    Some(with_bool(
        with_dir(state, "facing", facing),
        "extended",
        false,
    ))
}

/// `setPlacedBy` (pistons): `checkIfExtend`.
pub fn set_placed_by(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    placer: Option<&Placer>,
) {
    let _ = placer;
    check_if_extend(world, state, pos);
}

/// `onPlace` (pistons): a new piston block (not a state change of one) with no block entity at
/// its position runs `checkIfExtend` (a retracted base landing does).
pub fn on_place(
    world: &mut dyn BlockWorld,
    placed_state: u16,
    piston_pos: BlockPos,
    previous_state: u16,
    pushed_by_piston: bool,
) {
    let _ = pushed_by_piston;
    // A state change of the same piston block is not a placement. Only a genuinely new
    // block runs the extend check, and only into a position nothing already lives at:
    // the block-entity test is reached only once the new-block test has passed.
    let genuinely_new = block_id(previous_state) != block_id(placed_state);
    if genuinely_new && world.block_entity(piston_pos).is_none() {
        check_if_extend(world, placed_state, piston_pos);
    }
}

/// `neighborChanged` (pistons): `checkIfExtend`.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (source_block, moved_by_piston);
    check_if_extend(world, state, pos);
}

/// `getNeighborSignal`: whether the piston at `piston_pos` facing `piston_facing` is
/// powered, with quasi-connectivity; see the module documentation.
pub fn neighbor_signal(
    world: &dyn BlockWorld,
    piston_pos: BlockPos,
    piston_facing: Direction,
) -> bool {
    // A scan asks, in `Direction::ALL` order, every side of a cell except the omitted
    // one for a signal into that cell, stopping at the first side that answers. The
    // three tests below run left to right and stop at the first that answers: the
    // piston's own neighbours (the side it faces omitted), the piston's cell itself
    // asked from below, then the neighbours of the cell above the piston (the side
    // below that cell omitted). That sequence is the quasi-connectivity rule.
    let any_live_side = |neighbour_cell: BlockPos, omit_side: Direction| {
        Direction::ALL.into_iter().any(|side| {
            side != omit_side && has_signal(world, relative(neighbour_cell, side), side)
        })
    };
    any_live_side(piston_pos, piston_facing)
        || has_signal(world, piston_pos, Direction::Down)
        || any_live_side(relative(piston_pos, Direction::Up), Direction::Down)
}

/// `checkIfExtend`: queues event 0, 1 or 2; see the module documentation.
pub fn check_if_extend(world: &mut dyn BlockWorld, base_state: u16, piston_pos: BlockPos) {
    // Power and the extended flag are read once, before either branch, so the branch
    // taken cannot be skewed by the other branch's reads. The resolver runs only on
    // the extend path, ahead of its event 0.
    let outward = facing(base_state);
    let power_arriving = neighbor_signal(world.as_dyn(), piston_pos, outward);
    let head_is_out = get_bool(base_state, "extended");
    if !power_arriving && head_is_out {
        let retract_number = retract_event_number(world, piston_pos, outward);
        block_event(
            world,
            piston_pos,
            base_state,
            retract_number,
            data_3d(outward),
        );
    } else if power_arriving
        && !head_is_out
        && resolver::resolve(world.as_dyn(), piston_pos, outward, true).is_some()
    {
        block_event(world, piston_pos, base_state, 0, data_3d(outward));
    }
}

/// The event number a retracted, extended piston queues (1, or 2 while the arm two ahead is still moving out).
fn retract_event_number(
    world: &mut dyn BlockWorld,
    piston_pos: BlockPos,
    piston_facing: Direction,
) -> i32 {
    let beyond_head = offset(piston_pos, piston_facing, 2);
    let beyond_head_state = world.state(beyond_head);
    let mut retract_number = 1;
    if is_moving(beyond_head_state)
        && super::facing(beyond_head_state) == piston_facing
        && let Some(outbound_arm) = moving::get(world, beyond_head)
        && outbound_arm.extending
        && (outbound_arm.previous_progress < 0.5
            || world.game_time() == outbound_arm.last_ticked
            || world.context_ref().handling_tick)
    {
        retract_number = 2;
    }
    retract_number
}

/// `triggerEvent` (pistons): runs event 0, 1 or 2; `true` sends the `block_event` packet. See
/// the module documentation.
pub fn trigger_event(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    b0: i32,
    b1: i32,
) -> bool {
    let facing = facing(state);
    let queued_as = from_3d_data(b1 & 7);
    // Paper: the piston was replaced or turned since the event was queued.
    let unsupported = world.context_ref().environment.unsupported;
    if facing != queued_as && !unsupported.allow_permanent_block_break_exploits {
        return false;
    }
    let extended = with_bool(state, "extended", true);
    let powered = neighbor_signal(world.as_dyn(), pos, facing);
    if powered && (b0 == 1 || b0 == 2) {
        world.set_block_default(pos, extended, UpdateFlags::CLIENTS);
        return false;
    }
    if !powered && b0 == 0 {
        return false;
    }
    let sticky = is_sticky_base(state);
    if b0 == 0 {
        if !move_blocks(world, pos, facing, true, sticky) {
            return false;
        }
        world.set_block_default(pos, extended, EXTENDED);
        let pitch = world.context().random.next_float() * 0.25 + 0.6;
        play_sound(
            world,
            pos,
            "minecraft:block.piston.extend",
            SoundSource::Blocks,
            0.5,
            pitch,
            None,
        );
        post_block(world, GameEvent::BLOCK_ACTIVATE, pos, extended);
    } else if b0 == 1 || b0 == 2 {
        retract(world, state, pos, b0, queued_as);
        let pitch = world.context().random.next_float() * 0.15 + 0.6;
        play_sound(
            world,
            pos,
            "minecraft:block.piston.contract",
            SoundSource::Blocks,
            0.5,
            pitch,
            None,
        );
        // The state the base holds while the arm comes back.
        let moving = moving_state(facing, sticky);
        post_block(world, GameEvent::BLOCK_DEACTIVATE, pos, moving);
    }
    true
}

/// A piston's game event at the centre of `pos`, with `state` as the affected block.
fn post_block(world: &mut dyn BlockWorld, event: GameEvent, pos: BlockPos, state: u16) {
    world.post_game_event(event, block_center(pos), &GameEventContext::of_state(state));
}

/// The body of events 1 and 2 before the sound; see the module documentation.
fn retract(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, b0: i32, queued_as: Direction) {
    let facing = facing(state);
    let sticky = is_sticky_base(state);
    let arm = relative(pos, facing);
    // An extension still moving out in front ends where it is.
    moving::final_tick(world, arm);
    let base = moving_state(facing, sticky);
    world.set_block_default(pos, base, QUIET);
    let retracted = with_dir(default_state(state), "facing", queued_as);
    moving::create(
        world,
        pos,
        MovingPiston::new(retracted, facing, false, true),
    );
    updater::update_neighbors_at(world, pos, block_id(base), None);
    update_neighbour_shapes(world, base, pos, UpdateFlags::CLIENTS, UPDATE_LIMIT);
    if sticky {
        let ahead = offset(pos, facing, 2);
        let ahead_state = world.state(ahead);
        if is_moving(ahead_state)
            && let Some(moving) = moving::get(world, ahead)
            && moving.direction == facing
            && moving.extending
        {
            // A block still moving out is left where it is ("spat").
            moving::final_tick(world, ahead);
            return;
        }
        let pullable = b0 == 1
            && !is_air(ahead_state)
            && is_pushable(
                world.as_dyn(),
                ahead_state,
                ahead,
                facing.opposite(),
                false,
                facing,
            )
            && (push_reaction(ahead_state) == Some(PushReaction::PushPull) || is_base(ahead_state));
        if pullable {
            move_blocks(world, pos, facing, false, sticky);
        } else {
            remove_block(world, arm, false);
        }
    } else if world
        .context_ref()
        .environment
        .unsupported
        .allow_permanent_block_break_exploits
        || world.state(arm) == head_state(facing, false)
    {
        remove_block(world, arm, false);
    } else {
        // Paper: a headless piston breaks nothing; clients get the position again.
        world.block_changed(arm);
    }
}

/// One pushed block: `destination` becomes the moving piston and `old` empties. Paper reads
/// the block again after the destination is written and empties `old` at once; with
/// `allow-piston-duplication` it keeps what was read before the move (`piston`) and leaves
/// `old` to the vacated positions. Returns the state the later updates name.
fn move_block(
    world: &mut dyn BlockWorld,
    vacated: &mut BlockPosMap<u16>,
    old: BlockPos,
    destination: BlockPos,
    piston: MovingPiston,
) -> u16 {
    let unsupported = world.context_ref().environment.unsupported;
    let before = world.state(old);
    let moving_block = moving_state(piston.direction, false);
    world.set_block_default(destination, moving_block, MOVING);
    if unsupported.allow_piston_duplication {
        moving::create(world, destination, piston);
        return before;
    }
    let moved = world.state(old);
    if let Some(entry) = vacated.get_mut(old) {
        *entry = moved;
    }
    let piston = MovingPiston {
        moved_state: moved,
        ..piston
    };
    moving::create(world, destination, piston);
    world.set_block_default(old, AIR, LEFT);
    moved
}

/// `moveBlocks` for the piston at `pos` facing `facing`: `false` when the structure cannot
/// move. In order:
///
/// 1. on a retraction, a head in front becomes air (flags 276);
/// 2. the structure is resolved ([`resolver::resolve`]); each pushed position goes into the
///    vacated map (Java `HashMap` order, [`BlockPosMap`]) with its state;
/// 3. destroyed blocks, last found first: their drops, then air with flags 18;
/// 4. pushed blocks, last listed first: the destination leaves the vacated map and becomes a
///    moving piston (flags 324: its neighbours' shapes update); Paper then reads the block's
///    state again (keeping it in the map), gives the moving piston its block entity with that
///    state, and writes the old position air at once (flags 594: clients, so the broadcast
///    after the tick shows what then stands there); see `move_block`;
/// 5. on an extension, the head position leaves the map and becomes a moving piston of the
///    piston's type carrying the head (flags 324);
/// 6. every position left in the map becomes air (flags 82; a no-op after Paper's writes), then
///    in map order: the old state's indirect shape updates, air's six shape updates and air's
///    indirect ones (flags 2);
/// 7. destroyed blocks, last found first: their removal hook, indirect shape updates and a
///    six-neighbour update with the destroyed block as source;
/// 8. pushed blocks, last listed first: a six-neighbour update from each old position with the
///    moved block as source; on an extension, one from the head position (source: the head).
pub fn move_blocks(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    facing: Direction,
    extending: bool,
    sticky: bool,
) -> bool {
    let arm = relative(pos, facing);
    if !extending && is_head(world.state(arm)) {
        world.set_block_default(arm, AIR, QUIET);
    }
    let Some(structure) = resolver::resolve(world.as_dyn(), pos, facing, extending) else {
        return false;
    };
    // Paper's `allow-piston-duplication` moves these, whatever becomes of the blocks since.
    let read: Vec<u16> = structure.to_push.iter().map(|&p| world.state(p)).collect();
    let mut vacated = BlockPosMap::new();
    for (&old, &state) in structure.to_push.iter().zip(&read) {
        vacated.insert(old, state);
    }
    let movement = if extending { facing } else { facing.opposite() };
    // The source blocks of step 7 and 8, in the order they are used.
    let mut sources = Vec::with_capacity(structure.to_push.len() + structure.to_destroy.len());

    for &destroyed in structure.to_destroy.iter().rev() {
        let state = world.state(destroyed);
        let record = WorldEvent::drop_resources(world, destroyed, state, None);
        world.context().events.push(record);
        world.set_block_default(destroyed, AIR, DESTROYED);
        post_block(world, GameEvent::BLOCK_DESTROY, destroyed, state);
        sources.push(state);
    }

    for (&old, &state) in structure.to_push.iter().zip(&read).rev() {
        let destination = relative(old, movement);
        vacated.remove(destination);
        let piston = MovingPiston::new(state, facing, extending, false);
        sources.push(move_block(world, &mut vacated, old, destination, piston));
    }

    if extending {
        vacated.remove(arm);
        world.set_block_default(arm, moving_state(facing, sticky), MOVING);
        moving::create(
            world,
            arm,
            MovingPiston::new(head_state(facing, sticky), facing, true, true),
        );
    }

    let vacated: Vec<(BlockPos, u16)> = vacated.iter().map(|(p, &state)| (p, state)).collect();
    for &(position, _) in &vacated {
        world.set_block_default(position, AIR, VACATED);
    }
    let behaviour = world.behaviour();
    for &(position, old_state) in &vacated {
        behaviour.update_indirect_neighbour_shapes(
            world,
            old_state,
            position,
            UpdateFlags::CLIENTS,
            UPDATE_LIMIT,
        );
        update_neighbour_shapes(world, AIR, position, UpdateFlags::CLIENTS, UPDATE_LIMIT);
        behaviour.update_indirect_neighbour_shapes(
            world,
            AIR,
            position,
            UpdateFlags::CLIENTS,
            UPDATE_LIMIT,
        );
    }

    let mut sources = sources.into_iter();
    for &destroyed in structure.to_destroy.iter().rev() {
        let state = sources.next().unwrap_or(AIR);
        behaviour.affect_neighbors_after_removal(world, state, destroyed, false);
        behaviour.update_indirect_neighbour_shapes(
            world,
            state,
            destroyed,
            UpdateFlags::CLIENTS,
            UPDATE_LIMIT,
        );
        updater::update_neighbors_at(world, destroyed, block_id(state), None);
    }
    for &old in structure.to_push.iter().rev() {
        let state = sources.next().unwrap_or(AIR);
        updater::update_neighbors_at(world, old, block_id(state), None);
    }
    if extending {
        updater::update_neighbors_at(world, arm, head_block(), None);
    }
    true
}
