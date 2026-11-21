//! Living corals' death schedule (design D19; package FA): while dry, a living coral schedules
//! a tick of 60 + `nextInt(40)` (the level random), which [`crate::blocks::coral`] (package CA)
//! runs to turn it into its dead variant if it is still dry.
//!
//! * **Coral blocks** (`CoralBlock`) are wet when one of their six neighbours holds water;
//!   they schedule in `getStateForPlacement` (here at `setPlacedBy`, [`set_placed_by`]: the
//!   placement sees the world read-only, and nothing between the two draws from the level
//!   random) and on every shape update, but not in `onPlace` (a `/setblock` coral block
//!   schedules nothing until a neighbour changes).
//! * **Coral plants, fans and wall fans** are also wet when waterlogged; they schedule in
//!   `onPlace` and on every shape update that keeps them (an unsupported one is removed
//!   first).
//!
//! A pending tick at the position keeps its delay: the new one is dropped, after its delay
//! was drawn (vanilla's order).

use plank_types::BlockPos;

use super::attach;
use super::state::{get_bool, is_water};
use crate::blocks::ShapeUpdate;
use crate::blocks::reactor::{CoralKind, Reactor, reactor};
use crate::loot::random::RandomSource;
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, relative};

/// The shortest delay of a coral's death tick.
pub const DEATH_DELAY_MIN: i32 = 60;
/// The number of possible delays (`60 + nextInt(40)`: 60 to 99).
pub const DEATH_DELAY_SPREAD: i32 = 40;

/// The living coral kind of `state`.
fn living(state: u16) -> Option<CoralKind> {
    match reactor(state) {
        Reactor::Coral(kind) => Some(kind),
        _ => None,
    }
}

/// `scanForWater`: a neighbour holds water (any water fluid), or, for plants and fans, the
/// coral is waterlogged.
pub fn has_water(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let plant = !matches!(living(state), Some(CoralKind::Block));
    (plant && get_bool(state, "waterlogged"))
        || Direction::ALL
            .into_iter()
            .any(|direction| is_water(world.state(relative(pos, direction))))
}

/// Schedules the death tick of the living coral `state` at `pos` when it is dry.
pub fn schedule_death_if_dry(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if living(state).is_none() || has_water(world.as_dyn(), state, pos) {
        return;
    }
    let delay = DEATH_DELAY_MIN + world.context().random.next_int_bounded(DEATH_DELAY_SPREAD);
    schedule_block_tick(world, pos, state, delay);
}

/// `onPlace` of a living coral: plants and fans schedule their death while dry (coral blocks
/// have no `onPlace`).
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (old_state, moved_by_piston);
    if matches!(
        living(state),
        Some(CoralKind::Plant | CoralKind::Fan | CoralKind::WallFan)
    ) {
        schedule_death_if_dry(world, state, pos);
    }
}

/// `CoralBlock.getStateForPlacement`'s schedule, run when a placed coral block is set
/// (see the module documentation).
pub fn set_placed_by(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if living(state) == Some(CoralKind::Block) {
        schedule_death_if_dry(world, state, pos);
    }
}

/// `updateShape` of corals (coral blocks, and the coral plant and wall fan families, living
/// or dead): the attachment rule of plants and fans ([`attach::update_shape`]), then the death
/// schedule of a living coral that stays.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let new_state = match living(state) {
        Some(CoralKind::Block) => state,
        _ => attach::update_shape(world, update),
    };
    if new_state != 0 {
        schedule_death_if_dry(world, state, update.pos);
    }
    new_state
}
