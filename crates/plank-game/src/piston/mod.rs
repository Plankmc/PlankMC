//! Pistons (M9 design D32, RS §1.13): the base ([`base`]), the structure resolver
//! ([`resolver`]), the moving piston block entity and its ticker ([`moving`]) and the head
//! ([`head`]). Entities are neither pushed nor dragged yet: [`entities`] holds the M10
//! seam (D40), called from the moving piston's tick.
//!
//! # One push, tick by tick (spikes S3 and S4)
//!
//! A piston reacts to power changes by queuing a block event (0 extend, 1 retract, 2 retract
//! while the arm is still moving; [`base`]). In the block-event phase of tick T the event moves
//! the blocks: every moved block becomes a `moving_piston` with a [`moving::MovingPiston`] block
//! entity, the base is written extended (or becomes a moving piston itself on a retraction),
//! the piston sound plays and the `block_event` packet follows. Paper writes each old position
//! of a moved block to air with a client update at once, so the broadcast after T carries the
//! base (on an extension) and every position a moved block left, in its state at broadcast
//! time (a `moving_piston` where another block or the head now passes, air where nothing
//! does). The moving block entities advance by 0.5 per block-entity phase (T, T + 1) and land
//! in T + 2's, which the broadcast after it shows; nothing is sent in between.
//!
//! # Paper's changes
//!
//! With `allow-piston-duplication` and `allow-permanent-block-break-exploits` off (Paper's
//! defaults, hard-wired by D2):
//!
//! * an event whose facing is not the piston's current facing does nothing ([`base`]);
//! * a non-sticky piston removes its head only when it is exactly the default head of its
//!   facing, and otherwise resends the head's position to clients ([`base`]);
//! * a block is pushable only when the block one further along the move is inside the world
//!   border too ([`resolver::is_pushable`]);
//! * each moved state is read again when its moving piston is created, and its old position
//!   becomes air at once with a client update ([`base`]);
//! * a moving piston that lands as air writes its moved state with a client update before
//!   destroying it ([`moving`]).

pub mod base;
pub mod entities;
pub mod head;
pub mod moving;
pub mod resolver;

#[cfg(test)]
mod tests;

use std::sync::OnceLock;

use plank_types::BlockPos;

use crate::blocks::families::state::{default_of, get_dir, with, with_dir};
use crate::world::{Direction, block_id};

/// The `minecraft:block` ids of the blocks pistons single out.
struct Ids {
    piston: u32,
    sticky_piston: u32,
    head: u32,
    moving: u32,
    slime: u32,
    honey: u32,
}

fn ids() -> &'static Ids {
    static IDS: OnceLock<Ids> = OnceLock::new();
    IDS.get_or_init(|| {
        let id = |name: &str| default_of(name).map_or(u32::MAX, block_id);
        Ids {
            piston: id("minecraft:piston"),
            sticky_piston: id("minecraft:sticky_piston"),
            head: id("minecraft:piston_head"),
            moving: id("minecraft:moving_piston"),
            slime: id("minecraft:slime_block"),
            honey: id("minecraft:honey_block"),
        }
    })
}

/// A piston or a sticky piston (the base).
pub fn is_base(state: u16) -> bool {
    let block = block_id(state);
    block == ids().piston || block == ids().sticky_piston
}

/// A sticky piston (the base).
pub fn is_sticky_base(state: u16) -> bool {
    block_id(state) == ids().sticky_piston
}

/// A piston head.
pub fn is_head(state: u16) -> bool {
    block_id(state) == ids().head
}

/// A moving piston (`minecraft:moving_piston`).
pub fn is_moving(state: u16) -> bool {
    block_id(state) == ids().moving
}

/// A slime block.
pub fn is_slime(state: u16) -> bool {
    block_id(state) == ids().slime
}

/// A honey block.
pub fn is_honey(state: u16) -> bool {
    block_id(state) == ids().honey
}

/// The `minecraft:block` id of the piston head.
pub fn head_block() -> u32 {
    ids().head
}

/// The `facing` of a piston, head or moving piston (down for a state without one).
pub fn facing(state: u16) -> Direction {
    get_dir(state, "facing").unwrap_or(Direction::Down)
}

/// `moving_piston[facing=…, type=…]`; `sticky` gives `type=sticky`.
pub fn moving_state(facing: Direction, sticky: bool) -> u16 {
    let state = plank_data::default_state!("minecraft:moving_piston").unwrap_or(0);
    with(with_dir(state, "facing", facing), "type", type_name(sticky))
}

/// `piston_head[facing=…, short=false, type=…]`, the head an extension carries out.
pub fn head_state(facing: Direction, sticky: bool) -> u16 {
    let state = plank_data::default_state!("minecraft:piston_head").unwrap_or(0);
    with(with_dir(state, "facing", facing), "type", type_name(sticky))
}

/// The `type` value of heads and moving pistons.
fn type_name(sticky: bool) -> &'static str {
    if sticky { "sticky" } else { "normal" }
}

/// `Direction.from3DDataValue`: down 0, up 1, north 2, south 3, west 4, east 5, the value
/// taken modulo 6 and made positive.
pub fn from_3d_data(value: i32) -> Direction {
    let index = usize::try_from((value % 6).unsigned_abs()).unwrap_or(0);
    Direction::ALL[index]
}

/// The 3D data value of a direction: the parameter of the pistons' block events.
pub fn data_3d(direction: Direction) -> i32 {
    direction as i32
}

/// `pos` moved `distance` blocks towards `direction`.
pub fn offset(pos: BlockPos, direction: Direction, distance: i32) -> BlockPos {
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

/// Whether two directions lie on one axis.
pub fn same_axis(a: Direction, b: Direction) -> bool {
    a == b || a == b.opposite()
}
