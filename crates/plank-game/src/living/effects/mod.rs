//! Status effects, all of them (M10 design D27, DM §1.6): the active effects of a living
//! entity ([`Effects`]), the instance rules ([`instance`]) and each effect's server behaviour
//! ([`behaviour`]); NBT `active_effects`.
//!
//! W0 stub: the map and the stub codec. EF (W2) fills the rules.

pub mod behaviour;
pub mod instance;

use std::collections::BTreeMap;

use plank_nbt::Compound;

use super::{LivingCtx, LivingState, RawKeys};
pub use instance::MobEffectInstance;

/// The key of the active effects.
pub const KEY: &str = "active_effects";

/// `LivingEntity.activeEffects` by `minecraft:mob_effect` registry id, with Paper's deferred
/// adds and removes made while effects tick.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Effects {
    /// The active effects.
    pub active: BTreeMap<u32, MobEffectInstance>,
    raw: RawKeys,
}

impl Effects {
    /// `addEffect`: adds or updates by vanilla's rules; `true` when anything changed.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "D27 fixes the signature; EF's body stores the instance"
    )]
    pub fn add(&mut self, instance: MobEffectInstance) -> bool {
        let _ = instance;
        false
    }

    /// `removeEffect`: the removed instance.
    pub fn remove(&mut self, effect: u32) -> Option<MobEffectInstance> {
        self.active.remove(&effect)
    }

    /// `hasEffect`.
    pub fn has(&self, effect: u32) -> bool {
        self.active.contains_key(&effect)
    }

    /// Reads `active_effects` (stub: kept as loaded).
    pub fn from_nbt(nbt: &Compound) -> Self {
        Self {
            raw: RawKeys::read(nbt, &[KEY]),
            ..Self::default()
        }
    }

    /// Writes `active_effects` (stub: as loaded).
    pub fn write_nbt(&self, out: &mut Compound) {
        self.raw.write(out);
    }
}

/// `LivingEntity.tickEffects`: every effect's `tick_server`, the expiries, the synched
/// particles and ambience.
pub fn tick_effects(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    let _ = (state, ctx);
}
