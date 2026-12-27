//! Status effects, all of them (M10 design D27, DM §1.6): the active effects of a living
//! entity ([`Effects`]), the instance rules ([`instance`]) and each effect's server behaviour
//! ([`behaviour`]); NBT `active_effects`.
//!
//! **Adding and removing.** [`add_effect`], [`remove_effect`] and [`remove_all_effects`] run
//! vanilla's `addEffect`, `removeEffect` and `removeAllEffects` with their side effects at
//! once: the attribute modifiers of the data scaled by `amplifier + 1`, the reaction to a lower
//! maximum (health or absorption clamped), absorption's start, the omen sounds, and the
//! `EffectUpdated` / `EffectRemoved` living events. The map-only forms ([`Effects::add`],
//! [`Effects::remove`], [`Effects::remove_all`]) record those side effects as notices that
//! [`apply_pending`] (and the next [`tick_effects`]) carries out, for callers without a
//! [`LivingCtx`].
//!
//! **Packets.** Each `EffectUpdated` event has a snapshot ([`EffectWire`], taken with
//! [`Effects::take_wire`]) with the values and the flags of its `update_mob_effect`: the blend
//! bit only on the first update of a newly added effect (S14), never on an update, the
//! hidden-chain downgrade, the refresh or the join and respawn resend
//! ([`Effects::resend_wires`]). `update_mob_effect` and `remove_mob_effect` go to the affected
//! player only.
//!
//! **Ticking.** [`tick_effects`] runs every effect's `tickServer` in **insertion order** (Paper
//! iterates a hash map whose order changes across restarts; S14), with Paper's deferral of the
//! adds and removes made while the effects tick (applied in call order after the loop). An
//! update is resent whenever the remaining duration is a positive multiple of 600. When
//! anything changed, the synched values are recomputed right before the next tracker pass
//! (`updateDataBeforeSync`, [`Effects::take_data_changes`], [`EffectsData`]): the particle list
//! (living index 10, the effects with visible particles only), the ambience (index 11, every
//! effect), invisibility (shared flag bit 5) and the glowing effect (bit 6, or'ed with the
//! `Glowing` tag by the application).

pub mod behaviour;
pub mod infested;
pub mod instance;
pub mod oozing;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, VecDeque};

use plank_nbt::{Compound, Tag};

use super::{LivingCtx, LivingEvent, LivingState};
use crate::attribute::definitions::names;
use crate::living::damage::DamageSource;
pub use behaviour::{Body, effect_id, effect_name};
pub use instance::{INFINITE_DURATION, MobEffectInstance};

/// The key of the active effects.
pub const KEY: &str = "active_effects";

/// An update is resent whenever the remaining duration is a positive multiple of this.
pub const REFRESH_INTERVAL: i32 = 600;

/// Snapshots kept for `update_mob_effect` before the oldest are dropped (a caller that never
/// takes them cannot grow the queue without bound).
const MAX_WIRES: usize = 256;

/// What one `update_mob_effect` carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent effect flags"
)]
pub struct EffectWire {
    /// `minecraft:mob_effect` registry id.
    pub effect: u32,
    /// The amplifier.
    pub amplifier: i32,
    /// The remaining duration (−1 infinite).
    pub duration: i32,
    /// Ambient.
    pub ambient: bool,
    /// Particles shown.
    pub visible: bool,
    /// Icon shown.
    pub show_icon: bool,
    /// The client blends the effect in (only the first update of a newly added effect).
    pub blend: bool,
}

impl EffectWire {
    fn of(instance: &MobEffectInstance, blend: bool) -> Self {
        Self {
            effect: instance.effect,
            amplifier: instance.amplifier,
            duration: instance.duration,
            ambient: instance.ambient,
            visible: instance.visible,
            show_icon: instance.show_icon,
            blend,
        }
    }

    /// The flag byte: ambient 1, visible 2, icon 4, blend 8.
    pub const fn flags(&self) -> u8 {
        (self.ambient as u8)
            | ((self.visible as u8) << 1)
            | ((self.show_icon as u8) << 2)
            | ((self.blend as u8) << 3)
    }
}

