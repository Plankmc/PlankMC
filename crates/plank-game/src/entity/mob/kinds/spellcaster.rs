//! `SpellcasterIllager` (M11c1 IS): the spellcasting base of the evoker and the illusioner.
//!
//! **State** ([`SpellData`]): `SpellTicks` (saved; the casting time left, counted down in
//! `customServerAiStep`) and the current spell (the synched `DATA_SPELL_CASTING_ID` byte, not
//! saved). On the server a spellcaster is casting while its spell ticks are above 0.
//!
//! **Casting goal** (`SpellcasterCastingSpellGoal`, flags move and look): starts while the
//! spell ticks are above 0, stops the navigation, ends the spell (`NONE`) when it stops, and
//! looks at the target each tick (the evoker's also at its wololo sheep without a target).
//!
//! **Use-spell goals** (`SpellcasterUseSpellGoal`): `canUse` needs a live target, no spell
//! being cast and the mob's tick count at or past the next attack tick. `start` sets the
//! warmup (`adjustedTickDelay`, so the goals' half rate halves it), the spell ticks, the next
//! attack tick (tick count plus the interval), plays the prepare sound and the spell id.
//! Each tick counts the warmup down and when it reaches 0 Paper's `entity.spell_cast` hook may
//! cancel the spell (nothing is cast and no sound plays), else the spell is performed and the
//! cast sound plays. Evoker spells ([`super::evoker`]): fangs (40, 100), vexes (100, 340),
//! wololo (60, 140, warmup 40). Illusioner spells ([`super::illusioner`]): mirror (20, 340)
//! and blindness (20, 180). Nothing here draws unless a spell does.
//!
//! Known differences: the spell's particles are client-side; Paper's effect-cause events of
//! the illusioner's spells are not modelled.

use super::super::MobCtx;
use super::super::species::Species;
use crate::entity::EntityRef;
use crate::entity::ai::goal::{Flags, LOOK, MOVE, adjusted_tick_delay};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::hooks::{Spell, SpellCast};
use plank_nbt::Compound;

/// `SpellcasterIllager.IllagerSpell`, in declaration order (the synched byte is its id).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IllagerSpell {
    /// `NONE`.
    #[default]
    None,
    /// `SUMMON_VEX`.
    SummonVex,
    /// `FANGS`.
    Fangs,
    /// `WOLOLO`.
    Wololo,
    /// `DISAPPEAR`.
    Disappear,
    /// `BLINDNESS`.
    Blindness,
}

impl IllagerSpell {
    /// The spell's id (the synched byte).
    pub const fn id(self) -> u8 {
        match self {
            Self::None => 0,
            Self::SummonVex => 1,
            Self::Fangs => 2,
            Self::Wololo => 3,
            Self::Disappear => 4,
            Self::Blindness => 5,
        }
    }

    /// Paper's `Spellcaster.Spell`.
    pub const fn hook(self) -> Spell {
        match self {
            Self::None => Spell::None,
            Self::SummonVex => Spell::SummonVex,
            Self::Fangs => Spell::Fangs,
            Self::Wololo => Spell::Wololo,
            Self::Disappear => Spell::Disappear,
            Self::Blindness => Spell::Blindness,
        }
    }
}

/// `SpellcasterIllager`'s fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpellData {
    /// `spellCastingTickCount` (`SpellTicks`).
    pub ticks: i32,
    /// `currentSpell` (not saved).
    pub current: IllagerSpell,
}

impl SpellData {
    /// `readAdditionalSaveData`.
    pub fn load(&mut self, nbt: &Compound) {
        self.ticks = nbt.int("SpellTicks").unwrap_or(0);
    }

    /// `addAdditionalSaveData`.
    pub fn save(&self, out: &mut Compound) {
        out.insert("SpellTicks", self.ticks);
    }
}

/// The NBT keys the base owns.
pub const KEYS: &[&str] = &["SpellTicks"];

/// The spell fields of a spellcaster.
pub const fn spell_data(species: &Species) -> Option<&SpellData> {
    match species {
        Species::Evoker(data) => Some(&data.spell),
        Species::Illusioner(data) => Some(&data.spell),
        _ => None,
    }
}

