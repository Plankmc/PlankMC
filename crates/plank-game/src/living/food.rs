//! Food and exhaustion (M10 design D28, DM §1.5): `FoodData` with its keys, the 4.0
//! exhaustion chunks (one per tick, cap 40), the shared tick timer (fast regeneration every 10
//! ticks at food 20 with saturation, slow every 80 at ≥ 18, starvation every 80 at 0 by
//! difficulty) and Paper's regeneration exhaustion.
//!
//! Paper's food hooks (S10): every food decrement from exhaustion fires its food event, which
//! sends `set_health` at once ([`LivingEvent::HealthSync`]) — also at food 0, where nothing
//! changes — and the tick's own check sends a second, identical one when the food changed. A
//! saturation decrease alone sends nothing. `FoodData.eat` fires the same hook; the eat has no
//! context, so it is counted ([`FoodData::take_syncs`]) and whoever holds the context raises
//! the events ([`flush_syncs`]). Regeneration exhaustion goes through
//! [`cause_food_exhaustion`], so creative-invulnerable players gain none.

use plank_nbt::{Compound, Tag};

use super::damage::{self, DamageSource};
use super::tick::TickHurt;
use super::{LivingCtx, LivingEvent, LivingState};

/// The keys of `FoodData`.
pub const KEYS: [&str; 4] = [
    "foodLevel",
    "foodTickTimer",
    "foodSaturationLevel",
    "foodExhaustionLevel",
];
/// `FoodConstants.MAX_FOOD`.
pub const MAX_FOOD: i32 = 20;
/// `FoodConstants.START_SATURATION`.
pub const START_SATURATION: f32 = 5.0;
/// `FoodConstants.EXHAUSTION_DROP`.
pub const EXHAUSTION_DROP: f32 = 4.0;
/// `FoodConstants.MAX_EXHAUSTION`.
pub const MAX_EXHAUSTION: f32 = 40.0;
/// The fast regeneration's cap on the saturation spent per heal (`min(saturation, 6)`), also
/// the slow regeneration's exhaustion (`FoodConstants.EXHAUSTION_HEAL`).
pub const EXHAUSTION_HEAL: f32 = 6.0;
/// `FoodConstants.HEAL_LEVEL`: the slow regeneration's lowest food level.
pub const HEAL_LEVEL: i32 = 18;
/// The fast regeneration's interval in ticks.
pub const FAST_REGEN_TICKS: i32 = 10;
/// The slow regeneration's and starvation's interval in ticks.
pub const SLOW_REGEN_TICKS: i32 = 80;
/// The starvation damage type.
pub const STARVE: &str = "minecraft:starve";

/// `FoodData`.
#[derive(Debug, Clone, PartialEq)]
pub struct FoodData {
    /// `foodLevel`.
    pub food_level: i32,
    /// `saturationLevel`.
    pub saturation: f32,
    /// `exhaustionLevel`.
    pub exhaustion: f32,
    /// `tickTimer`.
    pub tick_timer: i32,
    /// Paper's food hooks fired by [`FoodData::eat`] and not yet raised as
    /// [`LivingEvent::HealthSync`] (not saved).
    syncs: u32,
}

impl Default for FoodData {
    fn default() -> Self {
        Self {
            food_level: MAX_FOOD,
            saturation: START_SATURATION,
            exhaustion: 0.0,
            tick_timer: 0,
            syncs: 0,
        }
    }
}

impl FoodData {
    /// `addExhaustion`: capped at 40 (callers outside the food rules go through
    /// [`cause_food_exhaustion`]).
    pub fn add_exhaustion(&mut self, amount: f32) {
        self.exhaustion = (self.exhaustion + amount).min(MAX_EXHAUSTION);
    }

    /// `eat(nutrition, saturation modifier)`: the saturation gained is
    /// `nutrition × modifier × 2` (`FoodConstants.saturationByModifier`).
    #[allow(clippy::cast_precision_loss, reason = "vanilla's float of a small int")]
    pub fn eat(&mut self, nutrition: i32, saturation: f32) {
        self.add(nutrition, nutrition as f32 * saturation * 2.0);
    }

    /// `eat(FoodProperties)` (`add`): food up to 20, then saturation up to the new food level;
    /// Paper's food hook fires (one [`LivingEvent::HealthSync`] owed).
    #[allow(clippy::cast_precision_loss, reason = "vanilla's float of a small int")]
    pub fn add(&mut self, nutrition: i32, saturation: f32) {
        self.food_level = nutrition.saturating_add(self.food_level).clamp(0, MAX_FOOD);
        self.saturation = (saturation + self.saturation).clamp(0.0, self.food_level as f32);
        self.syncs += 1;
    }