/// One particle of the synched particle list (`MobEffect.createParticleOptions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectParticle {
    /// `minecraft:entity_effect` with the effect's colour as `0xAARRGGBB` (alpha 255, or 38
    /// for an ambient effect).
    Colored(u32),
    /// An option-less particle (`minecraft:particle_type` registry id): wind charged, weaving,
    /// oozing, infested, raid and trial omen.
    Simple(u32),
}

impl EffectParticle {
    /// The particle of `instance`.
    pub fn of(instance: &MobEffectInstance) -> Self {
        let data = behaviour::data(instance.effect);
        let particle = data.map_or("minecraft:entity_effect", |data| data.particle);
        if particle == "minecraft:entity_effect" {
            let alpha: u32 = if instance.ambient { 38 } else { 255 };
            Self::Colored((alpha << 24) | data.map_or(0, |data| data.color & 0x00FF_FFFF))
        } else {
            Self::Simple(
                plank_data::registry::static_registry("minecraft:particle_type")
                    .and_then(|registry| registry.id_of(particle))
                    .unwrap_or(0),
            )
        }
    }
}

/// The synched values the effects drive (`updateInvisibilityStatus`, `updateGlowingStatus`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectsData {
    /// Living index 10: the particles, in effect order.
    pub particles: Vec<EffectParticle>,
    /// Living index 11: every effect is ambient.
    pub ambient: bool,
    /// Shared flag bit 5 (invisibility).
    pub invisible: bool,
    /// The glowing effect (shared flag bit 6 together with the `Glowing` tag).
    pub glowing: bool,
}

/// The synched values that must be sent (the application's tracker takes them).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectsDataChanges {
    /// Index 10, when set since the last take. A list holding a coloured particle counts as
    /// changed on every recomputation, as vanilla's options compare by identity.
    pub particles: Option<Vec<EffectParticle>>,
    /// Index 11, when it changed.
    pub ambient: Option<bool>,
}

/// A side effect of the map-only operations, carried out by [`apply_pending`].
#[derive(Debug, Clone, PartialEq)]
enum Notice {
    /// `onEffectAdded` (and `MobEffect.onEffectAdded`), with the applying entity.
    Added {
        effect: u32,
        source: Option<crate::entity::EntityRef>,
    },
    /// `onEffectUpdated(forced)`, with the applying entity.
    Updated {
        effect: u32,
        forced: bool,
        source: Option<crate::entity::EntityRef>,
    },
    /// `onEffectStarted` with the amplifier of the instance given.
    Started { effect: u32, amplifier: i32 },
    /// `onEffectsRemoved`.
    Removed(MobEffectInstance),
}

/// An add or remove Paper defers while the effects tick.
#[derive(Debug, Clone, PartialEq)]
enum Deferred {
    Add {
        instance: MobEffectInstance,
        source: Option<crate::entity::EntityRef>,
    },
    Remove(u32),
}

/// `LivingEntity.activeEffects` by `minecraft:mob_effect` registry id, with Paper's deferred
/// adds and removes made while effects tick.
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent states: ticking, dirty and the two pending data indices"
)]
pub struct Effects {
    /// The active effects (look-ups; [`Effects::iter`] gives the insertion order).
    pub active: BTreeMap<u32, MobEffectInstance>,
    /// Insertion order of [`Self::active`].
    order: Vec<u32>,
    notices: Vec<Notice>,
    deferred: Vec<Deferred>,
    /// `isTickingEffects` (Paper).
    ticking: bool,
    /// `effectsDirty`.
    dirty: bool,
    /// The entity's tick count as the effects see it (infinite effects' intervals).
    tick_count: i32,
    wires: VecDeque<EffectWire>,
    data: EffectsData,
    particles_due: bool,
    ambient_due: bool,
}

impl Effects {
    /// `addEffect`: adds or updates by vanilla's rules; `true` when anything changed. While
    /// the effects tick, Paper defers the add (and answers `true`). The side effects wait for
    /// [`apply_pending`]; [`add_effect`] runs them at once.
    pub fn add(&mut self, instance: MobEffectInstance) -> bool {
        self.add_with_source(instance, None)
    }

