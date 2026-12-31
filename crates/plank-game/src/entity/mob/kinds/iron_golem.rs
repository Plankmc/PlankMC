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
//! **Village rules** (wired to the M11e village systems): [`offer_flower`] (the poppy pose and the
//! gift to a copper golem), the village stroll goals (the POI index and the villagers that
//! want a golem), the defend-village target goal (a villager's reputation of the player) and
//! the golem spawn of
//! [`crate::blocks::golem_pattern`].
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::anger::{self, NeutralAnger};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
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
use crate::entity::{Entity, EntityRef};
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
        type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        // `Mob.checkMobSpawnRules`: a spawner, or a valid spawn floor below.
        super::blaze::mob_spawn_floor(world, type_id, reason, pos)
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
    let Some(golem) = golem_mut(cx) else {
        return;
    };
    // Both animations run down before the anger update of the same tick.
    for ticks_left in [
        &mut golem.attack_animation_tick,
        &mut golem.offer_flower_tick,
    ] {
        if *ticks_left > 0 {
            *ticks_left -= 1;
        }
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
    cx.consume_held();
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

/// `IronGolem.checkSpawnObstruction`: the block below has a full top face under the golem's
/// own collision context, the two blocks above the feet block are valid empty spawn blocks,
/// the feet block is one apart from its fluid, and the box is unobstructed. A village summon, a spawner and a
/// command all ask it; the generic liquid test does not apply.
pub fn check_spawn_obstruction(world: &dyn BlockWorld, golem: &Entity) -> bool {
    use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};

    let pos = golem.base.block_pos();
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let shape = collision_shape_for(world, world.state(below), below, &CollisionContext::empty());
    if !crate::blocks::support::is_face_full(&shape, plank_data::shapes::Face::Up) {
        return false;
    }
    // The two cells over the feet are asked first, bottom up, and the feet cell last, which
    // may hold water.
    let free =
        |rise: i32| super::zombie::valid_empty(world, BlockPos::new(pos.x, pos.y + rise, pos.z));
    (1..3).all(free)
        && super::zombie::valid_empty_block(world, pos)
        && crate::entity::mob::placement::is_unobstructed(world, &golem.base.bounding_box())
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
/// dependent parts (villagers, POIs) are the level's hooks: without a village they behave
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
        // The target is remembered even when the rest refuses.
        self.target = cx.mob.target();
        let Some(quarry) = self.target.and_then(|held| cx.mob.living(held)) else {
            return false;
        };
        if quarry.pos.distance_squared(cx.mob.base().pos) > self.reach_sqr() {
            return false;
        }
        // Drawn only for a target in range; a failed search leaves the old destination.
        let step = random_pos::default_pos_towards(
            cx.mob,
            &*cx.nav,
            16,
            7,
            quarry.pos,
            std::f64::consts::FRAC_PI_2,
        );
        if let Some(destination) = step {
            self.wanted = destination;
        }
        step.is_some()
    }

    /// `within`, squared in double width for the distance tests.
    fn reach_sqr(&self) -> f64 {
        f64::from(self.within) * f64::from(self.within)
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
        facts.alive && facts.pos.distance_squared(cx.mob.base().pos) < self.reach_sqr()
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
        // A forced stroll skips the dice; the destination is only looked up afterwards.
        if !(self.force_trigger || self.rolls_a_stroll(cx)) {
            return false;
        }
        let Some(destination) = position(cx) else {
            return false;
        };
        self.force_trigger = false;
        self.wanted = destination;
        true
    }

    /// Whether an unforced stroll starts this time: a long-idle golem is refused before any
    /// draw, otherwise one draw in the interval wins.
    fn rolls_a_stroll(&self, cx: &mut AiCx<'_, '_>) -> bool {
        if self.check_no_action_time && cx.mob.mob().mob.body.no_action_time >= 100 {
            return false;
        }
        let one_in = reduced_tick_delay(self.interval);
        cx.mob.e().next_int(one_in) == 0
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

/// `ServerLevel.isVillage(pos)` at the golem's block: within one section of a village center
/// (the level's POI index; a level without one has no village).
fn is_village(cx: &MobCtx<'_>) -> bool {
    cx.world
        .poi_sections_to_village(cx.base().block_pos().section())
        <= 1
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
        self.stroll.can_use(cx, move_back_position)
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

/// `MoveBackToVillageGoal.getPosition`: a position towards the closest village section of the
/// cube of radius 2 around the golem's section, when one is closer than its own.
fn move_back_position(cx: &mut AiCx<'_, '_>) -> Option<Vec3> {
    let section = cx.mob.base().block_pos().section();
    let optimal = crate::entity::ai::brain::behaviors::villager_daily::section_closest_to_village(
        &*cx.mob.world,
        section,
        2,
    );
    if optimal == section {
        return None;
    }
    let center = crate::entity::ai::brain::behaviors::villager_daily::section_center(optimal);
    random_pos::default_pos_towards(
        cx.mob,
        &*cx.nav,
        10,
        7,
        Vec3::new(
            f64::from(center.x) + 0.5,
            f64::from(center.y),
            f64::from(center.z) + 0.5,
        ),
        std::f64::consts::FRAC_PI_2,
    )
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

/// `GolemRandomStrollInVillageGoal.getPosition`: three in ten anywhere; else, seven in ten
/// towards a villager who wants a golem and then a village point of interest (the other
/// way round otherwise); a missing target falls back to anywhere.
fn golem_stroll_position(cx: &mut AiCx<'_, '_>) -> Option<Vec3> {
    if cx.mob.l().next_float() < 0.3 {
        return stroll_anywhere(cx);
    }
    let target = if cx.mob.l().next_float() < 0.7 {
        stroll_towards_villager(cx).or_else(|| stroll_towards_poi(cx))
    } else {
        stroll_towards_poi(cx).or_else(|| stroll_towards_villager(cx))
    };
    target.or_else(|| stroll_anywhere(cx))
}

/// `getPositionTowardsAnywhere`: `LandRandomPos.getPos(mob, 10, 7)`.
fn stroll_anywhere(cx: &mut AiCx<'_, '_>) -> Option<Vec3> {
    random_pos::land_pos(cx.mob, &*cx.nav, 10, 7)
}

/// `getPositionTowardsVillagerWhoWantsGolem`: the villagers within 32 blocks that
/// `wantsToSpawnGolem` (in index order), one drawn from the level random, then a land
/// position towards it.
fn stroll_towards_villager(cx: &mut AiCx<'_, '_>) -> Option<Vec3> {
    let villager = crate::entity::types::type_id("minecraft:villager")?;
    let aabb = inflate_box(cx.mob.base().bounding_box(), 32.0, 32.0, 32.0);
    let nearby = cx.mob.living_in_of(
        &aabb,
        &|id, is_player| !is_player && id == villager,
        &mut |_| true,
    );
    let mut wanting = Vec::new();
    for facts in nearby {
        if let EntityRef::Stored(id) = facts.entity
            && crate::village::golem::other_wants_golem(cx, id)
        {
            wanting.push(facts.pos);
        }
    }
    if wanting.is_empty() {
        return None;
    }
    let bound = i32::try_from(wanting.len()).unwrap_or(i32::MAX);
    let pick = usize::try_from(cx.mob.l().next_int_bounded(bound)).unwrap_or(0);
    random_pos::land_pos_towards(cx.mob, &*cx.nav, 10, 7, wanting[pick])
}

/// `getPositionTowardsPoi`: a random village section of the 5x5x5 cube around the golem's
/// (`sectionsToVillage == 0`), a random occupied point of interest within 8 blocks of its
/// center, then a land position towards the point's bottom center.
fn stroll_towards_poi(cx: &mut AiCx<'_, '_>) -> Option<Vec3> {
    let center = cx.mob.base().block_pos().section();
    let mut sections = Vec::new();
    for z in (center.z - 2)..=(center.z + 2) {
        for y in (center.y - 2)..=(center.y + 2) {
            for x in (center.x - 2)..=(center.x + 2) {
                let section = plank_types::SectionPos::new(x, y, z);
                if cx.mob.world.poi_sections_to_village(section) == 0 {
                    sections.push(section);
                }
            }
        }
    }
    if sections.is_empty() {
        return None;
    }
    let bound = i32::try_from(sections.len()).unwrap_or(i32::MAX);
    let section = sections[usize::try_from(cx.mob.l().next_int_bounded(bound)).unwrap_or(0)];
    let middle = crate::entity::ai::brain::behaviors::villager_daily::section_center(section);
    let pois: Vec<BlockPos> = cx
        .mob
        .world
        .poi_manager()?
        .get_in_range(
            |_| true,
            middle,
            8,
            crate::village::poi::Occupancy::IsOccupied,
        )
        .into_iter()
        .map(crate::village::poi::PoiRecord::pos)
        .collect();
    if pois.is_empty() {
        return None;
    }
    let bound = i32::try_from(pois.len()).unwrap_or(i32::MAX);
    let poi = pois[usize::try_from(cx.mob.l().next_int_bounded(bound)).unwrap_or(0)];
    random_pos::land_pos_towards(
        cx.mob,
        &*cx.nav,
        10,
        7,
        Vec3::new(
            f64::from(poi.x) + 0.5,
            f64::from(poi.y),
            f64::from(poi.z) + 0.5,
        ),
    )
}

/// `AABB.inflate(x, y, z)`.
fn inflate_box(aabb: plank_data::shapes::Aabb, x: f64, y: f64, z: f64) -> plank_data::shapes::Aabb {
    [
        aabb[0] - x,
        aabb[1] - y,
        aabb[2] - z,
        aabb[3] + x,
        aabb[4] + y,
        aabb[5] + z,
    ]
}

/// `OfferFlowerGoal`: the golem offers a poppy to a nearby villager or copper golem, at most
/// once in 8000 random checks in daylight. The candidate is the nearest living entity of
/// `#minecraft:candidate_for_iron_golem_gift` within six blocks of the golem; a copper golem
/// that is still next to the golem when the offer runs out takes the poppy as its antenna.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OfferFlowerGoal {
    /// `tick`: the remaining offer ticks (200 from `adjustedTickDelay(400)`).
    pub tick: i32,
    /// `entity`: the candidate of the offer.
    pub entity: Option<EntityRef>,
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
        self.entity = nearest_gift_candidate(cx);
        self.entity.is_some()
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

    /// `stop`: stop offering; an accepting mob whose antenna slot is empty and that still
    /// touches the golem's box (inflated by 6, 2, 6) takes a poppy and is guaranteed to drop
    /// it, but only when the offer ran its whole time.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        offer_flower(cx.mob, false);
        if self.tick == 0
            && let Some(EntityRef::Stored(id)) = self.entity
        {
            give_poppy(cx, id);
        }
        self.entity = None;
    }

    /// `tick`: look at the candidate, count down.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Some(entity) = self.entity {
            cx.look.set_look_at_entity(cx.mob, entity, 30.0, 30.0);
        }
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

/// The golem's box for the offer: `getBoundingBox().inflate(6, 2, 6)`.
fn gift_box(cx: &MobCtx<'_>) -> plank_data::shapes::Aabb {
    inflate_box(cx.base().bounding_box(), 6.0, 2.0, 6.0)
}

/// `ServerLevel.getNearestEntity(CANDIDATE_FOR_IRON_GOLEM_GIFT, forNonCombat().range(6), ...)`
/// from the golem's position inside [`gift_box`]: the entity of the tag nearest to the golem
/// that passes the conditions, the first in index order on a tie.
fn nearest_gift_candidate(cx: &mut AiCx<'_, '_>) -> Option<EntityRef> {
    use crate::entity::ai::targeting::TargetingConditions;

    let tag = plank_data::tags::registry_tag(
        "minecraft:entity_type",
        "minecraft:candidate_for_iron_golem_gift",
    )?;
    let aabb = gift_box(cx.mob);
    let from = cx.mob.base().pos;
    let candidates = cx.mob.living_in_of(
        &aabb,
        &|id, is_player| !is_player && u32::try_from(id).is_ok_and(|id| tag.contains(id)),
        &mut |_| true,
    );
    let conditions = TargetingConditions::non_combat().range(6.0);
    let mut best: Option<(f64, EntityRef)> = None;
    for facts in candidates {
        if !conditions.test(cx.mob, Some(&mut *cx.sensing), &facts) {
            continue;
        }
        let (dx, dy, dz) = (
            facts.pos.x - from.x,
            facts.pos.y - from.y,
            facts.pos.z - from.z,
        );
        let distance = dx * dx + dy * dy + dz * dz;
        if best.is_none_or(|(nearest, _)| distance < nearest) {
            best = Some((distance, facts.entity));
        }
    }
    best.map(|(_, entity)| entity)
}

/// `OfferFlowerGoal.stop`'s gift: a mob of `#minecraft:accepts_iron_golem_gift` with an empty
/// antenna slot inside the golem's box gets a poppy, which it always drops.
fn give_poppy(cx: &mut AiCx<'_, '_>, id: i32) {
    use crate::entity::mob::kinds::copper_golem::ANTENNA_SLOT;

    let accepts = plank_data::tags::registry_tag(
        "minecraft:entity_type",
        "minecraft:accepts_iron_golem_gift",
    );
    let aabb = gift_box(cx.mob);
    let Some(poppy) = plank_items::ItemId::from_name("minecraft:poppy") else {
        return;
    };
    let Some(entity) = cx.mob.world.context().entities.get_mut(id) else {
        return;
    };
    let type_id = entity.base.type_id;
    let touches = (0..3).all(|axis| {
        let own = entity.base.bounding_box();
        own[axis] < aabb[axis + 3] && own[axis + 3] > aabb[axis]
    });
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    if accepts.is_some_and(|tag| u32::try_from(type_id).is_ok_and(|id| tag.contains(id)))
        && mob.mob.equipment.get(ANTENNA_SLOT).is_empty()
        && touches
    {
        let poppy = plank_items::ItemStack::of(poppy, 1);
        let old = mob.mob.equipment.set(ANTENNA_SLOT, poppy.clone());
        mob.mob.drop_chances.set(ANTENNA_SLOT, 2.0);
        crate::world::game_event::post_equip_event(
            &mut *cx.mob.world,
            EntityRef::Stored(id),
            ANTENNA_SLOT,
            &old,
            &poppy,
        );
    }
}

/// `Villager.getPlayerReputation(player)` of the villager `id`, 0 when it is not one.
fn villager_reputation(cx: &MobCtx<'_>, id: i32, player_uuid: u128) -> i32 {
    cx.world
        .context_ref()
        .entities
        .get(id)
        .and_then(|entity| match &entity.kind {
            crate::entity::EntityKind::Mob(mob) => super::villager::state(mob),
            _ => None,
        })
        .map_or(0, |state| state.player_reputation(player_uuid))
}

/// `DefendVillageTargetGoal`: targets a player whom a villager within the golem's box
/// (inflated by 10, 8, 10) holds in a reputation of -100 or lower; spectators and creative
/// players are never targeted.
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

    /// `canUse`: every villager and player of the box that pass `forCombat().range(64)` are
    /// paired; the last player whose reputation with a villager is at most -100 becomes the
    /// potential target (an earlier one stays when none does, as in vanilla).
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        use crate::entity::ai::targeting::TargetingConditions;

        let Some(villager) = crate::entity::types::type_id("minecraft:villager") else {
            return false;
        };
        let aabb = inflate_box(cx.mob.base().bounding_box(), 10.0, 8.0, 10.0);
        let conditions = TargetingConditions::combat().range(64.0);
        let found = cx.mob.living_in_of(
            &aabb,
            &|id, is_player| is_player || id == villager,
            &mut |_| true,
        );
        let mut villagers = Vec::new();
        let mut players = Vec::new();
        for facts in found {
            if !conditions.test(cx.mob, Some(&mut *cx.sensing), &facts) {
                continue;
            }
            match facts.entity {
                EntityRef::Stored(id) if !facts.is_player => villagers.push(id),
                EntityRef::Player(_) => players.push(facts.entity),
                EntityRef::Stored(_) => {}
            }
        }
        for villager in villagers {
            for player in &players {
                let EntityRef::Player(entity_id) = *player else {
                    continue;
                };
                let Some(uuid) = cx.mob.players.living(entity_id).map(|living| living.uuid) else {
                    continue;
                };
                if villager_reputation(cx.mob, villager, uuid) <= -100 {
                    self.potential_target = Some(*player);
                }
            }
        }
        self.potential_target
            .and_then(|target| cx.mob.living(target))
            .is_some_and(|facts| !(facts.spectator || facts.creative))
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

    /// `stop`: the target goal's stop (the potential target is kept, as in vanilla).
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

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
