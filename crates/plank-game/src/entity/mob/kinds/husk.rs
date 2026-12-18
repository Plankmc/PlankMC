//! `minecraft:husk` (M11a design §5 ZS, M3.2): a zombie that does not burn (not in
//! `#burn_in_daylight`), Hunger on hit, and the conversion to a zombie.
//!
//! The husk has the zombie's goals, reinforcements and doors ([`super::zombie`]). Its drowning
//! tracker converts it into a zombie after 600 ticks with the eyes in water plus 300 (level
//! event 1041, [`super::super::convert`]). A hit that went through with an empty main hand on
//! a living target adds Hunger for `140 × (int) effective difficulty` ticks (Paper's cause
//! `ATTACK`; the planned `entity.potion_effect` hook is not asked yet).

use super::super::convert::TrackerSpec;
use super::super::sounds::MobSoundSet;
use super::super::{Mob, MobCtx};
use super::zombie::sound;
use crate::entity::ai::MobAi;
use crate::entity::players::PlayerChange;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::TransformReason;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::living::effects::MobEffectInstance;
use plank_items::components::equippable::EquipmentSlot;

/// The husk's drowning tracker: into a zombie (level event 1041).
pub const DROWNING: TrackerSpec = TrackerSpec {
    data_slot: "DATA_DROWNED_CONVERSION_ID",
    total_affliction: 600,
    total_conversion: 300,
    to_type: "minecraft:zombie",
    reason: TransformReason::Drowned,
    sound: None,
};

/// `registerGoals`: the zombie's.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    super::zombie::register_goals(ai, type_id);
}

/// The species part of `aiStep`: the drowning tracker (into a zombie), then the living flags.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    super::zombie::tick_drowning(cx, &DROWNING);
    if cx.entity().is_some() {
        super::zombie::tick_freezing(cx);
    }
}

/// The species part of `actuallyHurt` after a hurt: the zombie's reinforcements.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    super::zombie::on_hurt(cx, source, outcome);
}

/// `Husk.doHurtTarget`'s tail after a hit on `target` that went through: with an empty main
/// hand, a living target gets Hunger for `140 × (int) effective difficulty` ticks.
pub fn after_hurt_target(cx: &mut MobCtx<'_>, target: EntityRef) {
    if !matches!(cx.mob().species, super::super::species::Species::Husk(_))
        || !cx
            .mob()
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .is_empty()
    {
        return;
    }
    let Some(hunger) = plank_data::effects::mob_effect_id("minecraft:hunger") else {
        return;
    };
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
    let duration = 140 * (cx.difficulty().effective_difficulty() as i32);
    let effect = MobEffectInstance::new(u32::from(hunger), duration, 0);
    match target {
        EntityRef::Player(player) => {
            let source = Some(EntityRef::Stored(cx.id));
            cx.players.apply(
                &mut *cx.world,
                player,
                PlayerChange::AddEffect { effect, source },
            );
        }
        EntityRef::Stored(id) => {
            let living = matches!(
                cx.world.context_ref().entities.get(id).map(|e| &e.kind),
                Some(EntityKind::Mob(_))
            );
            if living {
                super::super::living::with_living(&mut *cx.world, id, |state, ctx| {
                    crate::living::effects::add_effect(state, ctx, effect);
                });
            }
        }
    }
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    MobSoundSet {
        ambient: sound("minecraft:entity.husk.ambient"),
        hurt: sound("minecraft:entity.husk.hurt"),
        death: sound("minecraft:entity.husk.death"),
        step: sound("minecraft:entity.husk.step"),
    }
}

/// `getBaseExperienceReward`: the zombie's.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::zombie::experience_reward(cx)
}
