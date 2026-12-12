//! `minecraft:iron_golem` (M11d IG): the kind's state, codec, synched values, goals, attack,
//! anger, repair and village hooks.
//!
//! **Saved keys** ([`IronGolemData`]): `PlayerCreated` (a boolean, false by default) and the
//! persistent anger of the shared [`anger`] module (`anger_end_time` always, `angry_at` when a
//! target, the legacy `AngerTime` read).
//!
//! **Synched values** ([`sync_data`]): the flags byte of `DATA_FLAGS_ID`, bit 0 the
//! player-created flag.
//!
//! **Attack** ([`do_hurt_target`]): the golem does not use `Mob.doHurtTarget`; it rolls
//! `attackDamage / 2 + nextInt((int) attackDamage)` from the attack damage attribute, pushes
//! the victim up by the knockback resistance it does not have, applies the post-attack
//! enchantment effects and plays its attack sound.
//!
//! **Village hooks for M11e**: [`offer_flower`] (the poppy pose), [`defend_village_target`]
//! (the target a villager's attacker would draw) and the golem spawn of
//! [`crate::blocks::golem_pattern`].
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::anger::{self, NeutralAnger};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::MobAi;
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector,
};
use crate::entity::ai::goal::{Flags, GoalKind, LOOK, MOVE, TARGET, reduced_tick_delay};
use crate::entity::ai::random_pos;
use crate::entity::ai::{AiCx, LivingFacts};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// `IronGolem.IRON_INGOT_HEAL_AMOUNT`: the health one ingot repairs.
pub const IRON_INGOT_HEAL_AMOUNT: f32 = 25.0;

/// `IronGolem`'s fields: the player-created flag, the persistent anger of `NeutralMob` and the
/// two animation counters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IronGolemData {
    /// `playerCreated` (synched `DATA_FLAGS_ID` bit 0).
    pub player_created: bool,
    /// `NeutralMob`: the persistent anger (a fresh field's end time is 0).
    pub anger: NeutralAnger,
    /// `attackAnimationTick`: counts down from 10 after an attack.
    pub attack_animation_tick: i32,
    /// `offerFlowerTick`: counts down from 400 while offering a poppy.
    pub offer_flower_tick: i32,
}

impl IronGolemData {
    /// `readAdditionalSaveData`: `PlayerCreated` and the persistent anger.
    pub fn load(&mut self, nbt: &Compound) {
        self.player_created = nbt.boolean("PlayerCreated").unwrap_or(false);
        self.anger.load(nbt);
    }

    /// `addAdditionalSaveData`: `PlayerCreated`, then the persistent anger.
    pub fn save(&self, out: &mut Compound) {
        out.insert("PlayerCreated", self.player_created);
        self.anger.save(out);
    }
}

/// The crackiness level of a golem's health (`Crackiness.GOLEM`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Crackiness {
    /// No cracks (a health fraction of at least 0.75).
    #[default]
    None,
    /// The first cracks (below 0.75).
    Low,
    /// More cracks (below 0.5).
    Medium,
    /// Badly cracked (below 0.25).
    High,
}

impl Crackiness {
    /// `Crackiness.GOLEM.byFraction(fraction)`: HIGH below 0.25, MEDIUM below 0.5, LOW below
    /// 0.75, else NONE.
    pub fn by_fraction(fraction: f32) -> Self {
        if fraction < 0.25 {
            Self::High
        } else if fraction < 0.5 {
            Self::Medium
        } else if fraction < 0.75 {
            Self::Low
        } else {
            Self::None
        }
    }

    /// `IronGolem.getCrackiness()`: the level of the health over the max health.
    pub fn of(mob: &Mob) -> Self {
        let max = mob.living.max_health();
        if max <= 0.0 {
            return Self::None;
        }
        Self::by_fraction(mob.living.health / max)
    }
}

