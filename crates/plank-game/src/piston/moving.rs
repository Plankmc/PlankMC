//! The moving piston (`MovingPistonBlock` and its block entity, M9 design D32, RS §1.13.5).
//!
//! A `moving_piston` block stands where a block is in transit; its block entity
//! (`minecraft:piston`) holds the moved state, the piston's facing, whether the piston extends,
//! whether this is the piston's own part (`source`: the head on an extension, the base on a
//! retraction), the progress, the previous tick's progress and the game time of its last tick.
//! The state lives in the block-entity store ([`LiveState::MovingPiston`], D15): every change is
//! written through to the NBT at once (`blockState`, `facing` as a byte 3D data value,
//! `progress` — the *previous* progress, as vanilla saves it —, `extending`, `source`), so
//! saves and chunk packets always see it; the last-ticked time is not saved.
//!
//! The ticker runs once per block-entity phase ([`ticker`]): it records the game time, keeps
//! the progress as the previous one and adds 0.5 (capped at 1); when the previous progress has
//! reached 1 (the third tick: T, T + 1, then T + 2 for a move made at T) the block lands: the
//! block entity goes and, if the block is still a moving piston, the moved state is shaped by
//! its six neighbours (`updateFromNeighbourShapes`, whose shape hooks may schedule ticks: an
//! observer seeing the landing). A state that shapes to air is written as it is (Paper adds the
//! client flag) and destroyed with its drops; any other loses `waterlogged` and is written with
//! flags 67, then gets a neighbour update of its own. [`final_tick`] lands a move at once when
//! a later event cuts it short; a source part then becomes air.
//!
//! Entities in the way are neither pushed nor dragged (M10).

use plank_data::blocks::Block;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;
use plank_world::BlockEntity;

use super::{from_3d_data, is_moving};
use crate::block_entity::{self, Live, LiveState};
use crate::blocks::ShapeUpdate;
use crate::blocks::families::state::{get_bool, is_air, with_bool};
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::{
    BlockWorld, Direction, UPDATE_SHAPE_ORDER, block_id, relative, update_or_destroy, updater,
};

/// The air state.
const AIR: u16 = 0;

/// The progress one tick adds.
const STEP: f32 = 0.5;

/// Flags of a landing: neighbours, clients, piston move (67).
pub const LANDED: UpdateFlags = UpdateFlags(67);

/// Flags of the moved state written before a landing that shapes to air destroys it:
/// invisible, piston move, known shape, no block-entity side effects (340), plus Paper's
/// client update (342).
pub const LANDED_AS_AIR: UpdateFlags = UpdateFlags(342);

/// The NBT keys a moving piston owns.
const KEYS: [&str; 5] = ["blockState", "facing", "progress", "extending", "source"];

/// A moving piston's live state (D15).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovingPiston {
    /// The state being moved.
    pub moved_state: u16,
    /// The piston's facing (`facing`); the blocks move along it when extending, against it
    /// when retracting.
    pub direction: Direction,
    /// Whether the piston extends.
    pub extending: bool,
    /// Whether this is the piston's own part (`source`): the head on an extension, the base on
    /// a retraction.
    pub source: bool,
    /// Progress, 0 to 1.
    pub progress: f32,
    /// The progress of the previous tick (saved as `progress`).
    pub previous_progress: f32,
    /// The game time of the last tick (not saved).
    pub last_ticked: i64,
}

impl MovingPiston {
    /// A move that has not ticked yet (`MovingPistonBlock.newMovingBlockEntity`).
    pub fn new(moved_state: u16, direction: Direction, extending: bool, source: bool) -> Self {
        Self {
            moved_state,
            direction,
            extending,
            source,
            progress: 0.0,
            previous_progress: 0.0,
            last_ticked: 0,
        }
    }

    /// The direction the block moves (`getPushDirection`).
    pub fn push_direction(&self) -> Direction {
        if self.extending {
            self.direction
        } else {
            self.direction.opposite()
        }
    }

