//! Block collision shapes as an entity sees them (M10 design D10): `getCollisionShape(level,
//! pos, context)` with the entity's collision context.
//!
//! Most blocks answer the collision shape the data probe extracted with the empty context. The
//! blocks whose shape depends on the entity asking:
//!
//! * **powder snow**: solid for a falling block; solid for an entity that walks on powder snow
//!   (leather boots) when its bottom is above the block and it is not descending; a 0.9-high
//!   box for an entity that has fallen more than 2.5 blocks; empty otherwise (and for the empty
//!   context);
//! * **scaffolding**: the stable shape (top slab and four posts) for an entity above the block
//!   that is not descending (and for the empty context); the 2/16-high bottom slab of a
//!   non-zero-distance bottom piece for an entity above the block below; empty otherwise;
//! * **moving pistons**: the shown block's shape moved by the remaining extension (the piston
//!   head for the piston's own part), plus the extended base's shape while a base retracts
//!   (`PistonMovingBlockEntity.getCollisionShape`).
//!
//! * **lava**: for an entity that stands on lava (the strider: `canStandOnFluid`) a source block
//!   is a 0.5-high slab (`getLiquidCollisionShape`) when the entity's bottom is above it and no
//!   lava lies above; empty otherwise.
//!
//! Big dripleaf tilt shapes depend on the state only, so the extracted table already has them.
//! [`crate::blocks::BlockBehaviour::collision_shape_for`] routes here.

use std::borrow::Cow;

use plank_data::shapes::Aabb;
use plank_types::BlockPos;

use crate::block_entity::LiveState;
use crate::blocks::families::state::{get_bool, get_int, with_bool, with_dir};
use crate::entity::{EntityBase, EntityRef};
use crate::piston::moving::MovingPiston;
use crate::world::{BlockWorld, Direction};

/// The unit cube (`Shapes.block()`).
pub const FULL_BLOCK: Aabb = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];

/// Powder snow's shape for an entity that has fallen more than 2.5 blocks.
const POWDER_SNOW_FALLING: [Aabb; 1] = [[0.0, 0.0, 0.0, 1.0, 0.9, 1.0]];

/// Scaffolding's bottom slab (`Block.column(16, 0, 2)`).
const SCAFFOLDING_UNSTABLE_BOTTOM: [Aabb; 1] = [[0.0, 0.0, 0.0, 1.0, 0.125, 1.0]];

/// `EntityCollisionContext.isAbove`'s margin (a float literal).
const ABOVE_MARGIN: f32 = 1.0e-5;

/// Powder snow catches an entity that has fallen more than this.
const POWDER_SNOW_FALL: f64 = 2.5;

/// `CollisionContext` (`EntityCollisionContext`): what a shape query knows about the entity
/// asking.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent context facts"
)]
pub struct CollisionContext {
    /// The entity asking (`None`: `CollisionContext.empty()`).
    pub entity: Option<EntityRef>,
    /// The bottom of the entity's box (`entityBottom`).
    pub entity_bottom: f64,
    /// `isDescending` (a sneaking player).
    pub descending: bool,
    /// `canStandOnFluid` / powder snow: the entity walks on powder snow (leather boots).
    pub walks_on_powder_snow: bool,
    /// The entity is a falling block (powder snow is solid for it).
    pub falling_block: bool,
    /// The entity holds scaffolding in its main hand (scaffolding's shape rule).
    pub holds_scaffolding: bool,
    /// The entity's `fallDistance` (powder snow catches a fall of more than 2.5 blocks).
    pub fall_distance: f64,
    /// `canStandOnFluid(lava)` (M11c1 NF: the strider).
    pub stands_on_lava: bool,
}

impl CollisionContext {
    /// `CollisionContext.empty()`.
    pub const fn empty() -> Self {
        Self {
            entity: None,
            entity_bottom: f64::MIN,
            descending: false,
            walks_on_powder_snow: false,
            falling_block: false,
            holds_scaffolding: false,
            fall_distance: 0.0,
            stands_on_lava: false,
        }
    }