/// `IronGolem`'s hooks: IG overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        _type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        // `Mob.checkMobSpawnRules`: a spawner, or a valid spawn floor below.
        super::blaze::mob_spawn_floor(world, reason, pos)
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        ai_step(cx);
    }

    fn pre_ai_step(&self, cx: &mut MobCtx<'_>) {
        // Paper's `tickInitialPersistentAnger`: a loaded anger target becomes the target.
        anger::tick_initial(cx);
    }

    fn after_hurt(&self, cx: &mut MobCtx<'_>, _source: &DamageSource, outcome: &HurtOutcome) {
        after_hurt(cx, outcome);
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn sounds(&self, _mob: &Mob, _type_id: i32) -> super::super::sounds::MobSoundSet {
        sounds()
    }

    fn can_attack(&self, cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
        can_attack(cx, target)
    }

    fn remove_when_far_away(
        &self,
        _species: &Species,
        _named: bool,
        _tick_count: i32,
    ) -> Option<bool> {
        // `AbstractGolem.removeWhenFarAway`: never.
        Some(false)
    }
}

/// The NBT keys the kind's codec owns.
pub const KEYS: &[&str] = &["PlayerCreated", "anger_end_time", "angry_at", "AngerTime"];

/// `DATA_FLAGS_ID` bit 0: `playerCreated`.
const PLAYER_CREATED_FLAG: u8 = 1;

/// Writes a golem's synched values into `data` (defaults stay unset).
pub fn sync_data(type_id: i32, data: &IronGolemData, synched: &mut SynchedData) {
    let Some(slot) = index(type_id, "DATA_FLAGS_ID") else {
        return;
    };
    let flags = if data.player_created {
        PLAYER_CREATED_FLAG
    } else {
        0
    };
    synched.set_typed(type_id, slot, DataValue::Byte(flags));
}

/// The iron golem fields of `mob`.
fn data_of(mob: &Mob) -> Option<&IronGolemData> {
    match &mob.species {
        Species::IronGolem(data) => Some(data),
        _ => None,
    }
}

/// The iron golem fields of `cx`, cloned.
fn data(cx: &MobCtx<'_>) -> Option<IronGolemData> {
    data_of(cx.mob()).cloned()
}

/// Stores the iron golem fields of `cx` and writes its synched values.
fn set_data(cx: &mut MobCtx<'_>, golem: &IronGolemData) {
    let type_id = cx.type_id();
    match &mut cx.mob_mut().species {
        Species::IronGolem(data) => *data = golem.clone(),
        _ => return,
    }
    sync_data(type_id, golem, &mut cx.base_mut().data);
}

/// `isPlayerCreated`.
pub fn is_player_created(mob: &Mob) -> bool {
    data_of(mob).is_some_and(|data| data.player_created)
}

/// `setPlayerCreated(value)`: the flag and its synched value.
pub fn set_player_created(cx: &mut MobCtx<'_>, value: bool) {
    let Some(mut golem) = data(cx) else {
        return;
    };
    golem.player_created = value;
    set_data(cx, &golem);
}

/// `getAttackAnimationTick`.
pub fn attack_animation_tick(mob: &Mob) -> i32 {
    data_of(mob).map_or(0, |data| data.attack_animation_tick)
}

/// `getOfferFlowerTick`.
pub fn offer_flower_tick(mob: &Mob) -> i32 {
    data_of(mob).map_or(0, |data| data.offer_flower_tick)
}

/// `offerFlower(offer)`: the 400-tick poppy pose and event 11 (or event 34 to stop).
pub fn offer_flower(cx: &mut MobCtx<'_>, offer: bool) {
    let Some(mut golem) = data(cx) else {
        return;
    };
    golem.offer_flower_tick = if offer { 400 } else { 0 };
    set_data(cx, &golem);
    cx.entity_event(if offer { 11 } else { 34 });
}

