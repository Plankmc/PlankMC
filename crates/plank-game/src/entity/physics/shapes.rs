//! Block collision shapes as an entity sees them (M10 design D10): `getCollisionShape(level,
//! pos, context)` with the entity's collision context: powder snow walkable for leather boots
//! or falling entities, scaffolding above/below rules, big dripleaf tilt shapes, moving
//! pistons. [`crate::blocks::BlockBehaviour::collision_shape_for`] routes here.
//!
//! W0 stub: every block answers its extracted collision shape. MV (W1) fills the context
//! rules.

use std::borrow::Cow;

use plank_data::shapes::Aabb;
use plank_types::BlockPos;

use crate::entity::EntityRef;
use crate::world::BlockWorld;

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
        }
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
    let _ = (world, pos, context);
    Cow::Borrowed(default_collision_shape(state))
}
