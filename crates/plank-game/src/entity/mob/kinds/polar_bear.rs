//! `minecraft:polar_bear` (M11d GT): the kind's state, codec, standing flag, anger, goals,
//! sounds and spawn rule.
//!
//! **Saved keys** ([`PolarBearData`], [`KEYS`]): the persistent anger of the shared neutral
//! mob module (`anger_end_time`, `angry_at`, the legacy `AngerTime` read only). A fresh bear's
//! anger end time is 0 (the oracle shows `anger_end_time:0L`).
//!
//! **Synched values** ([`sync_data`]): `DATA_STANDING_ID`, the stand flag of the melee
//! windup; false stays unset.
//!
//! **Spawn** (`Hooks::finalize`): a group with no ageable data becomes
//! `AgeableMobGroupData(1.0F)` (every later member of a group is a baby), then the ageable
//! part and `Mob`'s part. `check_spawn_rules` is `checkAnimalSpawnRules` except in the biomes
//! of `#minecraft:polar_bears_spawn_on_alternate_blocks`, where the floor must be in
//! `#minecraft:polar_bears_spawnable_on_alternate`.
//!
//! **Goals** ([`register_goals`]): the polar bear's melee attack with the standing windup,
//! panic, follow parent, stroll, look at player and look around, and the hurt-by (babies
//! alert and stop), attack players (only with a cub nearby), angry player, fox and universal
//! anger targets.
//!
//! **Tick** (`Hooks::pre_ai_step`, `Hooks::ai_step`, `Hooks::post_tick`): the loaded anger
//! target, the persistent anger update, the stand animation and the warning sound timer.
//!
//! Known differences: the water slowdown (0.98) and the standing box scaling are client
//! behaviour, not modelled.

use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::anger::{self, NeutralAnger};
use super::super::spawn::{AgeableGroup, Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::EntityKind;
use crate::entity::ai::goal::animal::{FollowParentGoal, PanicGoal};
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector,
};
use crate::entity::ai::goal::{Flags, GoalKind};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};

/// `PolarBear.STAND_ANIMATION_TICKS`.
pub const STAND_ANIMATION_TICKS: f32 = 6.0;

/// `PolarBear`'s fields: the persistent anger, the standing flag and the animation state.
#[derive(Debug, Clone, PartialEq)]
pub struct PolarBearData {
    /// `NeutralMob`: the persistent anger.
    pub anger: NeutralAnger,
    /// `DATA_STANDING_ID`: standing on the hind legs during the attack windup.
    pub standing: bool,
    /// `warningSoundTicks`: the 40-tick warning sound cooldown.
    pub warning_sound_ticks: i32,
    /// `clientSideStandAnimationO` (the previous stand animation).
    pub stand_animation_o: f32,
    /// `clientSideStandAnimation` (0 to 6).
    pub stand_animation: f32,
}

impl Default for PolarBearData {
    fn default() -> Self {
        Self {
            // A fresh mob's anger end time is 0, not the wolf's -1.
            anger: NeutralAnger::default(),
            standing: false,
            warning_sound_ticks: 0,
            stand_animation_o: 0.0,
            stand_animation: 0.0,
        }
    }
}

impl PolarBearData {
    /// `readAdditionalSaveData`'s species part: the persistent anger.
    pub fn load(&mut self, nbt: &Compound) {
        self.anger.load(nbt);
    }

    /// `addAdditionalSaveData`'s species part: the persistent anger.
    pub fn save(&self, out: &mut Compound) {
        self.anger.save(out);
    }
}

/// `PolarBear`'s hooks: GT overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        _pos: Vec3,
        _yaw: f32,
    ) {
        finalize(fin, group);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn crate::world::BlockWorld,
        _type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        check_spawn_rules(world, reason, pos)
    }

    fn pre_ai_step(&self, cx: &mut MobCtx<'_>) {
        anger::tick_initial(cx);
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        anger::update_persistent_anger(cx, true);
    }

    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        post_tick(cx);
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> super::super::sounds::MobSoundSet {
        sounds(mob)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = anger::KEYS;

/// The synched values the record decides: the standing flag, false unset.
pub fn sync_data(type_id: i32, data: &PolarBearData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_STANDING_ID") {
        synched.set_typed(type_id, slot, DataValue::Boolean(data.standing));
    }
}

