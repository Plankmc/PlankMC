//! Brittle ice (`BrittleIceBlock extends CrackingIceBlock`, 26.4; package MV-B).
//!
//! Brittle ice has an `age` 0..3 like frosted ice, but it cracks when a living entity steps
//! on it, not at random:
//!
//! * A step cracks it only for a living entity that is not in
//!   `#does_not_break_brittle_ice` (frostbite and stray), only while no brittle-ice tick is
//!   already pending at the position (the pending tick is a 24-tick cooldown), and, for a
//!   non-player, only with `mob_griefing` on.
//! * A crack raises the age by one (flags 2), plays `block.brittle_ice.crack`, and at age 0
//!   also sends level event 2014 with the state id (the client's crack particles). At age 3
//!   the block is destroyed without drops (`destroyBlock(pos, false)`).
//! * When the block melted, every neighbouring brittle ice block cracks too, and one that
//!   only aged gets a tick 24 ahead; the stepped block always gets a tick 24 ahead.
//! * The scheduled tick itself does nothing (vanilla inherits the empty `tick`): it only
//!   keeps the cooldown above.
//!
//! The player branch also reads the spawn protection of the player's facts, so a player
//! inside it neither cracks the ice nor starts the cooldown.

use plank_types::BlockPos;

use crate::blocks::families::state::{get_int, with_int};
use crate::entity::EntityRef;
use crate::entity::physics::inside::ContactBody;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::ticks::{TickKind, has_scheduled_tick, schedule_block_tick};
use crate::world::{BlockWorld, Direction, block_id, destroy_block, relative};

/// The age of the oldest state: the next crack destroys the block.
pub const MAX_AGE: i32 = 3;
/// The cooldown after a step (`BrittleIceBlock.TICK_DELAY`).
pub const TICK_DELAY: i32 = 24;
/// Level event of the first crack (`LevelEvent.PARTICLES_ICE_CRACK`, 2014).
pub const CRACK_EVENT: i32 = 2014;
/// The cracking sound.
const CRACK_SOUND: &str = "minecraft:block.brittle_ice.crack";
/// Entities whose steps do not crack brittle ice.
const DOES_NOT_BREAK: &str = "minecraft:does_not_break_brittle_ice";

/// `BrittleIceBlock.stepOn`; see the module documentation.
pub fn step_on(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, entity: EntityRef) {
    let Some(body) = body_of(world, entity) else {
        return;
    };
    crack(world, state, pos, &body);
}

/// The cracking of one step of `body`.
fn crack(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, body: &ContactBody) {
    if !should_crack(world, body, pos)
        || has_scheduled_tick(world, TickKind::Block, pos, block_id(state))
    {
        return;
    }
    if slightly_melt(world, state, pos) {
        propagate_melting(world, state, pos);
    }
    schedule_block_tick(world, pos, state, TICK_DELAY);
}

/// `BrittleIceBlock.shouldEntityIncreaseCracking`: a living entity not in
/// `#does_not_break_brittle_ice`; a player inside spawn protection does not crack it, and a
/// non-player needs `mob_griefing`.
fn should_crack(world: &dyn BlockWorld, body: &ContactBody, pos: BlockPos) -> bool {
    if !body.living || type_tagged(body.type_id, DOES_NOT_BREAK) {
        return false;
    }
    match body.entity {
        EntityRef::Player(id) => !world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .and_then(|player| player.spawn_protection)
            .is_some_and(|protection| protection.protects(pos)),
        EntityRef::Stored(_) => world.context_ref().rules.mob_griefing,
    }
}

/// Whether `type_id` is in the entity type tag `tag`.
fn type_tagged(type_id: i32, tag: &'static str) -> bool {
    let (Some(tag), Ok(id)) = (
        plank_data::tags::static_tag("minecraft:entity_type", tag),
        u32::try_from(type_id),
    ) else {
        return false;
    };
    tag.contains(id)
}

/// The body of `entity` (a stored record or a player's facts).
fn body_of(world: &dyn BlockWorld, entity: EntityRef) -> Option<ContactBody> {
    match entity {
        EntityRef::Stored(id) => ContactBody::of_stored(world, id),
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|p| p.entity_id == id)
            .map(ContactBody::of_player),
    }
}

/// `CrackingIceBlock.propagateMelting`: every neighbouring brittle ice block cracks, and one
/// that only aged is scheduled 24 ahead.
fn propagate_melting(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let this = block_id(state);
    for direction in Direction::ALL {
        let neighbour_pos = relative(pos, direction);
        let neighbour = world.state(neighbour_pos);
        if block_id(neighbour) == this && !slightly_melt(world, neighbour, neighbour_pos) {
            schedule_block_tick(world, neighbour_pos, neighbour, TICK_DELAY);
        }
    }
}

/// `CrackingIceBlock.slightlyMelt`: below age 3 the age goes up (flags 2) with the crack sound
/// and, at age 0, the crack level event, and `false`; at age 3 it is destroyed and `true`.
fn slightly_melt(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let age = get_int(state, "age").unwrap_or(0);
    if age >= MAX_AGE {
        destroy_block(world, pos, false, None, crate::world::flags::UPDATE_LIMIT);
        return true;
    }
    let older = with_int(state, "age", age + 1);
    world.set_block_default(pos, older, UpdateFlags::CLIENTS);
    crate::blocks::sign::play_block_sound(world, pos, CRACK_SOUND);
    if age == 0 {
        world.context().events.push(WorldEvent::LevelEvent {
            event: CRACK_EVENT,
            pos,
            data: i32::from(state),
            global: false,
            except: None,
        });
    }
    // 26.4: `level.gameEvent(BLOCK_CHANGE, pos, Context.of(state))` - after the block, the
    // sound and the particle event, with the OLD state.
    world.post_game_event(
        crate::world::game_event::GameEvent::BLOCK_CHANGE,
        crate::world::game_event::block_center(pos),
        &crate::world::game_event::GameEventContext::of_state(state),
    );
    false
}

#[cfg(test)]
mod tests;
