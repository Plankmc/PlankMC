//! The impulse context (M10b design B29; inferred from `LivingEntity.causeFallDamage` and
//! `ServerPlayer`'s explosion hook): what lets a player fall back to where a wind charge, the
//! mace's smash or Wind Burst launched it without taking that fall's damage.
//!
//! A wind-charge explosion that knocks a player sets the impact to the player's position with
//! grace 40 ([`ImpulseContext::set`]); the mace's smash keeps the lower of the previous impact
//! and the current position, grace 40 ([`ImpulseContext::set_lowest`], B43); Lunge's impulse
//! graces 10; Wind Burst's explosion has no source entity, so it keeps the smash's impact and
//! ends the grace. A fall with an impact counts at most `impact.y − y`
//! ([`ImpulseContext::effective_fall`]); landing at or above the impact resets the context,
//! otherwise it resets once the grace, counted down in the living tick
//! ([`ImpulseContext::tick`]), is 0 ([`ImpulseContext::on_landing`]); any fall damage resets
//! it.
//!
//! Saved with the player as vanilla's `LivingEntity` does: `current_explosion_impact_pos` (three
//! doubles, only when set) and `current_impulse_context_reset_grace_time` (always). The
//! fall-damage flag is not saved (vanilla keeps it in memory only).

use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

/// The grace of an explosion's or a smash's impulse (ticks).
pub const IMPACT_GRACE: i32 = 40;
/// The grace of Wind Burst's and Lunge's impulses (ticks).
pub const SHORT_GRACE: i32 = 10;

/// The saved key of the impact position.
pub const IMPACT_KEY: &str = "current_explosion_impact_pos";
/// The saved key of the grace.
pub const GRACE_KEY: &str = "current_impulse_context_reset_grace_time";

/// `Player.currentImpulseImpactPos`, `ignoreFallDamageFromCurrentImpulse` and
/// `currentImpulseContextResetGraceTime`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ImpulseContext {
    /// The impact position, when an impulse is current.
    pub impact: Option<Vec3>,
    /// Set with the impact (kept for callers); vanilla 26.3 caps the fall whenever an impact
    /// is current (`isIgnoringFallDamageFromCurrentImpulse` is `impact != null`), so the cap
    /// survives a reload that restores only the impact.
    pub ignore_fall_damage: bool,
    /// Ticks before a landing below the impact resets the context.
    pub grace: i32,
}

impl ImpulseContext {
    /// An impulse from `impact` with `grace` (a wind-charge explosion, Wind Burst, Lunge).
    pub fn set(&mut self, impact: Vec3, grace: i32) {
        self.impact = Some(impact);
        self.ignore_fall_damage = true;
        // `applyPostImpulseGraceTime`: the larger grace wins.
        self.grace = self.grace.max(grace);
    }

    /// The mace's smash (B43): the impact is the lower of the current one and `pos`.
    pub fn set_lowest(&mut self, pos: Vec3, grace: i32) {
        let impact = match self.impact {
            Some(previous) if previous.y < pos.y => previous,
            _ => pos,
        };
        self.set(impact, grace);
    }

    /// `resetCurrentImpulseContext`.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The living tick's countdown of the grace.
    pub fn tick(&mut self) {
        if self.grace > 0 {
            self.grace -= 1;
        }
    }

    /// The fall distance a landing at height `y` counts: at most `impact.y − y` (never below
    /// 0) while an impact is current, else `fall`.
    pub fn effective_fall(&self, fall: f64, y: f64) -> f64 {
        match self.impact {
            Some(impact) => fall.min((impact.y - y).max(0.0)),
            _ => fall,
        }
    }

    /// A landing at height `y`: at or above the impact the context resets, below it only once
    /// the grace is spent.
    pub fn on_landing(&mut self, y: f64) {
        if let Some(impact) = self.impact
            && (y >= impact.y || self.grace == 0)
        {
            self.reset();
        }
    }

    /// Reads the saved keys (absent keys: no impulse).
    pub fn from_nbt(nbt: &Compound) -> Self {
        let impact = match nbt.get(IMPACT_KEY) {
            Some(Tag::List(values)) if values.len() == 3 => {
                let mut xyz = values.iter().filter_map(|tag| match tag {
                    Tag::Double(v) => Some(*v),
                    _ => None,
                });
                match (xyz.next(), xyz.next(), xyz.next()) {
                    (Some(x), Some(y), Some(z)) => Some(Vec3::new(x, y, z)),
                    _ => None,
                }
            }
            _ => None,
        };
        Self {
            impact,
            ignore_fall_damage: impact.is_some(),
            grace: nbt.int(GRACE_KEY).unwrap_or(0),
        }
    }

    /// Writes the saved keys (the impact only when set).
    pub fn write_nbt(&self, out: &mut Compound) {
        if let Some(impact) = self.impact {
            out.insert(
                IMPACT_KEY,
                Tag::List(vec![
                    Tag::Double(impact.x),
                    Tag::Double(impact.y),
                    Tag::Double(impact.z),
                ]),
            );
        }
        out.insert(GRACE_KEY, Tag::Int(self.grace));
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "exact values")]
mod tests {
    use super::*;

    /// B29: the fall is capped at the impact; landing at or above it resets, below it only
    /// after the grace; the smash keeps the lower impact; the keys round-trip.
    #[test]
    fn impulse_caps_resets_and_round_trips() {
        let mut context = ImpulseContext::default();
        assert_eq!(context.effective_fall(10.0, 60.0), 10.0);
        context.set(Vec3::new(0.0, 64.0, 0.0), IMPACT_GRACE);
        assert_eq!(context.effective_fall(10.0, 60.0), 4.0);
        assert_eq!(context.effective_fall(10.0, 70.0), 0.0);
        context.on_landing(60.0);
        assert!(context.impact.is_some());
        for _ in 0..IMPACT_GRACE {
            context.tick();
        }
        context.on_landing(60.0);
        assert_eq!(context, ImpulseContext::default());

        context.set(Vec3::new(0.0, 64.0, 0.0), IMPACT_GRACE);
        context.set_lowest(Vec3::new(0.0, 70.0, 0.0), IMPACT_GRACE);
        assert_eq!(context.impact, Some(Vec3::new(0.0, 64.0, 0.0)));
        context.set_lowest(Vec3::new(0.0, 50.0, 0.0), SHORT_GRACE);
        assert_eq!(context.impact, Some(Vec3::new(0.0, 50.0, 0.0)));

        let mut out = Compound::new();
        context.write_nbt(&mut out);
        assert_eq!(ImpulseContext::from_nbt(&out), context);
        context.on_landing(50.0);
        let mut out = Compound::new();
        context.write_nbt(&mut out);
        assert!(!out.contains_key(IMPACT_KEY));
        assert_eq!(ImpulseContext::from_nbt(&out), ImpulseContext::default());
    }
}