/// `registerGoals` in vanilla's insertion order.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let goals = &mut ai.goals;
    goals.add(
        1,
        GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Plain, 1.0, true)),
    );
    goals.add(
        2,
        GoalKind::Golem(GolemGoal::MoveTowardsTarget(MoveTowardsTargetGoal::new(
            0.9, 32.0,
        ))),
    );
    goals.add(
        2,
        GoalKind::Golem(GolemGoal::MoveBackToVillage(MoveBackToVillageGoal::new(
            0.6, false,
        ))),
    );
    goals.add(
        4,
        GoalKind::Golem(GolemGoal::GolemRandomStroll(GolemRandomStrollGoal::new(
            0.6,
        ))),
    );
    goals.add(
        5,
        GoalKind::Golem(GolemGoal::OfferFlower(OfferFlowerGoal::default())),
    );
    goals.add(
        7,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 6.0)),
    );
    goals.add(
        8,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::Golem(GolemGoal::DefendVillage(DefendVillageTargetGoal::default())),
    );
    targets.add(2, GoalKind::HurtByTarget(HurtByTargetGoal::new(Vec::new())));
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
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Mob,
            5,
            false,
            false,
            TargetSelector::Enemy,
        )),
    );
    targets.add(
        4,
        GoalKind::ResetUniversalAnger(anger::ResetUniversalAngerGoal::new(false)),
    );
}

/// `IronGolem.aiStep`: the animation counters, then the persistent anger update on the server.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let Some(mut golem) = data(cx) else {
        return;
    };
    if golem.attack_animation_tick > 0 {
        golem.attack_animation_tick -= 1;
    }
    if golem.offer_flower_tick > 0 {
        golem.offer_flower_tick -= 1;
    }
    if let Some(stored) = golem_mut(cx) {
        stored.attack_animation_tick = golem.attack_animation_tick;
        stored.offer_flower_tick = golem.offer_flower_tick;
    }
    anger::update_persistent_anger(cx, true);
}

/// `IronGolem.hurtServer` after the living hurt: the damage sound when the crackiness level
/// changed.
pub fn after_hurt(cx: &mut MobCtx<'_>, outcome: &HurtOutcome) {
    if !outcome.hurt {
        return;
    }
    let Some(mob) = cx.entity().and_then(|entity| match &entity.kind {
        crate::entity::EntityKind::Mob(mob) => Some(mob),
        _ => None,
    }) else {
        return;
    };
    let max = mob.living.max_health();
    if max <= 0.0 {
        return;
    }
    let after = Crackiness::by_fraction(mob.living.health / max);
    let before = Crackiness::by_fraction((mob.living.health + outcome.dealt) / max);
    if after != before
        && let Some(sound) = super::super::sounds::sound_id("minecraft:entity.iron_golem.damage")
    {
        cx.sound(sound, 1.0, 1.0);
    }
}

/// The iron golem fields of `cx`, mutable.
fn golem_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut IronGolemData> {
    match &mut cx.mob_mut().species {
        Species::IronGolem(data) => Some(data),
        _ => None,
    }
}

/// `IronGolem.mobInteract`: an iron ingot repairs 25 health (two pitch draws), else PASS.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if item.name() != "minecraft:iron_ingot" {
        return InteractionResult::Pass;
    }
    let health = cx.mob().living.health;
    if health >= cx.mob().living.max_health() {
        return InteractionResult::Pass;
    }
    let id = cx.id;
    super::super::living::with_living(cx.world, id, |state, context| {
        crate::living::damage::heal(state, context, IRON_INGOT_HEAL_AMOUNT);
    });
    #[allow(
        clippy::float_cmp,
        reason = "vanilla compares the healed health with the previous one"
    )]
    if cx.mob().living.health == health {
        return InteractionResult::Pass;
    }
    let jitter = cx.e().next_float() - cx.e().next_float();
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.iron_golem.repair") {
        cx.sound(sound, 1.0, 1.0 + jitter * 0.2);
    }
    InteractionResult::Success(SwingSource::Server)
}

/// `IronGolem.canAttack(target)`: never a player for a player-created golem, never a creeper.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    if is_player_created(cx.mob()) && target.is_player {
        return false;
    }
    if crate::entity::types::type_name(target.type_id) == Some("minecraft:creeper") {
        return false;
    }
    crate::entity::ai::targeting::can_attack(cx, target)
}

