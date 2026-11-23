//! The block contact pass (M10 design D11, EN §1.5): the movements of the tick (at most 100,
//! the oldest merged) replayed through the blocks they cross, at most 16 blocks per movement,
//! each block once per tick, the box deflated by 1e-5; `step_on` of the block at the legacy
//! on-position when on ground; inside → the block's `entity_inside` hook
//! ([`crate::blocks::BlockBehaviour::entity_inside`]), in fluid → the fluid's; the collector
//! ([`InsideEffectCollector`]) flushes per step in enum order with each effect's before and
//! after callbacks.
//!
//! W0 stub: the collector records; the pass visits nothing. CF (W2) ports it.

use plank_types::Vec3;

use crate::entity::EntityRef;
use crate::world::BlockWorld;

/// `InsideBlockEffectType`, in its flush order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InsideEffect {
    /// Powder snow: freezing builds up.
    Freeze,
    /// Out of powder snow: freezing clears.
    ClearFreeze,
    /// Fire and soul fire.
    FireIgnite,
    /// Lava (and lava cauldrons).
    LavaIgnite,
    /// Water, water cauldrons, rain.
    Extinguish,
}

/// `InsideBlockEffectApplier.StepBasedCollector`: the effects of one movement step, flushed in
/// [`InsideEffect`] order.
#[derive(Debug, Clone, Default)]
pub struct InsideEffectCollector {
    effects: Vec<InsideEffect>,
}

impl InsideEffectCollector {
    /// An empty collector.
    pub fn new() -> Self {
        Self::default()
    }

    /// `apply(type)`: records an effect for this step (each type once).
    pub fn apply(&mut self, effect: InsideEffect) {
        if !self.effects.contains(&effect) {
            self.effects.push(effect);
        }
    }

    /// The effects recorded, in flush order, clearing them.
    pub fn take(&mut self) -> Vec<InsideEffect> {
        let mut effects = std::mem::take(&mut self.effects);
        effects.sort_unstable();
        effects
    }
}

/// `Entity.applyEffectsFromBlocks` for `entity` over the movements of its tick (`from`, `to`
/// pairs in order).
pub fn apply_effects_from_blocks(
    world: &mut dyn BlockWorld,
    entity: EntityRef,
    movements: &[(Vec3, Vec3)],
) {
    let _ = (world, entity, movements);
}