    /// Decodes the moving piston keys of a block entity's NBT (`loadAdditional`): the moved
    /// state (air when missing or unknown), the facing (down when missing), the progress (both
    /// the progress and the previous one), `extending` and `source` (false when missing).
    ///
    /// `None` when none of the keys is there: a block entity only `set_block` created, which
    /// vanilla never has (a moving piston placed by a command has no block entity there).
    pub fn decode(nbt: &Compound) -> Option<Self> {
        if !KEYS.iter().any(|key| nbt.contains_key(key)) {
            return None;
        }
        let moved_state = nbt
            .get("blockState")
            .and_then(state_from_tag)
            .unwrap_or(AIR);
        let direction = nbt
            .byte("facing")
            .map_or(Direction::Down, |value| from_3d_data(i32::from(value)));
        let progress = nbt.float("progress").unwrap_or(0.0);
        Some(Self {
            moved_state,
            direction,
            extending: nbt.boolean("extending").unwrap_or(false),
            source: nbt.boolean("source").unwrap_or(false),
            progress,
            previous_progress: progress,
            last_ticked: 0,
        })
    }

    /// Writes the keys back into the block entity's NBT (`saveAdditional`).
    pub fn encode(&self, nbt: &mut Compound) {
        nbt.insert("blockState", state_tag(self.moved_state));
        nbt.insert("facing", Tag::Byte(self.direction as i8));
        nbt.insert("progress", self.previous_progress);
        nbt.insert("extending", self.extending);
        nbt.insert("source", self.source);
    }
}

/// `BlockState.CODEC` (26.x): a default state is its block's name, any other state
/// `{id, properties}` with every property as a string.
fn state_tag(state: u16) -> Tag {
    let Some(block) = plank_data::blocks::block_of_state(state) else {
        return Tag::from("minecraft:air");
    };
    if state == block.default_state {
        return Tag::from(block.name);
    }
    let mut properties = Compound::new();
    for (name, value) in block.property_values(state).unwrap_or_default() {
        properties.insert(name, value);
    }
    Tag::Compound(
        Compound::new()
            .with("id", block.name)
            .with("properties", properties),
    )
}

/// Reads [`state_tag`]'s form: properties that the block lacks or values it does not allow
/// are ignored (vanilla's lenient codec); `None` for an unknown block.
fn state_from_tag(tag: &Tag) -> Option<u16> {
    match tag {
        Tag::String(name) => block_named(name).map(|block| block.default_state),
        Tag::Compound(compound) => {
            let block = block_named(compound.string("id")?)?;
            Some(match compound.compound("properties") {
                Some(properties) => {
                    let pairs = properties
                        .iter()
                        .filter_map(|(key, value)| value.as_str().map(|value| (key, value)));
                    block.state_with_lenient(pairs).state
                }
                None => block.default_state,
            })
        }
        _ => None,
    }
}

/// The block named `name`, in the `minecraft` namespace when it has none.
fn block_named(name: &str) -> Option<&'static Block> {
    match name.split_once(':') {
        Some(("", path)) => plank_data::blocks::block(&format!("minecraft:{path}")),
        Some(_) => plank_data::blocks::block(name),
        None => plank_data::blocks::block(&format!("minecraft:{name}")),
    }
}

/// The live moving piston at `pos`, decoded from its block entity on first access; `None`
/// when no moving piston block entity is there.
pub fn get(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<MovingPiston> {
    block_entity::ensure(world, pos)?;
    match &world.context_ref().block_entities.get(pos)?.state {
        LiveState::MovingPiston(piston) => Some(*piston),
        _ => None,
    }
}

/// Stores `piston` as the live state at `pos` and writes it through.
fn store(world: &mut dyn BlockWorld, pos: BlockPos, piston: MovingPiston) {
    if let Some(live) = world.context().block_entities.get_mut(pos) {
        live.state = LiveState::MovingPiston(piston);
    }
    block_entity::write_through(world, pos);
}

/// `level.setBlockEntity(MovingPistonBlock.newMovingBlockEntity(…))`: gives the moving piston
/// just written at `pos` its block entity with `piston` as its state (a fresh one, as vanilla
/// creates a new object; its ticker joins or keeps its place in the list). Nothing when the
/// block at `pos` is not a moving piston.
pub fn create(world: &mut dyn BlockWorld, pos: BlockPos, piston: MovingPiston) {
    let state = world.state(pos);
    if !is_moving(state) {
        return;
    }
    let Some(kind) = plank_world::expected_block_entity(state) else {
        return;
    };
    let Some(entity) = BlockEntity::new_at(kind, pos.x, pos.y, pos.z) else {
        return;
    };
    world.put_block_entity(pos, entity);
    let store = &mut world.context().block_entities;
    let generation = store.next_generation();
    store.put(
        pos,
        Live {
            kind,
            generation,
            state: LiveState::MovingPiston(piston),
        },
    );
    block_entity::write_through(world, pos);
}

/// `level.removeBlockEntity(pos)`: the block entity goes, with its live entry and ticker.
fn remove(world: &mut dyn BlockWorld, pos: BlockPos) {
    world.context().block_entities.take(pos);
    world.take_block_entity(pos);
}

/// The moving piston's block-entity ticker (`PistonMovingBlockEntity.tick`); see the module
/// documentation.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(mut piston) = get(world, pos) else {
        return;
    };
    piston.last_ticked = world.game_time();
    piston.previous_progress = piston.progress;
    if piston.previous_progress >= 1.0 {
        remove(world, pos);
        land(world, pos, &piston);
    } else {
        // M10 (design D40): entities in the way move with the progress about to be reached.
        let next = piston.progress + STEP;
        super::entities::move_collided_entities(world, pos, next, &piston);
        super::entities::move_stuck_entities(world, pos, next, &piston);
        piston.progress = next.min(1.0);
        store(world, pos, piston);
    }
}

