//! Creating and spawning mobs (M11a design §5 MB): the constructor draws, `finalizeSpawn`,
//! `EntityType.spawn` and the `entity.spawn` hook.
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: MB fills the bodies and drops this allow"
)]

use plank_types::{BlockPos, Vec3};

use crate::entity::Entity;
use crate::hooks::SpawnReason;
use crate::world::BlockWorld;

/// `SpawnGroupData`: what one group of a spawn shares (the zombie's baby roll, a variant).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpawnGroupData {}

/// The mob of type `type_id` at `pos` (its constructor: the draws of design D5, the goals);
/// not added to the level. Its id comes from the level's allocator.
pub fn create(world: &mut dyn BlockWorld, type_id: i32, pos: Vec3) -> Entity {
    let id = world.context_ref().entity_ids.next();
    let (width, height) =
        crate::entity::types::info(type_id).map_or((0.0, 0.0), |info| (info.width, info.height));
    Entity {
        base: crate::entity::EntityBase::new(id, 0, type_id, pos, width, height),
        kind: crate::entity::EntityKind::Mob(Box::new(super::Mob {
            living: crate::living::LivingState::default(),
            mob: super::state::MobState::default(),
            species: super::species::Species::for_type(type_id),
            ai: None,
        })),
    }
}

/// `finalizeSpawn` of `entity` for `reason` (every species' rolls, design §5 MB).
pub fn finalize_spawn(
    world: &mut dyn BlockWorld,
    entity: &mut Entity,
    reason: SpawnReason,
    group: &mut SpawnGroupData,
) {
}

/// `EntityType.spawn`: creates, finalizes and adds a mob of type `type_id` at `pos`; its id,
/// `None` when nothing was added.
pub fn spawn(
    world: &mut dyn BlockWorld,
    type_id: i32,
    pos: BlockPos,
    reason: SpawnReason,
) -> Option<i32> {
    None
}

/// Adds `entity` with the `entity.spawn` hook (`addFreshEntityWithPassengers`); its id,
/// `None` when the hook cancelled it.
pub fn add_mob(world: &mut dyn BlockWorld, entity: Entity, reason: SpawnReason) -> Option<i32> {
    Some(crate::entity::add_fresh_entity(world, entity))
}
