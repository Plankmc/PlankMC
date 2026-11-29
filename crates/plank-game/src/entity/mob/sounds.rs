//! Mob sounds (M11a design §5 LT): ambient, hurt and death sounds through the data's mob
//! sounds and the species' overrides, and the voice pitch.
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: LT fills the bodies and drops this allow"
)]

use super::MobCtx;

/// The sound events of a mob (`minecraft:sound_event` ids), `None` for none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MobSoundSet {
    /// `getAmbientSound`.
    pub ambient: Option<u32>,
    /// `getHurtSound`.
    pub hurt: Option<u32>,
    /// `getDeathSound`.
    pub death: Option<u32>,
    /// The step sound.
    pub step: Option<u32>,
}

/// `getVoicePitch` (drawn for silent mobs too, design D8).
pub fn voice_pitch(cx: &mut MobCtx<'_>) -> f32 {
    1.0
}
