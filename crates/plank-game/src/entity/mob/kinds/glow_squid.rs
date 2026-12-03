//! `minecraft:glow_squid` (M11b AQ, research "Aquatic mobs"): a squid ([`super::squid`]) that
//! goes dark for a while when hurt.
//!
//! **Record.** The squid's fields plus `DarkTicksRemaining` (saved, default 0; synched as
//! `DATA_DARK_TICKS_REMAINING`, index 18). It squirts `glow_squid_ink` with its own squirt
//! sound; its ambient, hurt and death sounds come from the type's data. The glow ink sac is
//! its death loot table's.
//!
//! **`aiStep`** (after the squid's): a positive dark timer counts down by one, then the glow
//! particle's position is drawn (`getRandomX(0.6)`, `getRandomY()`, `getRandomZ(0.6)`: three
//! `nextDouble` of the entity random every tick) for a client-only `addParticle` that the
//! server never sends.
//!
//! **Hurt.** After the squid's part (the ink), any hurt that went through sets the timer to
//! 100.
//!
//! **Spawn rule** ([`super::super::placement`]): at or below 33 blocks under the sea level, a
//! raw brightness of 0 (the sky light without the level's darkening, or the block light) and
//! a plain `minecraft:water` block (a waterlogged block does not count).

use super::super::MobCtx;
use super::super::species::{GlowSquidData, Species};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::living::damage::{DamageSource, HurtOutcome};

/// The dark time a hurt starts.
pub const DARK_TICKS_ON_HURT: i32 = 100;

/// The glow squid fields.
fn glow<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut GlowSquidData> {
    match &mut cx.mob_mut().species {
        Species::GlowSquid(glow) => Some(glow),
        _ => None,
    }
}

/// `setDarkTicks`: the field and its synched value.
pub fn set_dark_ticks(cx: &mut MobCtx<'_>, ticks: i32) {
    let Some(glow) = glow(cx) else {
        return;
    };
    glow.dark_ticks = ticks;
    let type_id = cx.type_id();
    sync_dark_ticks(type_id, ticks, &mut cx.base_mut().data);
}

/// The synched `DATA_DARK_TICKS_REMAINING`: left at its default until it is first set, so a
/// pairing sends only a changed value.
pub fn sync_dark_ticks(type_id: i32, ticks: i32, data: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_DARK_TICKS_REMAINING") else {
        return;
    };
    if ticks != 0 || data.get(slot).is_some() {
        data.set(slot, DataValue::Int(ticks));
    }
}

/// The glow squid's part of `aiStep` (see the module documentation).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    super::squid::ai_step(cx);
    let Some(ticks) = glow(cx).map(|glow| glow.dark_ticks) else {
        return;
    };
    if ticks > 0 {
        set_dark_ticks(cx, ticks - 1);
    }
    // The glow particle's `getRandomX(0.6)`, `getRandomY()` and `getRandomZ(0.6)`.
    let e = cx.e();
    let _ = (e.next_double(), e.next_double(), e.next_double());
}

/// The glow squid's part of `hurtServer` after the living one: the squid's ink, then a hurt
/// that went through darkens it for 100 ticks.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    super::squid::after_hurt(cx, source, outcome);
    if outcome.hurt {
        set_dark_ticks(cx, DARK_TICKS_ON_HURT);
    }
}