    /// `addEffect(effect, source)`: as [`Effects::add`] (the single-argument form), with
    /// the applying entity carried to the added/updated notice.
    pub fn add_with_source(
        &mut self,
        instance: MobEffectInstance,
        source: Option<crate::entity::EntityRef>,
    ) -> bool {
        if self.ticking {
            self.deferred.push(Deferred::Add { instance, source });
            return true;
        }
        let effect = instance.effect;
        let amplifier = instance.amplifier;
        let changed = match self.active.get_mut(&effect) {
            None => {
                self.active.insert(effect, instance);
                self.order.retain(|&id| id != effect);
                self.order.push(effect);
                self.notices.push(Notice::Added { effect, source });
                true
            }
            Some(old) => {
                let changed = old.update(&instance);
                if changed {
                    self.notices.push(Notice::Updated {
                        effect,
                        forced: true,
                        source,
                    });
                }
                changed
            }
        };
        self.notices.push(Notice::Started { effect, amplifier });
        changed
    }

    /// `removeEffect`: the removed instance (`None` while the effects tick: Paper defers it).
    /// The side effects wait for [`apply_pending`]; [`remove_effect`] runs them at once.
    pub fn remove(&mut self, effect: u32) -> Option<MobEffectInstance> {
        if self.ticking {
            self.deferred.push(Deferred::Remove(effect));
            return None;
        }
        let removed = self.active.remove(&effect)?;
        self.order.retain(|&id| id != effect);
        self.notices.push(Notice::Removed(removed.clone()));
        Some(removed)
    }

    /// `removeAllEffects`: `true` when there was anything to remove.
    pub fn remove_all(&mut self) -> bool {
        let ids = self.ordered_ids();
        if ids.is_empty() {
            return false;
        }
        for effect in ids {
            self.remove(effect);
        }
        true
    }

    /// `hasEffect`.
    pub fn has(&self, effect: u32) -> bool {
        self.active.contains_key(&effect)
    }

    /// `getEffect`.
    pub fn get(&self, effect: u32) -> Option<&MobEffectInstance> {
        self.active.get(&effect)
    }

    /// The amplifier of `effect`, if active.
    pub fn amplifier(&self, effect: u32) -> Option<i32> {
        self.get(effect).map(|instance| instance.amplifier)
    }

    /// Whether no effect is active.
    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    /// Whether the effects are ticking now (Paper defers adds and removes).
    pub const fn is_ticking(&self) -> bool {
        self.ticking
    }

    /// The active effect ids in insertion order (ids put into [`Self::active`] directly come
    /// last, by id).
    pub fn ordered_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .order
            .iter()
            .copied()
            .filter(|id| self.active.contains_key(id))
            .collect();
        for &id in self.active.keys() {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    /// The active effects in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = &MobEffectInstance> {
        self.ordered_ids()
            .into_iter()
            .filter_map(|id| self.active.get(&id))
    }

    /// The snapshot of the oldest `EffectUpdated` of `effect` not taken yet; without one (an
    /// event pushed by someone else), the effect as it is now, without the blend bit.
    pub fn take_wire(&mut self, effect: u32) -> Option<EffectWire> {
        if let Some(index) = self.wires.iter().position(|wire| wire.effect == effect) {
            return self.wires.remove(index);
        }
        self.get(effect)
            .map(|instance| EffectWire::of(instance, false))
    }

    /// The updates the join and the respawn send for every active effect, in order, without
    /// the blend bit (`PlayerList` sends `update_mob_effect … false` for each).
    pub fn resend_wires(&self) -> Vec<EffectWire> {
        self.iter()
            .map(|instance| EffectWire::of(instance, false))
            .collect()
    }

    /// The synched values as of the last [`Self::take_data_changes`].
    pub const fn data(&self) -> &EffectsData {
        &self.data
    }

    /// The effects of `nbt` loaded onto the entity that holds these: the new values are
    /// compared with the ones it holds already, not with a fresh entity's.
    pub(crate) fn reloaded(&self, nbt: &Compound) -> Self {
        let mut effects = Self::from_nbt(nbt);
        effects.data = self.data.clone();
        // `effectsDirty` survives a load: a change not synced yet still is.
        effects.dirty |= self.dirty;
        effects
    }

