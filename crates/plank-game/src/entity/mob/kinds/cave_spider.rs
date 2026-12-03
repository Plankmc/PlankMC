//! `minecraft:cave_spider` (M11b CS): a smaller spider (12 health, its own type's box) with
//! the spider's goals, climbing, sounds and immunities ([`super::spider`]), no
//! `finalizeSpawn` draws at all (it returns the group without calling `Mob`'s part) and a
//! poisonous bite.
//!
//! **The bite** ([`after_hurt_target`], `CaveSpider.doHurtTarget` after a hit that went
//! through): a living target gets poison for 7 seconds on normal and 15 on hard (none on easy
//! or peaceful), amplifier 0, caused by the cave spider (Paper's cause `ATTACK`).

use super::super::sounds::MobSoundSet;
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::ai::MobAi;
use crate::entity::players::PlayerChange;
use crate::entity::{EntityKind, EntityRef};
use crate::living::effects::MobEffectInstance;

/// `registerGoals`: the spider's.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    super::spider::register_goals(ai, type_id);
}

/// The poison's seconds on the level's difficulty id: 7 on normal, 15 on hard, else none.
pub const fn poison_seconds(difficulty: i32) -> i32 {
    match difficulty {
        2 => 7,
        3 => 15,
        _ => 0,
    }
}

/// `CaveSpider.doHurtTarget`'s part after a hit that went through (see the module
/// documentation).
pub fn after_hurt_target(cx: &mut MobCtx<'_>, target: EntityRef) {
    if !matches!(cx.mob().species, Species::CaveSpider(_)) {
        return;
    }
    let seconds = poison_seconds(cx.environment().difficulty);
    if seconds <= 0 {
        return;
    }
    let Some(poison) = plank_data::effects::mob_effect_id("minecraft:poison") else {
        return;
    };
    let effect = MobEffectInstance::new(u32::from(poison), seconds * 20, 0);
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

/// The mob's sound events: the spider's.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    super::spider::sounds(mob, type_id)
}

/// `getBaseExperienceReward`: a monster's 5 plus the worn items.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

#[cfg(test)]
mod tests;