    /// `needsFood`: below 20.
    pub fn needs_food(&self) -> bool {
        self.food_level < MAX_FOOD
    }

    /// Takes the food hooks [`FoodData::eat`] fired since the last call.
    pub fn take_syncs(&mut self) -> u32 {
        std::mem::take(&mut self.syncs)
    }

    /// Reads the keys (`readAdditionalSaveData`): each absent key keeps its default.
    pub fn from_nbt(nbt: &Compound) -> Self {
        Self {
            food_level: nbt.int("foodLevel").unwrap_or(MAX_FOOD),
            tick_timer: nbt.int("foodTickTimer").unwrap_or(0),
            saturation: nbt.float("foodSaturationLevel").unwrap_or(START_SATURATION),
            exhaustion: nbt.float("foodExhaustionLevel").unwrap_or(0.0),
            syncs: 0,
        }
    }

    /// Writes the keys (`addAdditionalSaveData`).
    pub fn write_nbt(&self, out: &mut Compound) {
        out.insert("foodLevel", Tag::Int(self.food_level));
        out.insert("foodTickTimer", Tag::Int(self.tick_timer));
        out.insert("foodSaturationLevel", Tag::Float(self.saturation));
        out.insert("foodExhaustionLevel", Tag::Float(self.exhaustion));
    }
}

/// `Player.causeFoodExhaustion`: nothing for a player with the invulnerable ability (creative
/// and spectator).
pub fn cause_food_exhaustion(state: &mut LivingState, invulnerable: bool, amount: f32) {
    if !invulnerable {
        state.food.add_exhaustion(amount);
    }
}

/// Raises one [`LivingEvent::HealthSync`] per food hook [`FoodData::eat`] fired.
pub fn flush_syncs(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    for _ in 0..state.food.take_syncs() {
        ctx.events().push(LivingEvent::HealthSync);
    }
}

/// `isHurt`: alive below the maximum health.
fn is_hurt(state: &LivingState) -> bool {
    state.health > 0.0 && state.health < state.max_health()
}

/// `FoodData.tick` (after the living tick, D33): one exhaustion chunk at most, then the
/// regeneration or starvation timer. Returns the starvation hurt it asked for, if any.
pub fn tick(state: &mut LivingState, ctx: &mut dyn LivingCtx) -> Option<TickHurt> {
    let (difficulty, natural_regeneration) = {
        let context = ctx.world().context_ref();
        (
            context.environment.difficulty,
            context.rules.natural_health_regeneration,
        )
    };
    let food = &mut state.food;
    if food.exhaustion > EXHAUSTION_DROP {
        food.exhaustion -= EXHAUSTION_DROP;
        if food.saturation > 0.0 {
            food.saturation = (food.saturation - 1.0).max(0.0);
        } else if difficulty != 0 {
            // Paper's food event fires for every decrement, also from 0.
            food.food_level = (food.food_level - 1).max(0);
            ctx.events().push(LivingEvent::HealthSync);
        }
    }
    let invulnerable = ctx.abilities().invulnerable;
    let food = &state.food;
    if natural_regeneration && food.saturation > 0.0 && is_hurt(state) && food.food_level >= 20 {
        state.food.tick_timer += 1;
        if state.food.tick_timer >= FAST_REGEN_TICKS {
            let spent = state.food.saturation.min(EXHAUSTION_HEAL);
            damage::heal(state, ctx, spent / 6.0);
            cause_food_exhaustion(state, invulnerable, spent);
            state.food.tick_timer = 0;
        }
    } else if natural_regeneration && food.food_level >= HEAL_LEVEL && is_hurt(state) {
        state.food.tick_timer += 1;
        if state.food.tick_timer >= SLOW_REGEN_TICKS {
            damage::heal(state, ctx, 1.0);
            cause_food_exhaustion(state, invulnerable, EXHAUSTION_HEAL);
            state.food.tick_timer = 0;
        }
    } else if food.food_level <= 0 {
        state.food.tick_timer += 1;
        if state.food.tick_timer >= SLOW_REGEN_TICKS {
            let health = state.health;
            let mut hurt = None;
            if health > 10.0 || difficulty == 3 || (health > 1.0 && difficulty == 2) {
                let outcome = damage::hurt(state, ctx, &DamageSource::of(STARVE), 1.0);
                hurt = Some(TickHurt {
                    kind: STARVE.to_owned(),
                    amount: 1.0,
                    hurt: outcome.hurt,
                });
            }
            state.food.tick_timer = 0;
            return hurt;
        }
    } else {
        state.food.tick_timer = 0;
    }
    None
}

#[cfg(test)]
mod tests;