    /// `updateDataBeforeSync`: when the effects changed since the last call, the synched
    /// particles, ambience, invisibility and glowing are recomputed (`updateDirtyEffects`,
    /// right before the tracker pass, so an instant effect added and removed between two
    /// passes still shows its colour for one pass); then the synched values set since the
    /// last call (the tracker sends them as entity data).
    pub fn take_data_changes(&mut self) -> EffectsDataChanges {
        if std::mem::take(&mut self.dirty) {
            self.update_synced();
        }
        EffectsDataChanges {
            particles: std::mem::take(&mut self.particles_due).then(|| self.data.particles.clone()),
            ambient: std::mem::take(&mut self.ambient_due).then_some(self.data.ambient),
        }
    }

    /// Reads `active_effects` (unknown effect ids are dropped, as vanilla's codec does; an
    /// effect only the other version has is unknown to the running one).
    pub fn from_nbt(nbt: &Compound) -> Self {
        let mut effects = Self::default();
        for entry in nbt.list(KEY).unwrap_or(&[]) {
            let Tag::Compound(entry) = entry else {
                continue;
            };
            let Some(effect) = entry.string("id").and_then(|name| {
                plank_data::registry::id_in_version("minecraft:mob_effect", name)
                    .and_then(|id| u16::try_from(id).ok())
            }) else {
                continue;
            };
            let effect = u32::from(effect);
            if effects.active.contains_key(&effect) {
                continue;
            }
            effects
                .active
                .insert(effect, MobEffectInstance::read_details(effect, entry));
            effects.order.push(effect);
        }
        // `readAdditionalSaveData` marks the effects dirty: the first tick syncs them.
        effects.dirty = !effects.active.is_empty();
        effects
    }

    /// Writes `active_effects` in effect order (left out when there is none).
    pub fn write_nbt(&self, out: &mut Compound) {
        if self.active.is_empty() {
            return;
        }
        let list = self
            .iter()
            .map(|instance| {
                let mut entry = Compound::new();
                entry.insert("id", effect_name(instance.effect));
                instance.write_details(&mut entry);
                Tag::Compound(entry)
            })
            .collect();
        out.insert(KEY, Tag::List(list));
    }

    fn push_wire(&mut self, effect: u32, blend: bool) {
        if let Some(instance) = self.active.get(&effect) {
            if self.wires.len() >= MAX_WIRES {
                self.wires.pop_front();
            }
            self.wires.push_back(EffectWire::of(instance, blend));
        }
    }

    /// `updateInvisibilityStatus` and `updateGlowingStatus` after a change.
    fn update_synced(&mut self) {
        let glowing = self.has(effect_id(behaviour::names_of::GLOWING));
        if self.active.is_empty() {
            // `removeEffectParticles`: the ambience stays as it was.
            self.set_particles(Vec::new());
            self.data.invisible = false;
        } else {
            self.data.invisible = self.has(effect_id(behaviour::names_of::INVISIBILITY));
            // Hidden-particle effects are left out of the list; the ambience ignores them too.
            let particles = self
                .iter()
                .filter(|instance| instance.visible)
                .map(EffectParticle::of)
                .collect();
            self.set_particles(particles);
            // `areAllEffectsAmbient`: an effect counts only when it is visible and not
            // ambient, so an invisible non-ambient effect leaves the flag true.
            let ambient = self
                .iter()
                .all(|instance| instance.ambient || !instance.visible);
            if ambient != self.data.ambient {
                self.data.ambient = ambient;
                self.ambient_due = true;
            }
        }
        self.data.glowing = glowing;
    }

    fn set_particles(&mut self, particles: Vec<EffectParticle>) {
        let coloured = particles
            .iter()
            .any(|particle| matches!(particle, EffectParticle::Colored(_)));
        if coloured || particles != self.data.particles {
            self.data.particles = particles;
            self.particles_due = true;
        }
    }
}

