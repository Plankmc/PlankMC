//! The game event listener seam (M11c2 GE): what the dispatcher calls, how a listener is
//! named, and the delivery modes.
//!
//! The registry never owns a listener. It holds a [`ListenerKey`] naming the owner (a block
//! entity position or an entity reference), with the position, range and delivery mode it
//! cached for the section index. The listener object itself (a [`VibrationListener`] with
//! its [`VibrationData`](super::vibration::VibrationData), for instance) lives in the
//! owner's own record, so it is saved and loaded with the block entity or entity and no
//! shared mutable object graph exists between the domain stores.
//!
//! Dispatch order inside a section is registration order; [`DeliveryMode::ByDistance`]
//! listeners (vibration receivers) are instead collected and handled nearest first, as
//! vanilla's dispatcher does.

use plank_types::{BlockPos, Vec3};

use crate::entity::EntityRef;
use crate::world::BlockWorld;

use super::events::{GameEvent, GameEventContext};

/// Who owns a registered listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListenerOwner {
    /// A block entity at a position (a sculk sensor or shrieker).
    BlockEntity(BlockPos),
    /// An entity (a warden or allay).
    Entity(EntityRef),
}

impl ListenerOwner {
    /// The block entity position, if this owner is a block entity.
    pub fn block_pos(self) -> Option<BlockPos> {
        match self {
            Self::BlockEntity(pos) => Some(pos),
            Self::Entity(_) => None,
        }
    }

    /// The entity, if this owner is an entity.
    pub fn entity(self) -> Option<EntityRef> {
        match self {
            Self::BlockEntity(_) => None,
            Self::Entity(entity) => Some(entity),
        }
    }
}

/// How a listener is called by the dispatcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeliveryMode {
    /// Called during the section walk, in registration order.
    #[default]
    Unspecified,
    /// Collected and called nearest first (vibration receivers).
    ByDistance,
}

/// The identity of a registered listener: its dimension and its owner.
///
/// This is the design's `(dimension, kind, id)`: the owner carries the kind and the id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ListenerKey {
    /// The dimension's key, e.g. `minecraft:overworld`.
    pub dimension: &'static str,
    /// The block entity or entity that owns the listener.
    pub owner: ListenerOwner,
}

impl ListenerKey {
    /// The key of the block entity at `pos`.
    pub fn block_entity(dimension: &'static str, pos: BlockPos) -> Self {
        Self {
            dimension,
            owner: ListenerOwner::BlockEntity(pos),
        }
    }

    /// The key of `entity`.
    pub fn entity(dimension: &'static str, entity: EntityRef) -> Self {
        Self {
            dimension,
            owner: ListenerOwner::Entity(entity),
        }
    }

    /// The block entity position of a block-entity key.
    pub fn block_pos(self) -> Option<BlockPos> {
        self.owner.block_pos()
    }

    /// The entity of an entity key.
    pub fn entity_id(self) -> Option<EntityRef> {
        self.owner.entity()
    }
}

/// A listener as its owner implements it: the dispatcher hands it one event with the world.
///
/// The object is the owner's own field (the block entity's vibration system, the warden's),
/// never something the registry stores.
pub trait GameEventListener {
    /// Handles one event; `true` when it was accepted.
    fn handle(
        &mut self,
        world: &mut dyn BlockWorld,
        event: GameEvent,
        context: &GameEventContext,
        source_position: Vec3,
    ) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_name_their_holder() {
        let block = ListenerKey::block_entity("minecraft:overworld", BlockPos::new(-2, 70, 9));
        assert_eq!(
            block.owner,
            ListenerOwner::BlockEntity(BlockPos::new(-2, 70, 9))
        );
        assert_eq!(block.block_pos(), Some(BlockPos::new(-2, 70, 9)));
        assert_eq!(block.entity_id(), None);

        let entity = ListenerKey::entity("minecraft:the_nether", EntityRef::Stored(5));
        assert_eq!(entity.owner, ListenerOwner::Entity(EntityRef::Stored(5)));
        assert_eq!(entity.entity_id(), Some(EntityRef::Stored(5)));
        assert_eq!(entity.block_pos(), None);
        assert_ne!(block, entity);

        let player = ListenerKey::entity("minecraft:overworld", EntityRef::Player(5));
        assert_ne!(player, entity);
    }

    #[test]
    fn delivery_modes_default_to_unspecified() {
        assert_eq!(DeliveryMode::default(), DeliveryMode::Unspecified);
    }
}
