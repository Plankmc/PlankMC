//! The damage pipeline (M10 design D23, DM §1.2 with Paper's form): the gates, the cooldown
//! branch, `actually_hurt` (armor, resistance, enchantment protection, absorption,
//! exhaustion, combat record, health), kill credit, `damage_event`, `mark_hurt`, knockback,
//! `hurt_animation`, death or the hurt sound, `on_mob_hurt` effect hooks.
//!
//! Domain rules hurting a player (explosions, anvils, stalactites) push
//! [`crate::entity::events::EntityEvent::PlayerHurt`]; the application runs [`hurt`] for it
//! during the drain. `/damage` and `/kill` call the same entry.
//!
//! W0 stub: nothing is hurt. LS (W2) fills it.

use plank_types::Vec3;

use super::{LivingCtx, LivingState};
use crate::entity::EntityRef;

/// A damage source (`DamageSource`): its type and the entities and position behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct DamageSource {
    /// The `minecraft:damage_type` key (`minecraft:fall`, `minecraft:player_attack`, ...).
    pub kind: String,
    /// `directEntity` (the arrow, the TNT, the attacker in melee).
    pub direct: Option<EntityRef>,
    /// `causingEntity` (the shooter, the TNT's owner, the attacker).
    pub causing: Option<EntityRef>,
    /// `damageSourcePosition` (explosions without an entity, blocks).
    pub position: Option<Vec3>,
}

impl DamageSource {
    /// A source of `kind` with no entity or position (`damageSources().source(kind)`).
    pub fn of(kind: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            direct: None,
            causing: None,
            position: None,
        }
    }

    /// `generic_kill` (`/kill`).
    pub fn generic_kill() -> Self {
        Self::of("minecraft:generic_kill")
    }
}

/// What a hurt did (Paper's form of `hurtServer`'s result).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HurtOutcome {
    /// `success = !blocked` (Paper): the hurt went through.
    pub hurt: bool,
    /// The damage dealt to health and absorption after every reduction.
    pub dealt: f32,
    /// The damage a shield blocked (always 0 in M10).
    pub blocked: f32,
    /// The entity died (the totem did not save it).
    pub died: bool,
}

/// `LivingEntity.hurtServer(level, source, amount)` (and `ServerPlayer`'s gates).
pub fn hurt(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    amount: f32,
) -> HurtOutcome {
    let _ = (state, ctx, source, amount);
    HurtOutcome::default()
}

/// `LivingEntity.heal(amount)`: health raised up to the maximum.
pub fn heal(state: &mut LivingState, ctx: &mut dyn LivingCtx, amount: f32) {
    let _ = (state, ctx, amount);
}
