//! The block mutation seam and its side-effect outbox (D6, D8, D9).
//!
//! [`BlockWorld`] is the only way game rules read and change blocks. The application
//! implements its storage half over the loaded chunks (`plank-app`'s `game/block_world.rs`);
//! the rules half ([`BlockWorld::set_block`], [`destroy_block`], [`remove_block`], ...) is
//! written once here, after vanilla's `Level.setBlock` and `LevelChunk.setBlockState` (BI
//! §4.1):
//!
//! 1. bounds and loaded checks; the chunk write ([`BlockWorld::write_state`]), which reports
//!    the old state and whether the section's emptiness or the light properties changed
//!    (recorded as [`LightWork`](events::LightWork));
//! 2. when the block (not just the state) changed: the old block entity's side effects
//!    (unless [`UpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS`]) and its removal, then
//!    `affectNeighborsAfterRemoval` (with [`UpdateFlags::NEIGHBORS`] or a piston move);
//! 3. `onPlace` (unless [`UpdateFlags::SKIP_ON_PLACE`]), then the new block entity: a
//!    mismatched one is replaced, a missing one created;
//! 4. if the state is still the one written: the client update ([`UpdateFlags::CLIENTS`]),
//!    neighbour updates ([`UpdateFlags::NEIGHBORS`]), shape updates of the six neighbours
//!    (unless [`UpdateFlags::KNOWN_SHAPE`] or the limit is spent) and the POI record.
//!
//! Side effects go to the [`WorldEvents`] outbox of the [`WorldContext`], which also holds
//! the neighbour updater and the scheduled-tick counter that live as long as the level.

pub mod events;
pub mod flags;
pub mod memory;
pub mod ticks;
pub mod updater;

use plank_data::shapes::Aabb;
use plank_types::BlockPos;
use plank_world::{BlockEntity, BlockWrite, ScheduledTicks};

pub use plank_data::shapes::Face as Direction;

use crate::blocks::{self, BlockBehaviour};
use events::{LightWork, WorldEvent, WorldEvents};
use flags::{UPDATE_LIMIT, UpdateFlags};
use updater::NeighborUpdater;

/// Neighbour update order (`NeighborUpdater.UPDATE_ORDER`): W E D U N S.
pub const UPDATE_ORDER: [Direction; 6] = [
    Direction::West,
    Direction::East,
    Direction::Down,
    Direction::Up,
    Direction::North,
    Direction::South,
];

/// Shape update order (`BlockBehaviour.UPDATE_SHAPE_ORDER`): W E N S D U.
pub const UPDATE_SHAPE_ORDER: [Direction; 6] = [
    Direction::West,
    Direction::East,
    Direction::North,
    Direction::South,
    Direction::Down,
    Direction::Up,
];

/// Horizontal world limit: blocks at `|x|` or `|z|` of 30 000 000 or more are out of bounds.
pub const WORLD_BORDER_LIMIT: i32 = 30_000_000;

/// The block next to `pos` in `direction`.
pub const fn relative(pos: BlockPos, direction: Direction) -> BlockPos {
    let (dx, dy, dz) = match direction {
        Direction::Down => (0, -1, 0),
        Direction::Up => (0, 1, 0),
        Direction::North => (0, 0, -1),
        Direction::South => (0, 0, 1),
        Direction::West => (-1, 0, 0),
        Direction::East => (1, 0, 0),
    };
    BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz)
}

/// The `minecraft:block` registry id of the block of `state` (`u32::MAX` for an unknown
/// state, which equals no real block).
pub fn block_id(state: u16) -> u32 {
    plank_data::blocks::block_index(state)
        .and_then(|i| u32::try_from(i).ok())
        .unwrap_or(u32::MAX)
}

/// What the rules keep for as long as the level lives: the side-effect outbox, the neighbour
/// updater and the level-wide scheduled-tick counter.
#[derive(Debug, Default)]
pub struct WorldContext {
    /// The outbox.
    pub events: WorldEvents,
    /// The neighbour updater.
    pub updater: NeighborUpdater,
    /// The next scheduled tick's sub-tick order (`LevelTicks` `nextSubTickCount`).
    pub sub_tick: i64,
}