/// `LivingEntity.canBeAffected` with the class overrides, the one rule every way of adding an
/// effect asks. The class rules come first, as each override asks `super` last: a spider and a
/// cave spider refuse poison, the wither skeleton and the wither refuse wither, the parched
/// refuses weakness and the nautilus family refuses poison (Paper's options
/// `spidersImmuneToPoisonEffect` and `immuneToWitherEffect` keep their default, `true`). Then
/// the first entity-type tag the mob is in decides alone: `immune_to_infested` refuses only
/// infested, `immune_to_oozing` only oozing and `ignores_poison_and_regen` poison and
/// regeneration; a mob in the first of them is not asked about poison.
pub fn can_be_affected(entity_type: &str, effect: u32) -> bool {
    // 26.4: `LivingEntity.canBeAffected` is final and reads one tag per effect.
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        return behaviour::can_be_affected(entity_type, effect);
    }
    let name = effect_name(effect);
    if !crate::entity::mob::kinds::spider::can_be_affected(entity_type, effect)
        || !crate::entity::mob::kinds::skeleton::can_be_affected(entity_type, name)
        || (entity_type == "minecraft:wither" && name == behaviour::names_of::WITHER)
        || (matches!(
            entity_type,
            "minecraft:nautilus" | "minecraft:zombie_nautilus"
        ) && name == behaviour::names_of::POISON)
    {
        return false;
    }
    let Some(entity) = plank_data::entities::entity_type_id(entity_type).map(u32::from) else {
        return true;
    };
    let tagged = |tag: &str| {
        plank_data::tags::registry_tag("minecraft:entity_type", tag)
            .is_some_and(|tag| tag.contains(entity))
    };
    if tagged("minecraft:immune_to_infested") {
        return name != behaviour::names_of::INFESTED;
    }
    if tagged("minecraft:immune_to_oozing") {
        return name != behaviour::names_of::OOZING;
    }
    if tagged("minecraft:ignores_poison_and_regen") {
        return name != behaviour::names_of::REGENERATION && name != behaviour::names_of::POISON;
    }
    true
}

/// Whether `addEffect` takes `effect`. The wither and the ender dragon need a rule of
/// their own: `WitherBoss` and `EnderDragon` override `addEffect` to refuse everything
/// (Paper lets a plugin through; Plank has none), while their `canBeAffected` refuse only
/// some effects, and the other mobs ask [`can_be_affected`].
fn accepts_add(entity_type: &str, effect: u32) -> bool {
    crate::entity::mob::kinds::wither::accepts_add_effect(entity_type)
        && entity_type != "minecraft:ender_dragon"
        && can_be_affected(entity_type, effect)
}

/// `addEffect` with its side effects. `false` when the entity refuses the effect (nothing is
/// changed) or when it already has it and the new one changes nothing. While the effects tick
/// Paper answers `true` and decides when the add is replayed.
pub fn add_effect(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    instance: MobEffectInstance,
) -> bool {
    add_effect_with_source(state, ctx, instance, None)
}

/// `addEffect(effect, source)`: as [`add_effect`] (the single-argument form, whose
/// source is `None`), with the applying entity carried to the added/updated event.
pub fn add_effect_with_source(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    instance: MobEffectInstance,
    source: Option<crate::entity::EntityRef>,
) -> bool {
    if !state.effects.ticking && !accepts_add(ctx.entity_type(), instance.effect) {
        return false;
    }
    let changed = state.effects.add_with_source(instance, source);
    apply_pending(state, ctx);
    changed
}

/// `removeEffect` with its side effects: `true` when the effect was there (or the removal
/// was deferred while the effects tick).
pub fn remove_effect(state: &mut LivingState, ctx: &mut dyn LivingCtx, effect: u32) -> bool {
    let ticking = state.effects.ticking;
    let removed = state.effects.remove(effect).is_some();
    apply_pending(state, ctx);
    removed || ticking
}

/// `removeAllEffects` with its side effects (one `EffectRemoved` per effect, in order).
pub fn remove_all_effects(state: &mut LivingState, ctx: &mut dyn LivingCtx) -> bool {
    let removed = state.effects.remove_all();
    apply_pending(state, ctx);
    removed
}