/// The spell fields of a spellcaster, mutable.
pub const fn spell_data_mut(species: &mut Species) -> Option<&mut SpellData> {
    match species {
        Species::Evoker(data) => Some(&mut data.spell),
        Species::Illusioner(data) => Some(&mut data.spell),
        _ => None,
    }
}

/// `xpReward` of the spellcasters (an evoker 10, an illusioner 5).
pub const fn xp_reward(species: &Species) -> Option<i32> {
    match species {
        Species::Evoker(_) => Some(10),
        Species::Illusioner(_) => Some(5),
        Species::Vex(_) => Some(3),
        _ => None,
    }
}

/// `isCastingSpell` on the server: the spell ticks are above 0.
pub fn is_casting(cx: &MobCtx<'_>) -> bool {
    spell_data(&cx.mob().species).is_some_and(|spell| spell.ticks > 0)
}

/// Writes the synched `DATA_SPELL_CASTING_ID` byte (0 stays unset).
pub fn sync_spell(type_id: i32, spell: &SpellData, data: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_SPELL_CASTING_ID") else {
        return;
    };
    match spell.current.id() {
        0 => data.reset(slot),
        id => data.set(slot, DataValue::Byte(id)),
    }
}

/// `setIsCastingSpell(spell)`: the current spell and its synched byte.
pub fn set_casting(cx: &mut MobCtx<'_>, spell: IllagerSpell) {
    let type_id = cx.type_id();
    let current = match spell_data_mut(&mut cx.mob_mut().species) {
        Some(data) => {
            data.current = spell;
            *data
        }
        None => return,
    };
    sync_spell(type_id, &current, &mut cx.base_mut().data);
}

/// `SpellcasterIllager.customServerAiStep`: the spell ticks count down.
pub fn count_down(cx: &mut MobCtx<'_>) {
    if let Some(data) = spell_data_mut(&mut cx.mob_mut().species)
        && data.ticks > 0
    {
        data.ticks -= 1;
    }
}

/// The state every use-spell goal keeps (`attackWarmupDelay`, `nextAttackTickCount`, and the
/// blindness goal's `lastTargetId`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UseSpell {
    /// `attackWarmupDelay`.
    pub warmup: i32,
    /// `nextAttackTickCount`.
    pub next_attack: i32,
    /// `lastTargetId` (the blindness goal's).
    pub last_target: i32,
}

impl UseSpell {
    /// A goal that has not run.
    pub const NEW: Self = Self {
        warmup: 0,
        next_attack: 0,
        last_target: 0,
    };
}

/// `SpellcasterCastingSpellGoal`, the evoker's and the illusioner's spell goals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpellcasterGoal {
    /// `SpellcasterCastingSpellGoal` (the evoker's subclass also looks at its wololo sheep).
    CastingSpell,
    /// `EvokerAttackSpellGoal`.
    EvokerAttackSpell(UseSpell),
    /// `EvokerSummonSpellGoal`.
    EvokerSummonSpell(UseSpell),
    /// `EvokerWololoSpellGoal`.
    EvokerWololoSpell(UseSpell),
    /// `IllusionerMirrorSpellGoal`.
    IllusionerMirrorSpell(UseSpell),
    /// `IllusionerBlindnessSpellGoal`.
    IllusionerBlindnessSpell(UseSpell),
}

/// What a use-spell goal fixes (its spell, times and sounds).
struct SpellParams {
    spell: IllagerSpell,
    warmup: i32,
    casting: i32,
    interval: i32,
    prepare: Option<&'static str>,
}