/// `PolarBear.finalizeSpawn`: a group with no ageable data spawns babies at chance 1, then
/// the ageable and `Mob` parts.
fn finalize(fin: &mut Finalize<'_, '_>, group: &mut SpawnGroupData) {
    let ageable = group.ageable.get_or_insert_with(AgeableGroup::default);
    ageable.baby_chance = 1.0;
    fin.ageable(group);
    fin.mob_part();
}

/// `PolarBear.checkPolarBearSpawnRules`: the animal rule except in the alternate-block biomes,
/// where it needs brightness and an alternate floor.
pub fn check_spawn_rules(
    world: &dyn crate::world::BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
) -> bool {
    let biome = crate::environment::biome_zoom::biome_at(world, pos);
    let alternate = plank_data::tags::registry_tag(
        "minecraft:worldgen/biome",
        "minecraft:polar_bears_spawn_on_alternate_blocks",
    )
    .is_some_and(|tag| tag.contains(biome));
    if alternate {
        let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
        bright_enough(world, reason, pos)
            && crate::blocks::families::state::in_static_tag(
                world.state(below),
                "minecraft:polar_bears_spawnable_on_alternate",
            )
    } else {
        animal_rule(world, reason, pos)
    }
}

/// `Animal.checkAnimalSpawnRules`: a floor in `#minecraft:animals_spawnable_on` and bright
/// enough.
fn animal_rule(
    world: &dyn crate::world::BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
) -> bool {
    let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
    crate::blocks::families::state::in_static_tag(
        world.state(below),
        "minecraft:animals_spawnable_on",
    ) && bright_enough(world, reason, pos)
}

/// `Mob.isBrightEnoughToSpawn`: raw brightness above 8 (a trial spawner skips the light).
fn bright_enough(
    world: &dyn crate::world::BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
) -> bool {
    matches!(reason, crate::hooks::SpawnReason::TrialSpawner)
        || crate::world::light::raw_brightness(world, pos, 0) > 8
}

/// `setStanding(flag)`: the synched stand flag.
pub fn set_standing(cx: &mut MobCtx<'_>, standing: bool) {
    let type_id = cx.type_id();
    if let Some(entity) = cx.world.context().entities.get_mut(cx.id)
        && let EntityKind::Mob(mob) = &mut entity.kind
        && let Species::PolarBear(data) = &mut mob.species
    {
        data.standing = standing;
        sync_data(type_id, data, &mut entity.base.data);
    }
}

/// `playWarningSound`: the warning sound at most every 40 ticks.
pub fn play_warning_sound(cx: &mut MobCtx<'_>) {
    let ticks = polar_bear_data(cx).map_or(0, |data| data.warning_sound_ticks);
    if ticks > 0 {
        return;
    }
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.polar_bear.warning") {
        cx.sound(sound, 1.0, 1.0);
    }
    if let Some(data) = polar_bear_of_mut(cx) {
        data.warning_sound_ticks = 40;
    }
}

/// `PolarBear.tick`'s tail: the stand animation (0 to 6, one step per tick) and the warning
/// timer.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    if !cx.is_alive() {
        return;
    }
    let bear_is_upright = polar_bear_data(cx).is_some_and(|record| record.standing);
    let animation_step = if bear_is_upright { 1.0 } else { -1.0 };
    if let Some(data) = polar_bear_of_mut(cx) {
        // The previous value is copied before the step, so the client can ease
        // between the two; the warning timer only counts down while positive.
        data.stand_animation_o = data.stand_animation;
        data.stand_animation =
            (data.stand_animation + animation_step).clamp(0.0, STAND_ANIMATION_TICKS);
        if data.warning_sound_ticks > 0 {
            data.warning_sound_ticks -= 1;
        }
    }
}