/// The iron golem's sound events: no ambient sound, the hurt, death and step sounds.
pub fn sounds() -> super::super::sounds::MobSoundSet {
    use super::super::sounds::{MobSoundSet, sound_id};
    MobSoundSet {
        ambient: None,
        hurt: sound_id("minecraft:entity.iron_golem.hurt"),
        death: sound_id("minecraft:entity.iron_golem.death"),
        step: sound_id("minecraft:entity.iron_golem.step"),
    }
}

/// The `DefendVillageTargetGoal` hook for M11e: the player a villager of the golem's village
/// would report as an attacker (a reputation of −100 or lower), when one is near. No
/// villagers exist yet, so it is always `None`.
pub fn defend_village_target(cx: &MobCtx<'_>) -> Option<EntityRef> {
    let _ = cx;
    None
}

/// `IronGolem.doHurtTarget`, when the mob in `cx` is an iron golem: `Some` with whether the
// hit went through, `None` for any other mob.
pub fn do_hurt_target(cx: &mut MobCtx<'_>, target: EntityRef) -> Option<bool> {
    if !matches!(cx.mob().species, Species::IronGolem(_)) {
        return None;
    }
    Some(attack(cx, target))
}

/// The golem's attack: see the module documentation.
fn attack(cx: &mut MobCtx<'_>, target: EntityRef) -> bool {
    if let Some(golem) = golem_mut(cx) {
        golem.attack_animation_tick = 10;
    }
    cx.entity_event(4);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's (float) attribute and (int) cast"
    )]
    let attack_damage = cx.attribute("minecraft:attack_damage") as f32;
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
    let whole = attack_damage as i32;
    #[allow(clippy::cast_precision_loss, reason = "a small int as float")]
    let damage = if whole > 0 {
        attack_damage / 2.0 + cx.e().next_int(whole) as f32
    } else {
        attack_damage
    };
    let me = EntityRef::Stored(cx.id);
    let mut source = DamageSource::of("minecraft:mob_attack");
    source.direct = Some(me);
    source.causing = Some(me);
    let hurt = cx.hurt(target, &source, damage).hurt;
    if hurt {
        push_up(cx, target);
        let weapon = cx
            .mob()
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Mainhand)
            .clone();
        super::super::attack::post_attack(cx, target, &weapon, &source);
    }
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.iron_golem.attack") {
        cx.sound(sound, 1.0, 1.0);
    }
    hurt
}

/// The golem's attack pushes the victim up by `0.4 × (1 − knockback resistance)`. A player's
/// knockback resistance is not in the port's facts, so it reads as 0 there.
pub(crate) fn push_up(cx: &mut MobCtx<'_>, target: EntityRef) {
    let resistance = match target {
        EntityRef::Stored(id) => cx
            .world
            .context_ref()
            .entities
            .get(id)
            .and_then(|entity| match &entity.kind {
                crate::entity::EntityKind::Mob(mob) => Some(
                    mob.living
                        .attributes
                        .value(crate::attribute::definitions::names::KNOCKBACK_RESISTANCE),
                ),
                _ => None,
            })
            .unwrap_or(0.0),
        EntityRef::Player(_) => 0.0,
    };
    let scale = (1.0 - resistance).max(0.0);
    let lift = f64::from(0.4_f32) * scale;
    match target {
        EntityRef::Stored(id) => {
            if let Some(entity) = cx.world.context().entities.get_mut(id) {
                let motion = entity.base.motion;
                entity.base.motion = Vec3::new(motion.x, motion.y + lift, motion.z);
            }
        }
        EntityRef::Player(player) => {
            cx.players.apply(
                &mut *cx.world,
                player,
                crate::entity::players::PlayerChange::Push(Vec3::new(0.0, lift, 0.0)),
            );
        }
    }
}

// =============================================================================================
// The golem goals
// =============================================================================================

/// The goals of the iron golem that the shared goal library does not have. The village
/// dependent parts (villagers, POIs) are hooks M11e fills in: without a village they behave
/// as vanilla does in a world without one.
#[derive(Debug, Clone, PartialEq)]
pub enum GolemGoal {
    /// `MoveTowardsTargetGoal`.
    MoveTowardsTarget(MoveTowardsTargetGoal),
    /// `MoveBackToVillageGoal` (a `RandomStrollGoal` that walks back to the village).
    MoveBackToVillage(MoveBackToVillageGoal),
    /// `GolemRandomStrollInVillageGoal` (a `RandomStrollGoal` around the village).
    GolemRandomStroll(GolemRandomStrollGoal),
    /// `OfferFlowerGoal`.
    OfferFlower(OfferFlowerGoal),
    /// `DefendVillageTargetGoal`.
    DefendVillage(DefendVillageTargetGoal),
}