/// The landing of a move whose block entity was just removed.
fn land(world: &mut dyn BlockWorld, pos: BlockPos, piston: &MovingPiston) {
    if !is_moving(world.state(pos)) {
        return;
    }
    let shaped = update_from_neighbour_shapes(world, piston.moved_state, pos);
    if is_air(shaped) {
        let unsupported = world.context_ref().environment.unsupported;
        let flags = if unsupported.allow_piston_duplication {
            UpdateFlags(LANDED_AS_AIR.0 & !UpdateFlags::CLIENTS.0)
        } else {
            LANDED_AS_AIR
        };
        world.set_block_default(pos, piston.moved_state, flags);
        update_or_destroy(
            world,
            piston.moved_state,
            shaped,
            pos,
            UpdateFlags::ALL,
            UPDATE_LIMIT,
        );
    } else {
        let landed = if get_bool(shaped, "waterlogged") {
            with_bool(shaped, "waterlogged", false)
        } else {
            shaped
        };
        world.set_block_default(pos, landed, LANDED);
        updater::neighbor_changed(world, pos, block_id(landed));
    }
}

/// `PistonMovingBlockEntity.finalTick`: a move that has not landed yet (previous progress
/// below 1) ends at once. The block entity goes; if the block is still a moving piston, a
/// source part becomes air and a moved block its state shaped by its neighbours (keeping
/// `waterlogged`), written with flags 3, then the block gets a neighbour update of its own.
/// Nothing when no moving piston block entity is at `pos`.
pub fn final_tick(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(piston) = get(world, pos) else {
        return;
    };
    if piston.previous_progress >= 1.0 {
        return;
    }
    remove(world, pos);
    if !is_moving(world.state(pos)) {
        return;
    }
    let state = if piston.source {
        AIR
    } else {
        update_from_neighbour_shapes(world, piston.moved_state, pos)
    };
    world.set_block_default(pos, state, UpdateFlags::ALL);
    updater::neighbor_changed(world, pos, block_id(state));
}

/// `Block.updateFromNeighbourShapes`: `state` at `pos` shaped by each neighbour in shape-update
/// order (W E N S D U), through the world's behaviour (shape hooks may schedule ticks).
pub fn update_from_neighbour_shapes(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let behaviour = world.behaviour();
    let mut shaped = state;
    for direction in UPDATE_SHAPE_ORDER {
        let neighbor_pos = relative(pos, direction);
        let neighbor_state = world.state(neighbor_pos);
        shaped = behaviour.update_shape(
            world,
            &ShapeUpdate {
                pos,
                state: shaped,
                direction,
                neighbor_pos,
                neighbor_state,
            },
        );
    }
    shaped
}

/// The moving piston block's removal. Vanilla's hook is the block entity's
/// `preRemoveSideEffects` (its `finalTick`), which runs once the new block is already in place,
/// so it finds no moving piston at the position and only drops the block entity, as `set_block`
/// does: nothing to do here.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = (world, old_state, pos, moved_by_piston);
}
