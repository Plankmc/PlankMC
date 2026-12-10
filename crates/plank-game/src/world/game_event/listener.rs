//! The game event listener seam (M11c2 GE): what the dispatcher calls, how a listener is
//! named, and the delivery modes.
//!
//! A listener is anything that hears game events near a position: a vibration receiver
//! (sculk sensor, shrieker, warden, allay in a later milestone) or a plain listener. It
//! lives in the level's [`GameEventListenerRegistry`](super::registry::GameEventListenerRegistry)
//! under a [`ListenerKey`] naming its dimension, kind and id, so registering, moving and
//! unregistering it never scans the level.
//!
//! Dispatch order inside a section is registration order; [`DeliveryMode::ByDistance`]
//! listeners (vibration receivers) are instead collected and handled nearest first, as
//! vanilla's dispatcher does.

use std::any::Any;

use plank_types::{BlockPos, Vec3};

use crate::world::BlockWorld;

use super::events::{GameEvent, GameEventContext};

/// What kind of thing a listener belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListenerKind {
    /// A block entity (a sculk sensor or shrieker).
    BlockEntity,
    /// An entity (a warden or allay).
    Entity,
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

/// The identity of a registered listener: its dimension, kind and id.
///
/// The id of a block entity is its packed position ([`ListenerKey::block_entity`]); the id
/// of an entity is its entity id ([`ListenerKey::entity`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ListenerKey {
    /// The dimension's key, e.g. `minecraft:overworld`.
    pub dimension: &'static str,
    /// What holds the listener.
    pub kind: ListenerKind,
    /// The holder's id.
    pub id: u64,
}

impl ListenerKey {
    /// The key of the block entity at `pos`.
    pub fn block_entity(dimension: &'static str, pos: BlockPos) -> Self {
        Self {
            dimension,
            kind: ListenerKind::BlockEntity,
            id: pos.pack().cast_unsigned(),
        }
    }

    /// The key of the entity `id`.
    pub fn entity(dimension: &'static str, id: i32) -> Self {
        Self {
            dimension,
            kind: ListenerKind::Entity,
            id: u64::from(id.cast_unsigned()),
        }
    }

    /// The block entity position of a block-entity key.
    pub fn block_pos(self) -> Option<BlockPos> {
        (self.kind == ListenerKind::BlockEntity).then(|| BlockPos::unpack(self.id.cast_signed()))
    }

    /// The entity id of an entity key.
    pub fn entity_id(self) -> Option<i32> {
        if self.kind != ListenerKind::Entity {
            return None;
        }
        Some(u32::try_from(self.id).ok()?.cast_signed())
    }
}

/// Something that hears game events.
///
/// `'static`, [`Any`](std::any::Any) and `Send` so the registry can hold it in a
/// [`ListenerHandle`](super::registry::ListenerHandle) inside a level that the server moves
/// to its game thread, and a package can downcast its own listener type out of the handle.
pub trait GameEventListener: Any + Send {
    /// The listener's position this tick (the entity's position for a moving listener).
    fn position(&self) -> Vec3;

    /// Updates the position (called by the registry when the holder moves).
    fn set_position(&mut self, position: Vec3);

    /// The listener radius in blocks (`getListenerRadius`).
    fn range(&self) -> i32;

    /// How the dispatcher calls it.
    fn delivery_mode(&self) -> DeliveryMode {
        DeliveryMode::Unspecified
    }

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
        assert_eq!(block.kind, ListenerKind::BlockEntity);
        assert_eq!(block.block_pos(), Some(BlockPos::new(-2, 70, 9)));
        assert_eq!(block.entity_id(), None);

        let entity = ListenerKey::entity("minecraft:the_nether", -5);
        assert_eq!(entity.kind, ListenerKind::Entity);
        assert_eq!(entity.entity_id(), Some(-5));
        assert_eq!(entity.block_pos(), None);
        assert_ne!(block, entity);
    }

    #[test]
    fn delivery_modes_default_to_unspecified() {
        assert_eq!(DeliveryMode::default(), DeliveryMode::Unspecified);
    }
}