/// `getStandingAnimationScale(partialTick)`: the lerped stand animation over 6.
pub fn standing_animation_scale(mob: &Mob, partial: f32) -> f32 {
    let Some(data) = polar_bear_data_of(mob) else {
        return 0.0;
    };
    (data.stand_animation_o + (data.stand_animation - data.stand_animation_o) * partial)
        / STAND_ANIMATION_TICKS
}

/// `registerGoals` in insertion order.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(float));
    goals.add(
        1,
        GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::PolarBear, 1.25, true)),
    );
    let mut panic = PanicGoal::new(2.0).environmental();
    panic.young_flee_from_all = true;
    goals.add(1, GoalKind::Panic(panic));
    goals.add(4, GoalKind::FollowParent(FollowParentGoal::new(1.25)));
    goals.add(5, GoalKind::RandomStroll(RandomStrollGoal::new(1.0)));
    goals.add(
        6,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 6.0)),
    );
    goals.add(
        7,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::PolarBear(PolarBearGoal::HurtBy(PolarBearHurtByTargetGoal::new())),
    );
    targets.add(
        2,
        GoalKind::PolarBear(PolarBearGoal::AttackPlayers(
            PolarBearAttackPlayersGoal::new(),
        )),
    );
    targets.add(
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Player,
            10,
            true,
            false,
            TargetSelector::AngryAt,
        )),
    );
    targets.add(
        4,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Fox,
            10,
            true,
            true,
            TargetSelector::MobNotBaby,
        )),
    );
    targets.add(
        5,
        GoalKind::ResetUniversalAnger(anger::ResetUniversalAngerGoal::new(false)),
    );
}

/// The polar bear's own goals (the shared goal library has no melee variant with the
/// standing windup, no hurt-by override and no cub-gated player attack).
#[derive(Debug, Clone, PartialEq)]
pub enum PolarBearGoal {
    /// `PolarBear.PolarBearHurtByTargetGoal`.
    HurtBy(PolarBearHurtByTargetGoal),
    /// `PolarBear.PolarBearAttackPlayersGoal`.
    AttackPlayers(PolarBearAttackPlayersGoal),
}

