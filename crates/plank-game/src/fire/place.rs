//! The fire family (design D20, D22; package FI): `BaseFireBlock.getState` (soul fire on
//! `#soul_fire_base_blocks`, otherwise fire with side flags towards flammable neighbours),
//! survival, shape updates, `onPlace` (nether portal lighting, the survival check, fire's first
//! tick), breaking fire by hand (level event 1009) and `BaseFireBlock.canBePlacedAt` (the
//! fire starters' test).
//!
//! * **Placement state** ([`get_state`]): soul fire on soul sand or soul soil; otherwise fire,
//!   whose five side flags (north, east, south, west, up) point at the neighbours that can burn
//!   when the block below neither burns nor has a sturdy top ([`fire_state_for_placement`]).
//! * **Survival**: fire needs a sturdy top below or a neighbour that can burn; soul fire needs
//!   its base. A shape update removes fire that cannot survive and otherwise recomputes its
//!   placement state with the same age ([`state_with_age`]: fire whose base became soul soil
//!   turns into soul fire).
//! * **`onPlace`** (a new fire or soul fire block, not an age change): in a dimension with
//!   portals an empty obsidian frame around it becomes a nether portal
//!   ([`portal::find_empty_portal_shape`], X axis first); otherwise fire that cannot survive is
//!   removed. Fire then schedules its tick (30 + `nextInt(10)` of the level random, also when
//!   it lit a portal or removed itself); soul fire never ticks.
//! * **Breaking** by hand: level event 1009 for every player in range, the breaker included;
//!   fire spawns no break particles (`spawnDestroyByEntityParticles` does nothing, so no 2001:
//!   [`spawns_destroy_particles`]).

use plank_data::shapes::Face;
use plank_types::BlockPos;

use super::{
    EXTINGUISH_EVENT, FIRE_TICK_DELAY, FIRE_TICK_SPREAD, can_burn, fire_default, is_fire,
    is_portal_frame, is_soul_fire, is_soul_fire_base, portal, soul_fire_default,
};
use crate::blocks::ShapeUpdate;
use crate::blocks::families::state::{
    self, Axis, axis, counter_clockwise, get_int, is_horizontal, with_bool, with_int,
};
use crate::interaction::place_context::PlaceContext;
use crate::loot::random::RandomSource;
use crate::world::events::WorldEvent;
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, relative, remove_block};

/// The infiniburn tag of the end's dimension type; the only vanilla dimension without nether
/// portals ([`in_portal_dimension`]).
const END_INFINIBURN: &str = "minecraft:infiniburn_end";

/// The side flags of fire, with the direction each points at (`PROPERTY_BY_DIRECTION`
/// without down).
const SIDE_FLAGS: [(Direction, &str); 5] = [
    (Direction::North, "north"),
    (Direction::East, "east"),
    (Direction::South, "south"),
    (Direction::West, "west"),
    (Direction::Up, "up"),
];

/// `getStateForPlacement`: fire's own (`FireBlock`: never soul fire) for fire, the base
/// class's ([`get_state`]) for soul fire.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    Some(if is_fire(state) {
        fire_state_for_placement(world, pos)
    } else {
        get_state(world, pos)
    })
}

/// `BaseFireBlock.getState(level, pos)`: soul fire on `#soul_fire_base_blocks`, otherwise
/// [`fire_state_for_placement`].
pub fn get_state(world: &dyn BlockWorld, pos: BlockPos) -> u16 {
    if is_soul_fire_base(world.state(relative(pos, Direction::Down))) {
        soul_fire_default()
    } else {
        fire_state_for_placement(world, pos)
    }
}

/// `FireBlock.getStateForPlacement(level, pos)`: age 0; when the block below neither burns
/// nor has a sturdy top, each side flag is set when the neighbour on that side can burn.
pub fn fire_state_for_placement(world: &dyn BlockWorld, pos: BlockPos) -> u16 {
    let fire = fire_default();
    let below = world.state(relative(pos, Direction::Down));
    if can_burn(below) || state::sturdy(below, Face::Up) {
        return fire;
    }
    SIDE_FLAGS.iter().fold(fire, |result, &(direction, flag)| {
        with_bool(
            result,
            flag,
            can_burn(world.state(relative(pos, direction))),
        )
    })
}

/// `FireBlock.getStateWithAge`: the placement state at `pos` ([`get_state`]) with `age` when
/// it is fire (soul fire has no age).
pub fn state_with_age(world: &dyn BlockWorld, pos: BlockPos, age: i32) -> u16 {
    let placed = get_state(world, pos);
    if is_fire(placed) {
        with_int(placed, "age", age)
    } else {
        placed
    }
}

/// `FireBlock.isValidFireLocation`: some neighbour can burn.
pub fn is_valid_fire_location(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    Face::ALL
        .iter()
        .any(|&direction| can_burn(world.state(relative(pos, direction))))
}