    /// `CollisionContext.of(entity)` for a non-living stored entity (items, orbs, falling
    /// blocks, TNT): never descending, never walking on powder snow, holding nothing.
    pub fn of_entity(entity: EntityRef, base: &EntityBase, falling_block: bool) -> Self {
        Self {
            entity: Some(entity),
            entity_bottom: base.pos.y,
            descending: false,
            walks_on_powder_snow: false,
            falling_block,
            holds_scaffolding: false,
            fall_distance: base.fall_distance,
            stands_on_lava: false,
        }
    }

    /// `isAbove(shape, pos, default)` for a shape whose top is `shape_top` (relative to the
    /// block): the entity's bottom is above the shape's top less 1e-5. The empty context
    /// answers `default`.
    pub fn is_above(&self, shape_top: f64, pos: BlockPos, default: bool) -> bool {
        if self.entity.is_none() {
            return default;
        }
        self.entity_bottom > f64::from(pos.y) + shape_top - f64::from(ABOVE_MARGIN)
    }
}

impl Default for CollisionContext {
    fn default() -> Self {
        Self::empty()
    }
}

/// The extracted collision shape of `state` (relative to its block), as M7 reads it.
pub fn default_collision_shape(state: u16) -> &'static [Aabb] {
    plank_data::physics::state(state).map_or(&[], |p| p.collision_shape())
}

/// `getCollisionShape(level, pos, context)` of `state` at `pos` (relative boxes).
pub fn collision_shape_for(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    context: &CollisionContext,
) -> Cow<'static, [Aabb]> {
    match plank_data::blocks::block_of_state(state).map(|b| b.name) {
        Some("minecraft:powder_snow") => Cow::Borrowed(powder_snow(pos, context)),
        Some("minecraft:scaffolding") => Cow::Borrowed(scaffolding(state, pos, context)),
        Some("minecraft:moving_piston") => moving_piston(world, pos, context),
        Some("minecraft:lava") if context.stands_on_lava => {
            Cow::Borrowed(lava(world, state, pos, context))
        }
        _ => offset_collision(state, pos),
    }
}

/// The collision shape of `state` moved by its random horizontal offset at `pos`
/// (`shape.move(state.getOffset(pos))` of bamboo stalks and speleothems; the stored shapes are
/// centred), the stored shape for every other block.
fn offset_collision(state: u16, pos: BlockPos) -> Cow<'static, [Aabb]> {
    let shape = default_collision_shape(state);
    if shape.is_empty() {
        return Cow::Borrowed(shape);
    }
    let (ox, oz) = crate::blocks::dripstone::collision_offset(state, pos);
    if ox == 0.0 && oz == 0.0 {
        return Cow::Borrowed(shape);
    }
    Cow::Owned(
        shape
            .iter()
            .map(|b| [b[0] + ox, b[1], b[2] + oz, b[3] + ox, b[4], b[5] + oz])
            .collect(),
    )
}

/// The strider's liquid collision shape (`Block.column(16, 0, 8)`).
const LAVA_STABLE: [Aabb; 1] = [[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]];

/// `LiquidBlock.getCollisionShape` for an entity that can stand on lava: a source block whose
/// top the entity is above, with no lava above it.
fn lava(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    context: &CollisionContext,
) -> &'static [Aabb] {
    if context.entity.is_none() || get_int(state, "level").is_some_and(|level| level != 0) {
        return &[];
    }
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    if context.is_above(0.5, pos, true)
        && !crate::fluids::state::fluid_state(world.state(above)).is_lava()
    {
        return &LAVA_STABLE;
    }
    &[]
}

/// `PowderSnowBlock.getCollisionShape`.
fn powder_snow(pos: BlockPos, context: &CollisionContext) -> &'static [Aabb] {
    if context.entity.is_none() {
        return &[];
    }
    if context.fall_distance > POWDER_SNOW_FALL {
        return &POWDER_SNOW_FALLING;
    }
    if context.falling_block
        || (context.walks_on_powder_snow
            && context.is_above(1.0, pos, false)
            && !context.descending)
    {
        return std::slice::from_ref(&FULL_BLOCK);
    }
    &[]
}

