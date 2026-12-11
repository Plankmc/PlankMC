//! The llama's own target goals (M11d LL): `LlamaHurtByTargetGoal` (the hurt-by goal that
//! stops once the llama spat) and `TraderLlamaDefendWanderingTraderGoal` (the trader llama
//! attacks whoever hurt the wandering trader that leads it).
//!
//! The wandering trader is M11e's; a trader llama's leash holder resolves by UUID to any
//! stored entity of the `minecraft:wandering_trader` type, so the goal and the despawn rule
//! work as soon as the trader exists as an entity.

use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::goal::target::{HurtByTargetGoal, TargetBase};
use crate::entity::ai::goal::{Flags, TARGET};
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::mob::{Mob, kinds::llama};
use crate::world::BlockWorld;

/// The entity type of the wandering trader.
pub const WANDERING_TRADER: &str = "minecraft:wandering_trader";

/// `Llama.LlamaHurtByTargetGoal`: `HurtByTargetGoal` whose `canContinueToUse` clears
/// `didSpit` and stops once the llama spat.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LlamaHurtByTargetGoal {
    /// The wrapped goal.
    pub base: HurtByTargetGoal,
}

impl LlamaHurtByTargetGoal {
    /// `new LlamaHurtByTargetGoal(llama)`.
    pub fn new() -> Self {
        Self {
            base: HurtByTargetGoal::new(Vec::new()),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "LlamaHurtByTargetGoal"
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.base.can_use(cx)
    }

    /// `canContinueToUse`: a llame that spat clears the flag and stops.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if let Some(data) = llama::llama_of_mut(cx.mob.mob_mut())
            && data.did_spit
        {
            data.did_spit = false;
            return false;
        }
        self.base.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.base.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.base.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// The stored entity a mob's leash holds, when it is of type `name`.
pub fn leash_holder_of_type(world: &dyn BlockWorld, mob: &Mob, name: &str) -> Option<i32> {
    let holder = mob.mob.leash.as_ref()?.holder()?;
    let view = crate::entity::mob::leash::resolve_holder(world, holder)?;
    let EntityRef::Stored(id) = view.holder else {
        return None;
    };
    let entity = world.context_ref().entities.get(id)?;
    (crate::entity::types::type_name(entity.base.type_id) == Some(name)).then_some(id)
}

/// `isLeashedToWanderingTrader`.
pub fn is_leashed_to_wandering_trader(world: &dyn BlockWorld, mob: &Mob) -> bool {
    leash_holder_of_type(world, mob, WANDERING_TRADER).is_some()
}

/// `TraderLlama.TraderLlamaDefendWanderingTraderGoal`: attacks whoever last hurt the
/// wandering trader that leads it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TraderDefendGoal {
    /// The shared target rules.
    pub base: TargetBase,
    /// `ownerLastHurtBy`.
    pub owner_last_hurt_by: Option<EntityRef>,
    /// `timestamp`: the trader hurt-by stamp acted on.
    pub timestamp: i32,
}

impl TraderDefendGoal {
    /// `new TraderLlamaDefendWanderingTraderGoal(traderLlama)`.
    pub fn new() -> Self {
        Self {
            base: TargetBase::new(false, false),
            ..Self::default()
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "TraderLlamaDefendWanderingTraderGoal"
    }

    /// `canUse`: the llama is leashed to the wandering trader, whose last attacker is new and
    /// attackable.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(trader) = leash_holder_of_type(&*cx.mob.world, cx.mob.mob(), WANDERING_TRADER)
        else {
            return false;
        };
        let Some((target, stamp)) = last_hurt_by(&*cx.mob.world, trader) else {
            return false;
        };
        if stamp == self.timestamp {
            return false;
        }
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        if !self
            .base
            .can_attack(cx, &facts, &TargetingConditions::default())
        {
            return false;
        }
        self.owner_last_hurt_by = Some(target);
        true
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.base.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the trader's attacker becomes the target, its stamp remembered.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.mob
            .set_target(self.owner_last_hurt_by, crate::hooks::TargetReason::Unknown);
        if let Some(trader) = leash_holder_of_type(&*cx.mob.world, cx.mob.mob(), WANDERING_TRADER)
            && let Some((_, stamp)) = last_hurt_by(&*cx.mob.world, trader)
        {
            self.timestamp = stamp;
        }
        self.base.start();
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.base.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// The trader's `lastHurtByMob` and its stamp.
fn last_hurt_by(world: &dyn BlockWorld, trader: i32) -> Option<(EntityRef, i32)> {
    let entity = world.context_ref().entities.get(trader)?;
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    mob.mob.last_hurt_by_mob
}
