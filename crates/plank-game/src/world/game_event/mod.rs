//! The game event system (M11c2 GE): the registry of vanilla's game events, the per-level
//! listener index and dispatcher, the vibration system and the neutral emitters other
//! packages call.
//!
//! # Pieces
//!
//! * [`events`]: [`GameEvent`] by `minecraft:game_event` registry id, with its notification
//!   radius, vibration frequency and tags, plus [`GameEventContext`] and [`SourceFlags`].
//! * [`listener`]: the [`GameEventListener`] trait, [`ListenerKey`] and [`DeliveryMode`].
//! * [`registry`]: [`GameEventListenerRegistry`], the section index held by every level in
//!   [`crate::world::WorldContext::game_events`].
//! * [`dispatch`]: [`post_game_event`], the radius walk that calls listeners.
//! * [`vibration`]: [`vibration::VibrationData`], [`vibration::VibrationUser`],
//!   [`vibration::VibrationListener`], the selector, travel time and occlusion.
//!
//! # Emitters
//!
//! Emitting is cheap by construction: [`post_game_event`] (also
//! [`crate::world::BlockWorld::post_game_event`]) returns immediately when the level has no
//! registered listener, allocates nothing on that path, and nothing else runs. A system that
//! emits an event but has no listener therefore produces the same output as before.
//!
//! # The shrieker-to-warden stub
//!
//! The sculk shrieker summons a warden through [`ShriekWarden`]. GE ships
//! [`NoShriekWarden`] (never summons); WD installs the real implementation in
//! [`crate::world::WorldContext::shriek_warden`].

pub mod dispatch;
pub mod events;
pub mod listener;
pub mod registry;
pub mod vibration;

use std::fmt;

use plank_types::BlockPos;

use crate::world::BlockWorld;

pub use dispatch::post_game_event;
pub use events::{GameEvent, GameEventContext, SourceFlags, VibrationTag};
pub use listener::{DeliveryMode, GameEventListener, ListenerKey, ListenerKind};
pub use registry::{GameEventListenerRegistry, ListenerHandle};
pub use vibration::{
    PositionSource, VibrationData, VibrationInfo, VibrationListener, VibrationParticle,
    VibrationSelector, VibrationUser,
};

/// What a shrieker asks to summon a warden (M11c2 GE stub; WD implements it).
pub trait ShriekWarden: fmt::Debug + Send + Sync {
    /// Tries to summon a warden near the shrieker at `pos`, which reached `warning_level`;
    /// returns whether one was summoned.
    fn try_summon(&self, world: &mut dyn BlockWorld, pos: BlockPos, warning_level: i32) -> bool;
}

/// The default [`ShriekWarden`]: never summons (WD replaces it).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoShriekWarden;

impl ShriekWarden for NoShriekWarden {
    fn try_summon(&self, _world: &mut dyn BlockWorld, _pos: BlockPos, _warning_level: i32) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_shriek_warden_never_summons() {
        let mut world = crate::world::memory::MemoryWorld::new();
        assert!(!NoShriekWarden.try_summon(&mut world, BlockPos::new(0, 0, 0), 4));
        assert!(format!("{NoShriekWarden:?}").contains("NoShriekWarden"));
    }
}
