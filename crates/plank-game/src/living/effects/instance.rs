//! `MobEffectInstance` (M10 design D27): duration, amplifier, ambient, visible, show icon and
//! the hidden chain; the `update` rules, the per-tick countdown with Paper's MC-259832 collapse
//! of the hidden chain, and the NBT form of one instance.
//!
//! The hidden chain keeps a weaker effect that outlasts a stronger one: when the stronger one
//! runs out, the hidden instance takes its place (a downgrade, sent as an update). Vanilla steps
//! one link per tick, so two links running out together leave a zero-duration effect for one
//! tick; Paper collapses every link that has run out at once.

use plank_nbt::{Compound, Tag};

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

    /// `new MobEffectInstance(effect, duration, amplifier, ambient, visible)`: the icon follows
    /// `visible` (`/effect give … true` hides both).
    pub const fn with_flags(
        effect: u32,
        duration: i32,
        amplifier: i32,
        ambient: bool,
        visible: bool,
    ) -> Self {
        Self {
            effect,
            duration,
            amplifier,
            ambient,
            visible,
            show_icon: visible,
            hidden: None,
        }
    }

    /// The copy constructor: the details without the hidden chain.
    fn details(&self) -> Self {
        Self {
            hidden: None,
            ..self.clone()
        }
    }

    /// `setDetailsFrom`: duration, amplifier and flags of `other` (not its hidden chain).
    fn set_details_from(&mut self, other: &Self) {
        self.duration = other.duration;
        self.amplifier = other.amplifier;
        self.ambient = other.ambient;
        self.visible = other.visible;
        self.show_icon = other.show_icon;
    }

    /// `update(other)`: merges a new instance of the same effect; `true` when it changed.
    ///
    /// A higher amplifier takes over (the current instance goes to the hidden chain when it
    /// outlasts the new one); the same amplifier with a longer duration extends; a lower
    /// amplifier with a longer duration joins the hidden chain. The flags follow the new
    /// instance (ambient only when it turns off or something else changed).
    pub fn update(&mut self, other: &Self) -> bool {
        let mut changed = false;
        if other.amplifier > self.amplifier {
            if other.is_shorter_than(self) {
                let old = self.hidden.take();
                let mut hidden = self.details();
                hidden.hidden = old;
                self.hidden = Some(Box::new(hidden));
            }
            self.amplifier = other.amplifier;
            self.duration = other.duration;
            changed = true;
        } else if self.is_shorter_than(other) {
            if other.amplifier == self.amplifier {
                self.duration = other.duration;
                changed = true;
            } else {
                match &mut self.hidden {
                    None => self.hidden = Some(Box::new(other.details())),
                    Some(hidden) => {
                        hidden.update(other);
                    }
                }
            }
        }
        if (!other.ambient && self.ambient) || changed {
            self.ambient = other.ambient;
            changed = true;
        }
        if other.visible != self.visible {
            self.visible = other.visible;
            changed = true;
        }
        if other.show_icon != self.show_icon {
            self.show_icon = other.show_icon;
            changed = true;
        }
        changed
    }

    /// `isShorterDurationThan(other)`.
    pub const fn is_shorter_than(&self, other: &Self) -> bool {
        !self.is_infinite() && (self.duration < other.duration || other.is_infinite())
    }

    /// `isInfiniteDuration`.
    pub const fn is_infinite(&self) -> bool {
        self.duration == INFINITE_DURATION
    }

    /// `hasRemainingDuration`.
    pub const fn has_remaining_duration(&self) -> bool {
        self.is_infinite() || self.duration > 0
    }

    /// `tickDownDuration`: the hidden chain first, then this instance (an infinite or
    /// finished duration stays).
    pub fn tick_down(&mut self) {
        if let Some(hidden) = &mut self.hidden {
            hidden.tick_down();
        }
        if !self.is_infinite() && self.duration != 0 {
            self.duration -= 1;
        }
    }

    /// `downgradeToHiddenEffect` with Paper's MC-259832 fix: while this instance has run out
    /// and a hidden one waits, the hidden one takes over. `true` when it downgraded.
    pub fn downgrade_to_hidden(&mut self) -> bool {
        let mut downgraded = false;
        while self.duration == 0 {
            let Some(hidden) = self.hidden.take() else {
                break;
            };
            let hidden = *hidden;
            self.set_details_from(&hidden);
            self.hidden = hidden.hidden;
            downgraded = true;
        }
        downgraded
    }

    /// The instance's fields in the NBT form of `MobEffectInstance.Details` (`amplifier`,
    /// `duration`, `ambient` and `show_particles` left out at their defaults; `show_icon`
    /// always; `hidden_effect` when there is one).
    pub(super) fn write_details(&self, out: &mut Compound) {
        if self.amplifier != 0 {
            // `UNSIGNED_BYTE`: the low 8 bits as a signed byte.
            out.insert(
                "amplifier",
                (self.amplifier & 0xFF).to_le_bytes()[0].cast_signed(),
            );
        }
        if self.duration != 0 {
            out.insert("duration", self.duration);
        }
        if self.ambient {
            out.insert("ambient", true);
        }
        if !self.visible {
            out.insert("show_particles", false);
        }
        out.insert("show_icon", self.show_icon);
        if let Some(hidden) = &self.hidden {
            let mut tag = Compound::new();
            hidden.write_details(&mut tag);
            out.insert("hidden_effect", Tag::Compound(tag));
        }
    }

    /// Reads the details of `effect` from `nbt` (the inverse of [`Self::write_details`]).
    pub(super) fn read_details(effect: u32, nbt: &Compound) -> Self {
        let visible = nbt.boolean("show_particles").unwrap_or(true);
        Self {
            effect,
            duration: nbt.int("duration").unwrap_or(0),
            amplifier: nbt
                .byte("amplifier")
                .map_or(0, |b| i32::from(b.cast_unsigned())),
            ambient: nbt.boolean("ambient").unwrap_or(false),
            visible,
            show_icon: nbt.boolean("show_icon").unwrap_or(visible),
            hidden: nbt
                .compound("hidden_effect")
                .map(|hidden| Box::new(Self::read_details(effect, hidden))),
        }
    }
}