/// Carries out the side effects the map-only operations recorded, in order.
pub fn apply_pending(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    loop {
        let notices = std::mem::take(&mut state.effects.notices);
        if notices.is_empty() {
            return;
        }
        for notice in notices {
            match notice {
                Notice::Added { effect, source } => on_effect_added(state, ctx, effect, source),
                Notice::Updated {
                    effect,
                    forced,
                    source,
                } => on_effect_updated(state, ctx, effect, forced, source),
                Notice::Started { effect, amplifier } => {
                    behaviour::on_effect_started(state, effect, amplifier);
                }
                Notice::Removed(instance) => on_effect_removed(state, ctx, &instance),
            }
        }
    }
}

/// `onEffectAdded`: dirty, the modifiers, the first update (with the blend bit), the sound.
fn on_effect_added(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    effect: u32,
    source: Option<crate::entity::EntityRef>,
) {
    let Some(amplifier) = state.effects.amplifier(effect) else {
        return;
    };
    state.effects.dirty = true;
    behaviour::add_attribute_modifiers(&mut state.attributes, effect, amplifier);
    refresh_dirty_attributes(state, ctx);
    state.effects.push_wire(effect, true);
    ctx.events()
        .push(LivingEvent::EffectUpdated { effect, source });
    behaviour::sound_on_added(ctx, effect);
}

/// `onEffectUpdated(forced)`: dirty, the modifiers again when forced, an update without the
/// blend bit.
fn on_effect_updated(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    effect: u32,
    forced: bool,
    source: Option<crate::entity::EntityRef>,
) {
    let Some(amplifier) = state.effects.amplifier(effect) else {
        return;
    };
    state.effects.dirty = true;
    if forced {
        behaviour::remove_attribute_modifiers(&mut state.attributes, effect);
        behaviour::add_attribute_modifiers(&mut state.attributes, effect, amplifier);
        refresh_dirty_attributes(state, ctx);
    }
    state.effects.push_wire(effect, false);
    ctx.events()
        .push(LivingEvent::EffectUpdated { effect, source });
}

/// `onEffectsRemoved` for one instance: dirty, the modifiers removed (a lower maximum clamps
/// health or absorption), the removal.
fn on_effect_removed(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    instance: &MobEffectInstance,
) {
    state.effects.dirty = true;
    behaviour::remove_attribute_modifiers(&mut state.attributes, instance.effect);
    refresh_dirty_attributes(state, ctx);
    ctx.events().push(LivingEvent::EffectRemoved {
        effect: instance.effect,
    });
}

/// `refreshDirtyAttributes` (`onAttributeUpdated`): health above a lowered maximum health is
/// set to it (a health change), absorption above a lowered maximum absorption too, and a
/// scale change refreshes the dimensions at once.
pub fn refresh_dirty_attributes(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    for name in state.attributes.take_changed() {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla's (float) getValue"
        )]
        let value = state.attributes.value(&name) as f32;
        if name == names::MAX_HEALTH && state.health > value {
            state.health = value;
            ctx.events().push(LivingEvent::HealthChanged);
        } else if name == names::MAX_ABSORPTION && state.absorption > value {
            state.absorption = value.max(0.0);
        } else if name == names::SCALE {
            ctx.on_scale_changed(value);
        }
    }
}

/// `MobEffectInstance.tickServer`: `(keep, downgraded)`. With `applied` the effect's own
/// tick already ran.
fn tick_server(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    instance: &mut MobEffectInstance,
    tick_count: i32,
    applied: bool,
) -> (bool, bool) {
    if !instance.has_remaining_duration() {
        return (false, false);
    }
    if !applied && applies_now(instance, tick_count) && !behaviour::apply_tick(state, ctx, instance)
    {
        return (false, false);
    }
    instance.tick_down();
    let downgraded = instance.downgrade_to_hidden();
    (instance.has_remaining_duration(), downgraded)
}

/// `shouldApplyEffectTickThisTick` of an instance on an entity of age `tick_count`.
fn applies_now(instance: &MobEffectInstance, tick_count: i32) -> bool {
    let duration = if instance.is_infinite() {
        tick_count
    } else {
        instance.duration
    };
    behaviour::should_apply_tick(instance.effect, duration, instance.amplifier)
}