impl GolemGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::MoveTowardsTarget(goal) => goal.flags(),
            Self::MoveBackToVillage(goal) => goal.flags(),
            Self::GolemRandomStroll(goal) => goal.flags(),
            Self::OfferFlower(goal) => goal.flags(),
            Self::DefendVillage(goal) => goal.flags(),
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::MoveTowardsTarget(goal) => goal.java_name(),
            Self::MoveBackToVillage(goal) => goal.java_name(),
            Self::GolemRandomStroll(goal) => goal.java_name(),
            Self::OfferFlower(goal) => goal.java_name(),
            Self::DefendVillage(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::MoveTowardsTarget(goal) => goal.can_use(cx),
            Self::MoveBackToVillage(goal) => goal.can_use(cx),
            Self::GolemRandomStroll(goal) => goal.can_use(cx),
            Self::OfferFlower(goal) => goal.can_use(cx),
            Self::DefendVillage(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::MoveTowardsTarget(goal) => goal.can_continue(cx),
            Self::MoveBackToVillage(goal) => goal.can_continue(cx),
            Self::GolemRandomStroll(goal) => goal.can_continue(cx),
            Self::OfferFlower(goal) => goal.can_continue(cx),
            Self::DefendVillage(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::MoveTowardsTarget(goal) => goal.is_interruptable(),
            Self::MoveBackToVillage(goal) => goal.is_interruptable(),
            Self::GolemRandomStroll(goal) => goal.is_interruptable(),
            Self::OfferFlower(goal) => goal.is_interruptable(),
            Self::DefendVillage(goal) => goal.is_interruptable(),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::MoveTowardsTarget(goal) => goal.start(cx),
            Self::MoveBackToVillage(goal) => goal.start(cx),
            Self::GolemRandomStroll(goal) => goal.start(cx),
            Self::OfferFlower(goal) => goal.start(cx),
            Self::DefendVillage(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::MoveTowardsTarget(goal) => goal.stop(cx),
            Self::MoveBackToVillage(goal) => goal.stop(cx),
            Self::GolemRandomStroll(goal) => goal.stop(cx),
            Self::OfferFlower(goal) => goal.stop(cx),
            Self::DefendVillage(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::MoveTowardsTarget(goal) => goal.tick(cx),
            Self::MoveBackToVillage(goal) => goal.tick(cx),
            Self::GolemRandomStroll(goal) => goal.tick(cx),
            Self::OfferFlower(goal) => goal.tick(cx),
            Self::DefendVillage(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::MoveTowardsTarget(goal) => goal.requires_update_every_tick(),
            Self::MoveBackToVillage(goal) => goal.requires_update_every_tick(),
            Self::GolemRandomStroll(goal) => goal.requires_update_every_tick(),
            Self::OfferFlower(goal) => goal.requires_update_every_tick(),
            Self::DefendVillage(goal) => goal.requires_update_every_tick(),
        }
    }
}

/// `MoveTowardsTargetGoal`: walks to a random position towards the target while it is within
/// `within` blocks.
#[derive(Debug, Clone, PartialEq)]
pub struct MoveTowardsTargetGoal {
    /// `speedModifier`.
    pub speed: f64,
    /// `within`.
    pub within: f32,
    /// `target`.
    pub target: Option<EntityRef>,
    /// `wantedX`, `wantedY`, `wantedZ`.
    pub wanted: Vec3,
}

impl MoveTowardsTargetGoal {
    /// `new MoveTowardsTargetGoal(mob, speed, within)`.
    pub fn new(speed: f64, within: f32) -> Self {
        Self {
            speed,
            within,
            target: None,
            wanted: Vec3::ZERO,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "MoveTowardsTargetGoal"
    }

    /// `canUse`: a target within `within`, and a random position towards it.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.target = cx.mob.target();
        let Some(target) = self.target else {
            return false;
        };
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        let distance = facts.pos.distance_squared(cx.mob.base().pos);
        if distance > f64::from(self.within) * f64::from(self.within) {
            return false;
        }
        let towards = facts.pos;
        let Some(pos) = random_pos::default_pos_towards(
            cx.mob,
            &*cx.nav,
            16,
            7,
            towards,
            std::f64::consts::FRAC_PI_2,
        ) else {
            return false;
        };
        self.wanted = pos;
        true
    }

    /// `canContinueToUse`: the navigation runs, the target lives and is still near.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(target) = self.target else {
            return false;
        };
        if cx.nav.is_done() {
            return false;
        }
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        facts.alive
            && facts.pos.distance_squared(cx.mob.base().pos)
                < f64::from(self.within) * f64::from(self.within)
    }

    /// `start`: navigate to the wanted position.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Vec3 { x, y, z } = self.wanted;
        cx.nav.move_to_pos(cx.mob, x, y, z, self.speed);
    }

    /// `stop`: forget the target.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.target = None;
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// The stroll state shared by `MoveBackToVillageGoal` and `GolemRandomStrollInVillageGoal`
/// (both are `RandomStrollGoal`s).
#[derive(Debug, Clone, PartialEq)]
struct Stroll {
    /// `speedModifier`.
    speed: f64,
    /// `interval`.
    interval: i32,
    /// `checkNoActionTime`.
    check_no_action_time: bool,
    /// `forceTrigger`.
    force_trigger: bool,
    /// `wantedX`, `wantedY`, `wantedZ`.
    wanted: Vec3,
}

impl Stroll {
    fn new(speed: f64, interval: i32, check_no_action_time: bool) -> Self {
        Self {
            speed,
            interval,
            check_no_action_time,
            force_trigger: false,
            wanted: Vec3::ZERO,
        }
    }

    /// `RandomStrollGoal.canUse` around the kind's own position.
    fn can_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        position: impl FnOnce(&mut AiCx<'_, '_>) -> Option<Vec3>,
    ) -> bool {
        if !self.force_trigger {
            if self.check_no_action_time && cx.mob.mob().mob.body.no_action_time >= 100 {
                return false;
            }
            let bound = reduced_tick_delay(self.interval);
            if cx.mob.e().next_int(bound) != 0 {
                return false;
            }
        }
        let Some(pos) = position(cx) else {
            return false;
        };
        self.wanted = pos;
        self.force_trigger = false;
        true
    }

    /// `RandomStrollGoal.start`.
    fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Vec3 { x, y, z } = self.wanted;
        cx.nav.move_to_pos(cx.mob, x, y, z, self.speed);
    }

    /// `RandomStrollGoal.canContinueToUse`.
    #[allow(clippy::unused_self, reason = "the goal's shape keeps &mut self")]
    fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !cx.nav.is_done()
    }

    /// `RandomStrollGoal.stop`.
    #[allow(clippy::unused_self, reason = "the goal's shape keeps &mut self")]
    fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.nav.stop();
    }
}