impl SpellcasterGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::CastingSpell,
        Self::EvokerAttackSpell(UseSpell::NEW),
        Self::EvokerSummonSpell(UseSpell::NEW),
        Self::EvokerWololoSpell(UseSpell::NEW),
        Self::IllusionerMirrorSpell(UseSpell::NEW),
        Self::IllusionerBlindnessSpell(UseSpell::NEW),
    ];

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::CastingSpell => MOVE | LOOK,
            _ => 0,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::CastingSpell => "SpellcasterCastingSpellGoal",
            Self::EvokerAttackSpell(_) => "EvokerAttackSpellGoal",
            Self::EvokerSummonSpell(_) => "EvokerSummonSpellGoal",
            Self::EvokerWololoSpell(_) => "EvokerWololoSpellGoal",
            Self::IllusionerMirrorSpell(_) => "IllusionerMirrorSpellGoal",
            Self::IllusionerBlindnessSpell(_) => "IllusionerBlindnessSpellGoal",
        }
    }

    fn state(&mut self) -> Option<&mut UseSpell> {
        match self {
            Self::CastingSpell => None,
            Self::EvokerAttackSpell(state)
            | Self::EvokerSummonSpell(state)
            | Self::EvokerWololoSpell(state)
            | Self::IllusionerMirrorSpell(state)
            | Self::IllusionerBlindnessSpell(state) => Some(state),
        }
    }

    fn params(&self) -> Option<SpellParams> {
        Some(match self {
            Self::CastingSpell => return None,
            Self::EvokerAttackSpell(_) => SpellParams {
                spell: IllagerSpell::Fangs,
                warmup: 20,
                casting: 40,
                interval: 100,
                prepare: Some("minecraft:entity.evoker.prepare_attack"),
            },
            Self::EvokerSummonSpell(_) => SpellParams {
                spell: IllagerSpell::SummonVex,
                warmup: 20,
                casting: 100,
                interval: 340,
                prepare: Some("minecraft:entity.evoker.prepare_summon"),
            },
            Self::EvokerWololoSpell(_) => SpellParams {
                spell: IllagerSpell::Wololo,
                warmup: 40,
                casting: 60,
                interval: 140,
                prepare: Some("minecraft:entity.evoker.prepare_wololo"),
            },
            Self::IllusionerMirrorSpell(_) => SpellParams {
                spell: IllagerSpell::Disappear,
                warmup: 20,
                casting: 20,
                interval: 340,
                prepare: Some("minecraft:entity.illusioner.prepare_mirror"),
            },
            Self::IllusionerBlindnessSpell(_) => SpellParams {
                spell: IllagerSpell::Blindness,
                warmup: 20,
                casting: 20,
                interval: 180,
                prepare: Some("minecraft:entity.illusioner.prepare_blindness"),
            },
        })
    }

    /// `SpellcasterUseSpellGoal.canUse`: a live target, no spell being cast, the next attack
    /// tick reached.
    fn base_can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(target) = cx.mob.target() else {
            return false;
        };
        if !cx.mob.living(target).is_some_and(|facts| facts.alive) {
            return false;
        }
        if is_casting(cx.mob) {
            return false;
        }
        let tick_count = cx.mob.base().tick_count;
        self.state()
            .is_some_and(|state| tick_count >= state.next_attack)
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::CastingSpell => is_casting(cx.mob),
            Self::EvokerAttackSpell(_) | Self::IllusionerMirrorSpell(_) => {
                let base = self.base_can_use(cx);
                // The mirror spell also needs no invisibility.
                if matches!(self, Self::IllusionerMirrorSpell(_)) {
                    return base
                        && !cx
                            .mob
                            .mob()
                            .living
                            .effects
                            .has(crate::living::effects::effect_id("minecraft:invisibility"));
                }
                base
            }
            Self::EvokerSummonSpell(_) => self.base_can_use(cx) && super::evoker::summon_wanted(cx),
            Self::EvokerWololoSpell(state) => {
                // `canUse` is the goal's own: no target, no spell, the next attack tick
                // reached, `mob_griefing`, then a random blue sheep nearby.
                let next = state.next_attack;
                if cx.mob.target().is_some()
                    || is_casting(cx.mob)
                    || cx.mob.base().tick_count < next
                    || !cx.mob.rules().mob_griefing
                {
                    return false;
                }
                super::evoker::pick_wololo_target(cx)
            }
            Self::IllusionerBlindnessSpell(state) => {
                let last = state.last_target;
                if !self.base_can_use(cx) {
                    return false;
                }
                let Some(EntityRef::Stored(id) | EntityRef::Player(id)) = cx.mob.target() else {
                    return false;
                };
                if id == last {
                    return false;
                }
                cx.mob.difficulty().is_harder_than(2.0)
            }
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::CastingSpell => is_casting(cx.mob),
            Self::EvokerWololoSpell(state) => {
                super::evoker::wololo_target(cx.mob).is_some() && state.warmup > 0
            }
            _ => {
                let Some(target) = cx.mob.target() else {
                    return false;
                };
                let alive = cx.mob.living(target).is_some_and(|facts| facts.alive);
                alive && self.state().is_some_and(|state| state.warmup > 0)
            }
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(params) = self.params() else {
            // The casting goal: the navigation stops.
            cx.nav.stop();
            return;
        };
        let tick_count = cx.mob.base().tick_count;
        let every_tick = self.requires_update_every_tick();
        let target_id = cx.mob.target().map(|target| match target {
            EntityRef::Stored(id) | EntityRef::Player(id) => id,
        });
        if let Some(state) = self.state() {
            state.warmup = adjusted_tick_delay(every_tick, params.warmup);
            state.next_attack = tick_count + params.interval;
        }
        if let Some(spell) = spell_data_mut(&mut cx.mob.mob_mut().species) {
            spell.ticks = params.casting;
        }
        if let Some(sound) = params.prepare.and_then(super::super::sounds::sound_id) {
            cx.mob.sound(sound, 1.0, 1.0);
        }
        set_casting(cx.mob, params.spell);
        // The blindness goal remembers the target it just blinded.
        if let (Self::IllusionerBlindnessSpell(state), Some(id)) = (&mut *self, target_id) {
            state.last_target = id;
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::CastingSpell => set_casting(cx.mob, IllagerSpell::None),
            Self::EvokerWololoSpell(_) => super::evoker::set_wololo_target(cx.mob, None),
            _ => {}
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if matches!(self, Self::CastingSpell) {
            // `EvokerCastingSpellGoal` also looks at its wololo sheep without a target.
            let look = cx
                .mob
                .target()
                .or_else(|| super::evoker::wololo_target(cx.mob));
            if let Some(entity) = look {
                cx.look.set_look_at_entity(
                    cx.mob,
                    entity,
                    super::DEFAULT_MAX_HEAD_YAW,
                    crate::entity::ai::control::DEFAULT_MAX_HEAD_X_ROT,
                );
            }
            return;
        }
        let Some(params) = self.params() else {
            return;
        };
        let Some(state) = self.state() else {
            return;
        };
        state.warmup -= 1;
        if state.warmup != 0 {
            return;
        }
        let event = SpellCast {
            entity: cx.mob.id,
            spell: params.spell.hook(),
        };
        let hooks = cx.mob.hooks();
        let scope = cx.mob.world.context_ref().hook_scope();
        if hooks
            .ask(|hooks| hooks.spell_cast(scope, &event))
            .is_cancelled()
        {
            return;
        }
        match self {
            Self::EvokerAttackSpell(_) => super::evoker::cast_fangs(cx),
            Self::EvokerSummonSpell(_) => super::evoker::cast_summon(cx),
            Self::EvokerWololoSpell(_) => super::evoker::cast_wololo(cx),
            Self::IllusionerMirrorSpell(_) => super::illusioner::cast_mirror(cx),
            Self::IllusionerBlindnessSpell(_) => super::illusioner::cast_blindness(cx),
            Self::CastingSpell => {}
        }
        let sound = match self {
            Self::IllusionerMirrorSpell(_) | Self::IllusionerBlindnessSpell(_) => {
                "minecraft:entity.illusioner.cast_spell"
            }
            _ => "minecraft:entity.evoker.cast_spell",
        };
        if let Some(sound) = super::super::sounds::sound_id(sound) {
            cx.mob.sound(sound, 1.0, 1.0);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// Adds the shared casting goal at `priority`.
pub fn add_casting_goal(ai: &mut MobAi, priority: i32) {
    ai.goals.add(
        priority,
        crate::entity::ai::goal::GoalKind::Spellcaster(SpellcasterGoal::CastingSpell),
    );
}

#[cfg(test)]
#[path = "is_tests.rs"]
mod tests;