impl PolarBearGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::HurtBy(goal) => goal.flags(),
            Self::AttackPlayers(goal) => goal.flags(),
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::HurtBy(goal) => goal.java_name(),
            Self::AttackPlayers(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::HurtBy(goal) => goal.can_use(cx),
            Self::AttackPlayers(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::HurtBy(goal) => goal.can_continue(cx),
            Self::AttackPlayers(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::HurtBy(goal) => goal.is_interruptable(),
            Self::AttackPlayers(goal) => goal.is_interruptable(),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::HurtBy(goal) => goal.start(cx),
            Self::AttackPlayers(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::HurtBy(goal) => goal.stop(cx),
            Self::AttackPlayers(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::HurtBy(goal) => goal.tick(cx),
            Self::AttackPlayers(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::HurtBy(goal) => goal.requires_update_every_tick(),
            Self::AttackPlayers(goal) => goal.requires_update_every_tick(),
        }
    }
}

/// `PolarBear.PolarBearHurtByTargetGoal`: the hurt-by goal; a baby alerts the others and
/// stops, and only adults are alerted by another bear.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PolarBearHurtByTargetGoal {
    /// The shared hurt-by goal.
    pub inner: HurtByTargetGoal,
}

impl PolarBearHurtByTargetGoal {
    /// The goal.
    pub fn new() -> Self {
        Self {
            inner: HurtByTargetGoal::new(Vec::new()),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PolarBearHurtByTargetGoal"
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the shared start, then a baby alerts the nearby adult bears and stops.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.start(cx);
        if cx.mob.mob().is_baby() {
            alert_adult_bears(cx);
            self.inner.stop(cx);
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `alertOthers` with `alertOther` overridden: every adult polar bear of the same type in
/// the follow range box without a target gets the attacker as target.
fn alert_adult_bears(cx: &mut AiCx<'_, '_>) {
    let attacker = cx.mob.mob().mob.last_hurt_by_mob.map(|(entity, _)| entity);
    let type_id = cx.mob.type_id();
    for id in anger::same_type_nearby(cx.mob, type_id) {
        let is_adult = cx
            .mob
            .world
            .context_ref()
            .entities
            .get(id)
            .is_some_and(|entity| match &entity.kind {
                EntityKind::Mob(mob) => {
                    matches!(&mob.species, Species::PolarBear(_)) && !mob.is_baby()
                }
                _ => false,
            });
        if !is_adult {
            continue;
        }
        let has_target = cx
            .mob
            .world
            .context_ref()
            .entities
            .get(id)
            .is_some_and(|entity| match &entity.kind {
                EntityKind::Mob(mob) => mob.mob.target.is_some(),
                _ => false,
            });
        if has_target {
            continue;
        }
        let mut other = MobCtx {
            world: &mut *cx.mob.world,
            players: &mut *cx.mob.players,
            id,
        };
        other.set_target(
            attacker,
            crate::hooks::TargetReason::TargetAttackedNearbyEntity,
        );
    }
}

/// `PolarBear.PolarBearAttackPlayersGoal`: the player target only for an adult with a baby
/// polar bear within (8, 4, 8) of its box, at half the follow distance.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PolarBearAttackPlayersGoal {
    /// The shared nearest-player goal (interval 20 reduced to 10).
    pub inner: NearestAttackableTargetGoal,
}

impl PolarBearAttackPlayersGoal {
    /// The goal.
    pub fn new() -> Self {
        Self {
            inner: NearestAttackableTargetGoal::new(
                EntityClass::Player,
                20,
                true,
                true,
                TargetSelector::None,
            ),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        self.inner.flags()
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "PolarBearAttackPlayersGoal"
    }

    /// `canUse`: not a baby; the shared search at half the follow distance, then a baby
    /// polar bear must be near.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if cx.mob.mob().is_baby() {
            return false;
        }
        if !self.inner.can_use_with_follow_scale(cx, 0.5) {
            return false;
        }
        let area =
            crate::entity::ai::goal::target::inflate(cx.mob.base().bounding_box(), 8.0, 4.0, 8.0);
        let type_id = cx.mob.type_id();
        !cx.mob
            .living_in(&area, &mut |facts| {
                !facts.is_player && facts.type_id == type_id && facts.baby
            })
            .is_empty()
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `PolarBear.getAmbientSound`, `getHurtSound` and `getDeathSound`: the baby ambient
/// variant.
pub fn sounds(mob: &Mob) -> super::super::sounds::MobSoundSet {
    use super::super::sounds::sound_id;
    let baby = mob.is_baby();
    super::super::sounds::MobSoundSet {
        ambient: sound_id(if baby {
            "minecraft:entity.polar_bear.ambient_baby"
        } else {
            "minecraft:entity.polar_bear.ambient"
        }),
        hurt: sound_id("minecraft:entity.polar_bear.hurt"),
        death: sound_id("minecraft:entity.polar_bear.death"),
        step: sound_id("minecraft:entity.polar_bear.step"),
    }
}

/// The polar bear fields of the mob in `cx`.
pub fn polar_bear_data(cx: &MobCtx<'_>) -> Option<PolarBearData> {
    match &cx.mob().species {
        Species::PolarBear(data) => Some(data.clone()),
        _ => None,
    }
}

/// The polar bear fields of `mob`.
pub fn polar_bear_data_of(mob: &Mob) -> Option<&PolarBearData> {
    match &mob.species {
        Species::PolarBear(data) => Some(data),
        _ => None,
    }
}

/// The polar bear fields of the mob in `cx`, mutable.
fn polar_bear_of_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut PolarBearData> {
    match &mut cx.mob_mut().species {
        Species::PolarBear(data) => Some(data),
        _ => None,
    }
}

#[cfg(test)]
#[path = "polar_bear/tests.rs"]
mod tests;