impl WorldContext {
    /// A context whose updater caps runs at `max_chained_neighbor_updates`.
    pub fn new(max_chained_neighbor_updates: i32) -> Self {
        Self {
            events: WorldEvents::new(),
            updater: NeighborUpdater::new(max_chained_neighbor_updates),
            sub_tick: 0,
        }
    }
}

/// A level's blocks, block entities and scheduled ticks, as the game rules see them.
///
/// Required methods are storage (implemented by the application over its chunks); provided
/// methods are the rules and should not be overridden.
pub trait BlockWorld {
    /// This world as a trait object (implementations return `self`).
    fn as_dyn(&self) -> &dyn BlockWorld;
    /// This world as a mutable trait object (implementations return `self`).
    fn as_dyn_mut(&mut self) -> &mut dyn BlockWorld;

    /// Lowest block Y.
    fn min_y(&self) -> i32;
    /// Height in blocks.
    fn height(&self) -> i32;
    /// Whether the chunk of `pos` is loaded and usable.
    fn is_loaded(&self, pos: BlockPos) -> bool;
    /// The state at `pos`: air in unloaded chunks and outside the build height.
    fn state(&self, pos: BlockPos) -> u16;
    /// Writes a state into a loaded chunk like [`plank_world::Chunk::set_block_state`].
    fn write_state(&mut self, pos: BlockPos, state: u16) -> Option<BlockWrite>;
    /// The block entity at `pos`.
    fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity>;
    /// The block entity at `pos`, mutable (the chunk becomes unsaved).
    fn block_entity_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity>;
    /// Stores a block entity at `pos`, returning the one it replaced.
    fn put_block_entity(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity>;
    /// Removes the block entity at `pos`.
    fn take_block_entity(&mut self, pos: BlockPos) -> Option<BlockEntity>;
    /// `sendBlockUpdated`: queue `pos` for the next chunk broadcast.
    fn block_changed(&mut self, pos: BlockPos);
    /// Whether an entity that blocks building (a player, not a spectator) intersects `aabb`
    /// (absolute coordinates).
    fn obstructing(&self, aabb: &Aabb) -> bool;
    /// The scheduled ticks of the chunk of `pos`, when loaded.
    fn ticks(&self, pos: BlockPos) -> Option<&ScheduledTicks>;
    /// The scheduled ticks of the chunk of `pos`, mutable (the chunk becomes unsaved).
    fn ticks_mut(&mut self, pos: BlockPos) -> Option<&mut ScheduledTicks>;
    /// The level's game time.
    fn game_time(&self) -> i64;
    /// The rules' long-lived state: outbox, updater, sub-tick counter.
    fn context(&mut self) -> &mut WorldContext;
    /// The per-block behaviour (normally [`blocks::vanilla`]).
    fn behaviour(&self) -> &'static dyn BlockBehaviour;

    /// `Level.setBlock(pos, state, flags, limit)`; see the module documentation. Returns
    /// whether the state was written (vanilla's result).
    fn set_block(&mut self, pos: BlockPos, state: u16, flags: UpdateFlags, limit: i32) -> bool {
        set_block(self.as_dyn_mut(), pos, state, flags, limit)
    }

    /// `Level.setBlock(pos, state, flags)` with the default limit (512).
    fn set_block_default(&mut self, pos: BlockPos, state: u16, flags: UpdateFlags) -> bool {
        set_block(self.as_dyn_mut(), pos, state, flags, UPDATE_LIMIT)
    }

    /// `Level.isInValidBounds`: inside the build height and the horizontal world limit.
    fn in_bounds(&self, pos: BlockPos) -> bool {
        let y = i64::from(pos.y) - i64::from(self.min_y());
        (0..i64::from(self.height())).contains(&y)
            && (-WORLD_BORDER_LIMIT..WORLD_BORDER_LIMIT).contains(&pos.x)
            && (-WORLD_BORDER_LIMIT..WORLD_BORDER_LIMIT).contains(&pos.z)
    }
}

/// `Level.setBlock`; see the module documentation.
pub fn set_block(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    flags: UpdateFlags,
    limit: i32,
) -> bool {
    if !world.in_bounds(pos) || !world.is_loaded(pos) {
        return false;
    }
    let Some(write) = world.write_state(pos, state) else {
        return false;
    };
    if !place_in_chunk(world, pos, state, flags, write) {
        return false;
    }
    if world.state(pos) != state {
        return true;
    }
    let old = write.old;
    if flags.contains(UpdateFlags::CLIENTS) {
        world.block_changed(pos);
    }
    if flags.contains(UpdateFlags::NEIGHBORS) {
        updater::update_neighbors_at(world, pos, block_id(old), None);
    }
    if !flags.contains(UpdateFlags::KNOWN_SHAPE) && limit > 0 {
        let neighbour_flags = flags.without(UpdateFlags::SUPPRESS_DROPS | UpdateFlags::NEIGHBORS);
        let behaviour = world.behaviour();
        behaviour.update_indirect_neighbour_shapes(world, old, pos, neighbour_flags, limit - 1);
        blocks::shape_update::update_neighbour_shapes(
            world,
            state,
            pos,
            neighbour_flags,
            limit - 1,
        );
        behaviour.update_indirect_neighbour_shapes(world, state, pos, neighbour_flags, limit - 1);
    }
    if !flags.contains(UpdateFlags::SKIP_POI) {
        world.context().events.poi_changed(pos.section());
    }
    true
}

/// The rules part of `LevelChunk.setBlockState` after the section write: light work, block
/// entity removal and creation, `affectNeighborsAfterRemoval`, `onPlace`. Returns `false`
/// when a side effect replaced the block (vanilla returns `null`).
fn place_in_chunk(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    flags: UpdateFlags,
    write: BlockWrite,
) -> bool {
    let old = write.old;
    let events = &mut world.context().events;
    if let Some(empty) = write.emptiness {
        events.push_light(LightWork::SectionEmptiness {
            section: pos.section(),
            empty,
        });
    }
    if write.light_changed {
        events.push_light(LightWork::CheckBlock(pos));
    }
    let new_block = block_id(state);
    let block_changed = block_id(old) != new_block;
    let moved_by_piston = flags.contains(UpdateFlags::MOVE_BY_PISTON);
    let behaviour = world.behaviour();
    if block_changed && blocks::has_block_entity(old) && !blocks::keeps_block_entity(state, old) {
        if !flags.contains(UpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS)
            && let Some(entity) = world.block_entity(pos).cloned()
        {
            behaviour.pre_remove_side_effects(world, pos, old, &entity);
        }
        world.take_block_entity(pos);
    }
    if (block_changed || blocks::is_rail(state))
        && (flags.contains(UpdateFlags::NEIGHBORS) || moved_by_piston)
    {
        behaviour.affect_neighbors_after_removal(world, old, pos, moved_by_piston);
    }
    if block_id(world.state(pos)) != new_block {
        return false;
    }
    if !flags.contains(UpdateFlags::SKIP_ON_PLACE) {
        behaviour.on_place(world, state, pos, old, moved_by_piston);
    }
    if let Some(kind) = plank_world::expected_block_entity(state)
        && block_id(world.state(pos)) == new_block
    {
        ensure_block_entity(world, pos, state, kind);
    }
    true
}

/// The block entity part of `LevelChunk.setBlockState`: a block entity of another type is
/// dropped with a warning event, and a missing one is created fresh, with the fields a fresh
/// vanilla block entity saves (`Items: []` for a chest, the empty texts of a sign, ...; see
/// [`blocks::families::block_entity::default_fields`]). Every block entity a block change
/// creates comes from here: placement, commands (`/setblock`, `/fill`) and shape updates.
fn ensure_block_entity(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, kind: u32) {
    match world.block_entity(pos).map(|entity| entity.kind) {
        Some(existing) if existing == kind => return,
        Some(existing) => {
            world
                .context()
                .events
                .push(WorldEvent::MismatchedBlockEntity {
                    pos,
                    kind: existing,
                    state,
                });
            world.take_block_entity(pos);
        }
        None => {}
    }
    if let Some(entity) =
        blocks::families::block_entity::new_with_defaults(kind, pos.x, pos.y, pos.z)
    {
        world.put_block_entity(pos, entity);
    }
}

/// `Block.updateOrDestroy`: applies a shape update's result. Air destroys the block (with
/// drops unless [`UpdateFlags::SUPPRESS_DROPS`]); another state is set with the flags minus
/// `SUPPRESS_DROPS`.
pub fn update_or_destroy(
    world: &mut dyn BlockWorld,
    old_state: u16,
    new_state: u16,
    pos: BlockPos,
    flags: UpdateFlags,
    limit: i32,
) {
    if new_state == old_state {
        return;
    }
    if plank_data::blocks::is_air(new_state) {
        destroy_block(
            world,
            pos,
            !flags.contains(UpdateFlags::SUPPRESS_DROPS),
            None,
            limit,
        );
    } else {
        set_block(
            world,
            pos,
            new_state,
            flags.without(UpdateFlags::SUPPRESS_DROPS),
            limit,
        );
    }
}

/// `Level.destroyBlock`: break particles and sound for everyone (level event 2001), the drops
/// when `drop` ([`WorldEvent::DropResources`]), then the block becomes its fluid (or air)
/// with [`UpdateFlags::ALL`]. `false` for air or when nothing was written.
pub fn destroy_block(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    drop: bool,
    breaker: Option<i32>,
    limit: i32,
) -> bool {
    let state = world.state(pos);
    if plank_data::blocks::is_air(state) {
        return false;
    }
    let global_id = i32::from(state);
    world.context().events.push(WorldEvent::LevelEvent {
        event: 2001,
        pos,
        data: global_id,
        global: false,
        except: None,
    });
    if drop {
        let block_entity = if blocks::has_block_entity(state) {
            world.block_entity(pos).cloned()
        } else {
            None
        };
        world.context().events.push(WorldEvent::DropResources {
            pos,
            state,
            block_entity,
            breaker,
        });
    }
    set_block(world, pos, fluid_block(state), UpdateFlags::ALL, limit)
}

/// `Level.removeBlock`: replaces the block with its fluid (or air), flags 3 (plus 64 for a
/// piston move).
pub fn remove_block(world: &mut dyn BlockWorld, pos: BlockPos, moved_by_piston: bool) -> bool {
    let state = world.state(pos);
    let mut flags = UpdateFlags::ALL;
    if moved_by_piston {
        flags |= UpdateFlags::MOVE_BY_PISTON;
    }
    set_block(world, pos, fluid_block(state), flags, UPDATE_LIMIT)
}

/// `getFluidState().createLegacyBlock()`: what a block leaves behind when removed. Water and
/// lava blocks keep their state, waterlogged and other water-holding blocks leave a water
/// source, everything else air.
pub fn fluid_block(state: u16) -> u16 {
    use plank_data::blocks::{block_of_state, default_state};
    let Some(physics) = plank_data::physics::state(state) else {
        return 0;
    };
    let name = block_of_state(state).map_or("", |b| b.name);
    if physics.fluid.is_water() {
        if name == "minecraft:water" {
            state
        } else {
            default_state("minecraft:water").unwrap_or(0)
        }
    } else if physics.fluid.is_lava() {
        if name == "minecraft:lava" {
            state
        } else {
            default_state("minecraft:lava").unwrap_or(0)
        }
    } else {
        0
    }
}

#[cfg(test)]
mod tests;