/// `canSurvive` of fire (a sturdy top below, or a neighbour that can burn) and of soul fire
/// (its base below).
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let below = world.state(relative(pos, Direction::Down));
    if is_soul_fire(state) {
        return is_soul_fire_base(below);
    }
    state::sturdy(below, Face::Up) || is_valid_fire_location(world, pos)
}

/// `updateShape`: air when the block cannot survive; otherwise fire recomputes its placement
/// state keeping its age ([`state_with_age`]) and soul fire stays soul fire.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let (state, pos) = (update.state, update.pos);
    let world = world.as_dyn();
    if !can_survive(world, state, pos) {
        return 0;
    }
    if is_soul_fire(state) {
        soul_fire_default()
    } else {
        state_with_age(world, pos, get_int(state, "age").unwrap_or(0))
    }
}

/// `onPlace` of fire and soul fire; see the module documentation.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    base_on_place(world, state, pos, old_state);
    if is_fire(state) {
        let delay = FIRE_TICK_DELAY + world.context().random.next_int_bounded(FIRE_TICK_SPREAD);
        schedule_block_tick(world, pos, state, delay);
    }
}

/// `BaseFireBlock.onPlace`: a new block (not a state change of the same block) lights an empty
/// portal frame, or is removed when it cannot survive.
fn base_on_place(world: &mut dyn BlockWorld, placed: u16, at: BlockPos, previous: u16) {
    // A state change of the same block is not a placement: it neither lights a portal nor
    // faces removal here.
    if state::same_block(previous, placed) {
        return;
    }
    // Only a dimension with portals searches for an empty frame, starting along x; lighting
    // that frame takes precedence over the survival removal below.
    let empty_frame = if in_portal_dimension(world.as_dyn()) {
        portal::find_empty_portal_shape(world.as_dyn(), at, Axis::X)
    } else {
        None
    };
    if let Some(frame) = empty_frame {
        portal::create_portal_blocks(world, &frame);
        return;
    }
    if !can_survive(world.as_dyn(), placed, at) {
        remove_block(world, at, false);
    }
}

/// `BaseFireBlock.inPortalDimension`: the overworld or the nether. The domain knows the
/// dimension by its type's facts; of the vanilla types only the end's (infiniburn
/// `#infiniburn_end`) has no portals.
pub fn in_portal_dimension(world: &dyn BlockWorld) -> bool {
    world.context_ref().environment.infiniburn != END_INFINIBURN
}

/// `BaseFireBlock.playerWillDestroy`: level event 1009 for everyone in range (26.3; 26.4
/// dropped the override, so the extinguish sound follows the entity sound rules instead).
pub fn player_will_destroy(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
    let _ = (state, player);
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        return;
    }
    world.context().events.push(WorldEvent::LevelEvent {
        event: EXTINGUISH_EVENT,
        pos,
        data: 0,
        global: false,
        except: None,
    });
}

/// Whether breaking `state` spawns break particles (level event 2001): every block but fire
/// and soul fire, whose `spawnDestroyByEntityParticles` does nothing (`Level.destroyBlock` and
/// `Block.playerWillDestroy` both go through it).
pub fn spawns_destroy_particles(state: u16) -> bool {
    // 26.4 removed BaseFireBlock's empty override too, so fire sends the normal 2001 event.
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        return true;
    }
    !(is_fire(state) || is_soul_fire(state))
}

/// `BaseFireBlock.canBePlacedAt(level, pos, forward)`: `pos` is air, and fire placed there
/// survives or completes a portal frame (`is_portal`). `random` is the level random (a
/// vertical `forward` draws the portal's preferred axis).
pub fn can_be_placed_at(
    world: &dyn BlockWorld,
    pos: BlockPos,
    forward: Direction,
    random: &mut dyn RandomSource,
) -> bool {
    if !state::is_air(world.state(pos)) {
        return false;
    }
    // 26.4 also requires the position to be inside the build bounds (for the survive test).
    let survives = if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        world.in_valid_bounds(pos) && can_survive(world, get_state(world, pos), pos)
    } else {
        can_survive(world, get_state(world, pos), pos)
    };
    survives || is_portal(world, pos, forward, random)
}

/// `BaseFireBlock.isPortal`: in a dimension with portals, the first neighbour (in direction
/// order) that is a frame block decides: an empty frame around `pos` exists, preferring the
/// axis counter-clockwise of a horizontal `forward`, or a random horizontal axis
/// (`nextInt(2)`: X, Z) for a vertical one.
fn is_portal(
    world: &dyn BlockWorld,
    pos: BlockPos,
    forward: Direction,
    random: &mut dyn RandomSource,
) -> bool {
    let next_to_frame = Face::ALL
        .iter()
        .any(|&face| is_portal_frame(world.state(relative(pos, face))));
    if !in_portal_dimension(world) || !next_to_frame {
        return false;
    }
    let preferred = if is_horizontal(forward) {
        axis(counter_clockwise(forward))
    } else if random.next_int_bounded(2) == 0 {
        Axis::X
    } else {
        Axis::Z
    };
    portal::find_empty_portal_shape(world, pos, preferred).is_some()
}