/// Whether the block position of `cx` is inside a village (a POI system M11e adds): without
/// one, no position is.
fn is_village(cx: &MobCtx<'_>) -> bool {
    let _ = cx;
    false
}

/// `MoveBackToVillageGoal`: a `RandomStrollGoal` (interval 10) that walks towards the village.
#[derive(Debug, Clone, PartialEq)]
pub struct MoveBackToVillageGoal {
    stroll: Stroll,
}

impl MoveBackToVillageGoal {
    /// `new MoveBackToVillageGoal(mob, speed, checkNoActionTime)`.
    pub fn new(speed: f64, check_no_action_time: bool) -> Self {
        Self {
            stroll: Stroll::new(speed, 10, check_no_action_time),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "MoveBackToVillageGoal"
    }

    /// `canUse`: not in a village, and the stroll's own check.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if is_village(cx.mob) {
            return false;
        }
        self.stroll.can_use(cx, |cx| {
            // `findSectionClosestToVillage`: the current section without a village.
            let _ = cx;
            None
        })
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.stroll.can_continue(cx)
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.stroll.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.stroll.stop(cx);
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `GolemRandomStrollInVillageGoal`: a `RandomStrollGoal` (interval 240) whose position
/// prefers villagers who want a golem, then village POIs, then any land position.
#[derive(Debug, Clone, PartialEq)]
pub struct GolemRandomStrollGoal {
    stroll: Stroll,
}

impl GolemRandomStrollGoal {
    /// `new GolemRandomStrollInVillageGoal(mob, speed)`: interval 240, no action time check.
    pub fn new(speed: f64) -> Self {
        Self {
            stroll: Stroll::new(speed, 240, false),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "GolemRandomStrollInVillageGoal"
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.stroll.can_use(cx, golem_stroll_position)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.stroll.can_continue(cx)
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.stroll.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.stroll.stop(cx);
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `GolemRandomStrollInVillageGoal.getPosition` in a world without villagers or POIs: the
/// two level-random branches still draw, both searches find nothing, and the fallback is a
/// land position.
fn golem_stroll_position(cx: &mut AiCx<'_, '_>) -> Option<Vec3> {
    let first = cx.mob.l().next_float();
    if first < 0.3 {
        return random_pos::land_pos(cx.mob, &*cx.nav, 10, 7);
    }
    // The second branch draw; without a village section or a point of interest neither
    // search draws, in either order.
    let _ = cx.mob.l().next_float();
    random_pos::land_pos(cx.mob, &*cx.nav, 10, 7)
}

/// `OfferFlowerGoal`: the golem offers a poppy to a nearby villager or copper golem, at most
/// once in 8000 random checks in daylight. The candidate search is the M11e hook (no
/// villagers exist yet), but the draws before it are vanilla's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OfferFlowerGoal {
    /// `tick`: the remaining offer ticks (200 from `adjustedTickDelay(400)`).
    pub tick: i32,
}

impl OfferFlowerGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "OfferFlowerGoal"
    }