/// `LivingEntity.tickEffects`: every effect's `tick_server` in insertion order, the
/// expiries, the downgrades and the 600-tick refresh, Paper's deferred adds and removes. The
/// synched values follow at the tracker pass ([`Effects::take_data_changes`]).
pub fn tick_effects(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    let (effects, tick_count) = begin_ticking(state, ctx);
    for effect in effects {
        tick_one(state, ctx, effect, tick_count, false);
    }
    finish_ticking(state, ctx);
}

/// The start of [`tick_effects`]: the effects to tick, in order, and the entity's age. Adds
/// and removes are deferred until [`finish_ticking`].
pub(crate) fn begin_ticking(state: &mut LivingState, ctx: &mut dyn LivingCtx) -> (Vec<u32>, i32) {
    apply_pending(state, ctx);
    state.effects.tick_count = state.effects.tick_count.wrapping_add(1);
    state.effects.ticking = true;
    (state.effects.ordered_ids(), state.effects.tick_count)
}

/// The harm the turn of `effect` is about to do, as its damage type and amount. A caller
/// whose entity takes more than the living hurt deals it itself, then ends the turn with
/// [`tick_one`] as `applied`.
pub(crate) fn harm_of_turn(
    state: &LivingState,
    ctx: &dyn LivingCtx,
    effect: u32,
    tick_count: i32,
) -> Option<(&'static str, f32)> {
    let instance = state.effects.active.get(&effect)?;
    (instance.has_remaining_duration() && applies_now(instance, tick_count))
        .then(|| behaviour::tick_harm(state, ctx, instance))
        .flatten()
}

/// The turn of one effect in [`tick_effects`].
pub(crate) fn tick_one(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    effect: u32,
    tick_count: i32,
    applied: bool,
) {
    let Some(mut instance) = state.effects.active.get(&effect).cloned() else {
        return;
    };
    let (keep, downgraded) = tick_server(state, ctx, &mut instance, tick_count, applied);
    let duration = instance.duration;
    if keep || downgraded {
        state.effects.active.insert(effect, instance.clone());
    }
    if downgraded {
        on_effect_updated(state, ctx, effect, true, None);
    }
    if !keep {
        state.effects.active.remove(&effect);
        state.effects.order.retain(|&id| id != effect);
        on_effect_removed(state, ctx, &instance);
    } else if duration > 0 && duration % REFRESH_INTERVAL == 0 {
        on_effect_updated(state, ctx, effect, false, None);
    }
}

/// The end of [`tick_effects`]: the adds and removes deferred while the effects ticked.
pub(crate) fn finish_ticking(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    state.effects.ticking = false;
    for deferred in std::mem::take(&mut state.effects.deferred) {
        match deferred {
            Deferred::Add { instance, source } => {
                // Paper replays the add through `addEffect`, which asks the entity again.
                if accepts_add(ctx.entity_type(), instance.effect) {
                    state.effects.add_with_source(instance, source);
                }
            }
            Deferred::Remove(effect) => {
                state.effects.remove(effect);
            }
        }
        apply_pending(state, ctx);
    }
}

/// `MobEffect.onMobHurt` of every effect (the damage pipeline calls it after a hurt; infested
/// is M11's, so nothing happens in M10).
pub fn on_hurt(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    amount: f32,
) {
    for instance in state.effects.iter().cloned().collect::<Vec<_>>() {
        behaviour::on_mob_hurt(state, ctx, &instance, source, amount);
    }
}

/// The dead body is removed (20 ticks after the death, or at an immediate respawn; D31):
/// every effect's `onMobRemoved` (weaving's cobwebs with level event 3018, wind charged's
/// burst), then every effect removed with its `EffectRemoved` (S14: `remove_mob_effect
/// weaving` before `remove_entities`).
pub fn on_body_removed(state: &mut LivingState, ctx: &mut dyn LivingCtx, body: Body) {
    for instance in state.effects.iter().cloned().collect::<Vec<_>>() {
        behaviour::on_mob_removed(ctx, &instance, body);
    }
    remove_all_effects(state, ctx);
}