/// `ScaffoldingBlock.getCollisionShape` (never a placement context here).
fn scaffolding(state: u16, pos: BlockPos, context: &CollisionContext) -> &'static [Aabb] {
    if context.is_above(1.0, pos, true) && !context.descending {
        // The stable shape is what the probe extracted with the empty context.
        return default_collision_shape(state);
    }
    if get_int(state, "distance").is_some_and(|d| d != 0)
        && get_bool(state, "bottom")
        && context.is_above(0.0, pos, true)
    {
        return &SCAFFOLDING_UNSTABLE_BOTTOM;
    }
    &[]
}

/// `MovingPistonBlock.getCollisionShape`: the block entity's shape, empty without one. While a
/// piston pushes an entity (`NOCLIP`, [`crate::piston::entities::no_clip`]), a move of that
/// movement direction that has not landed keeps only the retracting base's part.
fn moving_piston(
    world: &dyn BlockWorld,
    pos: BlockPos,
    context: &CollisionContext,
) -> Cow<'static, [Aabb]> {
    let Some(piston) = live_moving_piston(world, pos) else {
        return Cow::Borrowed(&[]);
    };
    let mut boxes: Vec<Aabb> = Vec::new();
    let moved = piston.moved_state;
    let is_base = matches!(
        plank_data::blocks::block_of_state(moved).map(|b| b.name),
        Some("minecraft:piston" | "minecraft:sticky_piston")
    );
    if !piston.extending && piston.source && is_base {
        let extended = with_bool(moved, "extended", true);
        boxes.extend_from_slice(&collision_shape_for(world, extended, pos, context));
    }
    if piston.progress < 1.0 && crate::piston::entities::no_clip() == Some(piston.push_direction())
    {
        return Cow::Owned(boxes);
    }
    let shown = if piston.source {
        let head = plank_data::blocks::default_state("minecraft:piston_head").unwrap_or(0);
        let head = with_dir(head, "facing", piston.direction);
        // `extending != (1 − progress < 0.25)`.
        with_bool(
            head,
            "short",
            piston.extending != (1.0 - piston.progress < 0.25),
        )
    } else {
        moved
    };
    let extended_progress = if piston.extending {
        piston.progress - 1.0
    } else {
        1.0 - piston.progress
    };
    let offset = step(piston.direction).map(|d| f64::from(d * extended_progress));
    for b in collision_shape_for(world, shown, pos, context).iter() {
        boxes.push([
            b[0] + offset[0],
            b[1] + offset[1],
            b[2] + offset[2],
            b[3] + offset[0],
            b[4] + offset[1],
            b[5] + offset[2],
        ]);
    }
    Cow::Owned(boxes)
}

/// The moving piston at `pos`: the live state when the block-entity store has it, else
/// decoded from the block entity's NBT.
fn live_moving_piston(world: &dyn BlockWorld, pos: BlockPos) -> Option<MovingPiston> {
    if let Some(live) = world.context_ref().block_entities.get(pos)
        && let LiveState::MovingPiston(piston) = &live.state
    {
        return Some(*piston);
    }
    world
        .block_entity(pos)
        .and_then(|entity| MovingPiston::decode(&entity.nbt))
}

/// A direction's unit step, as floats (`getStepX`, `getStepY`, `getStepZ`).
const fn step(direction: Direction) -> [f32; 3] {
    match direction {
        Direction::Down => [0.0, -1.0, 0.0],
        Direction::Up => [0.0, 1.0, 0.0],
        Direction::North => [0.0, 0.0, -1.0],
        Direction::South => [0.0, 0.0, 1.0],
        Direction::West => [-1.0, 0.0, 0.0],
        Direction::East => [1.0, 0.0, 0.0],
    }
}
