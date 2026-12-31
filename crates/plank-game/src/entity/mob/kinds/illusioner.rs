//! `minecraft:illusioner` (M11c1 IS): a `SpellcasterIllager` ([`super::spellcaster`]) that
//! shoots a bow and casts two spells.
//!
//! **Goals** (priority): the raider goals ([`register_raider_goals`]), float 0, the casting
//! goal 1, avoid creakings 8 blocks (1.0, 1.2) 3,
//! mirror spell 4, blindness spell 5, bow attack 0.5 every 20 ticks within 15 blocks 6, stroll
//! 0.6 at 8, look at players within 3 (probability 1.0) 9, look at mobs within 8 at 10;
//! targets as the evoker's, with memory 300 on the iron golems too.
//!
//! **Spells**: mirror (cast 20, interval 340, only without invisibility) gives it invisibility
//! for 1200 ticks, which the client draws as mirror images; blindness (cast 20, interval 180,
//! on local difficulty above normal, never twice in a row on the same target) blinds the
//! target for 400 ticks.
//!
//! **Bow**: `performRangedAttack` is the skeleton's arrow (see
//! [`crate::entity::projectile::mob_shot`]). `finalizeSpawn` puts a bow in the main hand first,
//! then the raider part and the mob part.
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::{RaiderData, Species};
use super::super::{Mob, MobCtx};
use super::spellcaster::{SpellData, SpellcasterGoal, UseSpell};
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::combat::RangedBowAttackGoal;
use crate::entity::ai::goal::look::LookAtPlayerGoal;
use crate::entity::ai::goal::movement::{AvoidEntityGoal, FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::raider::register_raider_goals;
use crate::entity::ai::goal::target::EntityClass;
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::SynchedData;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::living::effects::{MobEffectInstance, effect_id};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `Illusioner`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IllusionerData {
    /// The `PatrollingMonster` and `Raider` fields.
    pub raider: RaiderData,
    /// The `SpellcasterIllager` fields.
    pub spell: SpellData,
}

impl IllusionerData {
    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &Compound) {
        self.raider.load(nbt);
        self.spell.load(nbt);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        self.raider.save(out);
        self.spell.save(out);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[
    "patrol_target",
    "PatrolLeader",
    "Patrolling",
    "Wave",
    "CanJoinRaid",
    "SpellTicks",
];

/// `registerGoals` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    register_raider_goals(ai);
    let float = FloatGoal::new(&mut ai.navigation);
    let creaking =
        EntityClass::Exact(crate::entity::types::type_id("minecraft:creaking").unwrap_or(-1));
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(float));
    goals.add(1, GoalKind::Spellcaster(SpellcasterGoal::CastingSpell));
    goals.add(
        3,
        GoalKind::AvoidEntity(AvoidEntityGoal::new(creaking, 8.0, 1.0, 1.2)),
    );
    goals.add(
        4,
        GoalKind::Spellcaster(SpellcasterGoal::IllusionerMirrorSpell(UseSpell::NEW)),
    );
    goals.add(
        5,
        GoalKind::Spellcaster(SpellcasterGoal::IllusionerBlindnessSpell(UseSpell::NEW)),
    );
    goals.add(
        6,
        GoalKind::RangedBowAttack(RangedBowAttackGoal::new(0.5, 20, 15.0)),
    );
    goals.add(8, GoalKind::RandomStroll(RandomStrollGoal::new(0.6)));
    goals.add(
        9,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::with(EntityClass::Player, 3.0, 1.0, false)),
    );
    goals.add(
        10,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Mob, 8.0)),
    );
    super::evoker::illager_targets(ai, false);
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn` (see the module documentation).
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (group, pos, yaw);
    fin.equip(
        plank_items::components::equippable::EquipmentSlot::Mainhand,
        "minecraft:bow",
    );
    super::evoker::raider_finalize(fin);
    fin.mob_part();
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &IllusionerData, synched: &mut SynchedData) {
    super::spellcaster::sync_spell(type_id, &data.spell, synched);
}

/// The type's spawn rule: `Monster.checkMonsterSpawnRules`.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    super::super::placement::monster_rule(world, type_id, reason, pos, l)
}

/// `customServerAiStep`.
#[allow(clippy::needless_pass_by_value, reason = "the shared hook's signature")]
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, _brain: Option<&mut Brain>) {
    super::spellcaster::count_down(cx.mob);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    super::illager::raider_ai_step(cx);
}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `tick` before the living tick: `true` when the mob left the level.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    let _ = cx;
    false
}

/// The species part of `tick` after the living tick.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` after the living one.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` before the living one: `Some` answers the hurt.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = (world, id, source, amount);
    None
}

/// `mobInteract`.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let _ = (cx, player, hand);
    InteractionResult::Pass
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    MobSoundSet {
        ambient: sound_id("minecraft:entity.illusioner.ambient"),
        hurt: sound_id("minecraft:entity.illusioner.hurt"),
        death: sound_id("minecraft:entity.illusioner.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    let reward = super::spellcaster::xp_reward(&cx.mob().species).unwrap_or(0);
    super::super::drops::mob_experience_reward(cx, reward)
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    crate::entity::projectile::mob_shot::shoot_arrow_with(
        cx.mob,
        target,
        power,
        crate::entity::projectile::mob_shot::ArrowExtra::None,
    );
}

/// The species' own move control: whether it ran instead of the default one.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (cx, moves, jump, nav_done);
    false
}

/// `isFood`.
pub fn is_food(item: ItemId) -> bool {
    let _ = item;
    false
}

/// `canAttack(target)`: `AbstractIllager`'s.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    super::illager::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    let _ = stack;
    false
}

/// `thunderHit`: the base `Entity.thunderHit` until the kind has its own.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity` with this mob as the killer: whether the victim's death drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// Whether the kind replaces the ground `travel` ([`travel`]).
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel` of the stored mob `id`; the landing with a fall it made.
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let _ = (world, id);
    None
}

/// `canStandOnFluid(fluid)`.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    let _ = (mob, fluid_state);
    false
}

/// `isSensitiveToWater`'s damage at the tail of `aiStep`.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `setTarget` once the target changed.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `remove`, before the record leaves.
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}

/// `removeWhenFarAway`: `None` keeps the shared rule.
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = (species, named);
    None
}

/// `IllusionerMirrorSpellGoal.performSpellCasting`: invisibility for 1200 ticks.
pub fn cast_mirror(cx: &mut AiCx<'_, '_>) {
    let effect = MobEffectInstance::new(effect_id("minecraft:invisibility"), 1200, 0);
    super::super::living::with_living(&mut *cx.mob.world, cx.mob.id, |state, ctx| {
        crate::living::effects::add_effect(state, ctx, effect);
    });
}

/// `IllusionerBlindnessSpellGoal.performSpellCasting`: blindness for 400 ticks on the target.
pub fn cast_blindness(cx: &mut AiCx<'_, '_>) {
    let Some(target) = cx.mob.target() else {
        return;
    };
    let effect = MobEffectInstance::new(effect_id("minecraft:blindness"), 400, 0);
    match target {
        crate::entity::EntityRef::Player(player) => {
            let source = Some(crate::entity::EntityRef::Stored(cx.mob.id));
            cx.mob.players.apply(
                &mut *cx.mob.world,
                player,
                crate::entity::players::PlayerChange::AddEffect { effect, source },
            );
        }
        crate::entity::EntityRef::Stored(id) => {
            super::super::living::with_living(&mut *cx.mob.world, id, |state, ctx| {
                crate::living::effects::add_effect(state, ctx, effect);
            });
        }
    }
}

/// Whether `species` is an illusioner.
pub const fn is_illusioner(species: &Species) -> bool {
    matches!(species, Species::Illusioner(_))
}