    /// `canUse`: bright outside, then a one in 8000 draw, then a candidate.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !crate::entity::ai::goal::movement::is_bright_outside(cx.mob) {
            return false;
        }
        if cx.mob.e().next_int(8000) != 0 {
            return false;
        }
        // `getNearestEntity(CANDIDATE_FOR_IRON_GOLEM_GIFT, ...)`: villagers and copper golems,
        // which M11e (and CG) add. None exists yet.
        false
    }

    /// `canContinueToUse`: the offer has ticks left.
    pub fn can_continue(&mut self, _cx: &mut AiCx<'_, '_>) -> bool {
        self.tick > 0
    }

    /// `start`: tick, then the golem offers.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.tick = crate::entity::ai::goal::adjusted_tick_delay(false, 400);
        offer_flower(cx.mob, true);
    }

    /// `stop`: stop offering.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        offer_flower(cx.mob, false);
        self.tick = 0;
    }

    /// `tick`: count down (the look at the candidate is M11e's).
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.tick -= 1;
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `DefendVillageTargetGoal`: targets a player who hurt the village's villagers. The
/// villager reputation and the search are M11e's ([`defend_village_target`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DefendVillageTargetGoal {
    /// `potentialTarget`.
    pub potential_target: Option<EntityRef>,
}

impl DefendVillageTargetGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        "DefendVillageTargetGoal"
    }

    /// `canUse`: the player a nearby villager would report (none without villagers).
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.potential_target = defend_village_target(cx.mob);
        self.potential_target.is_some()
    }

    /// `canContinueToUse`: the target goal's default (the target is still valid).
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(target) = self.potential_target else {
            return false;
        };
        cx.mob.valid_target(target)
    }

    /// `start`: target it.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Some(target) = self.potential_target {
            cx.mob
                .set_target(Some(target), crate::hooks::TargetReason::Unknown);
        }
    }

    /// `stop`: forget the potential target.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.potential_target = None;
    }

    /// `tick`: nothing.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests;
