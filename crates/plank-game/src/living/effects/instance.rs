//! `MobEffectInstance` (M10 design D27): duration, amplifier, ambient, visible, show icon and
//! the hidden chain (Paper's MC-259832 collapse); the `update` rules and the 600-tick refresh.
//!
//! W0 stub: the fields. EF (W2) fills the rules.

/// `MobEffectInstance.INFINITE_DURATION`.
pub const INFINITE_DURATION: i32 = -1;

/// `MobEffectInstance`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent effect flags"
)]
pub struct MobEffectInstance {
    /// `minecraft:mob_effect` registry id.
    pub effect: u32,
    /// Ticks left (`INFINITE_DURATION` for an endless effect).
    pub duration: i32,
    /// Amplifier (level − 1).
    pub amplifier: i32,
    /// `ambient` (beacons, conduits).
    pub ambient: bool,
    /// `visible`: particles shown.
    pub visible: bool,
    /// `showIcon`.
    pub show_icon: bool,
    /// `hiddenEffect`: a weaker, longer instance that resumes when this one ends.
    pub hidden: Option<Box<MobEffectInstance>>,
}

impl MobEffectInstance {
    /// An instance with particles and icon shown, not ambient.
    pub const fn new(effect: u32, duration: i32, amplifier: i32) -> Self {
        Self {
            effect,
            duration,
            amplifier,
            ambient: false,
            visible: true,
            show_icon: true,
            hidden: None,
        }
    }

    /// `update(other)`: merges a new instance of the same effect; `true` when it changed.
    pub fn update(&mut self, other: &Self) -> bool {
        let _ = other;
        false
    }

    /// `isInfiniteDuration`.
    pub const fn is_infinite(&self) -> bool {
        self.duration == INFINITE_DURATION
    }
}
