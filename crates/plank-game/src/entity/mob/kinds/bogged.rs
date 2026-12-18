//! `minecraft:bogged` (M11c1 SP): the swamp skeleton. Its arrows carry poison for 100 ticks, it has 16 health, shoots
//! every 70 ticks (50 on hard) and can be sheared once for mushrooms.
//!
//! **Shearing** ([`interact`]): shears on a bogged that is not sheared roll the
//! `shearing/bogged` table (two rolls, each a brown or a red mushroom by `nextInt(2)` of the
//! `minecraft:shearing/bogged` sequence), then Paper's `player.shear_entity` hook (a cancel
//! passes); then `entity.bogged.shear` for everyone and each mushroom dropped at the bogged's
//! height (`spawnAtLocation` with the `entity.drop_item` hook), and the `sheared` flag (synched
//! `DATA_SHEARED`). `mob_griefing` plays no part. The shears' durability is the caller's.
//!
//! The mob is an `AbstractSkeleton`: the goals, `reassessWeaponGoal`, the bow shot and the
//! finalize are [`super::skeleton`]'s; this file holds what the kind adds.

use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::SkeletonData;
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::cow::{hand_item, player_ref};
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::SynchedData;
use crate::entity::data::{DataValue, index};
use crate::entity::events::EntityEvent;
use crate::entity::item::{self, DEFAULT_PICKUP_DELAY, SpawnSpec};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::hooks::{EntityDropItem, ItemRef, Observed, ShearEntity};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::interaction::use_on::SwingSource;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext};

/// `Bogged`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoggedData {
    /// The `AbstractSkeleton` fields.
    pub skeleton: SkeletonData,
    /// `DATA_SHEARED` (saved as `sheared`).
    pub sheared: bool,
}

impl BoggedData {
    /// `readAdditionalSaveData`'s species part: Paper's `ShouldBurnInDay`.
    pub fn load(&mut self, nbt: &Compound) {
        self.skeleton.should_burn_in_day = nbt.boolean("Paper.ShouldBurnInDay").unwrap_or(true);
        self.sheared = nbt.boolean("sheared").unwrap_or(false);
    }

    /// `addAdditionalSaveData`'s species part: Paper's `ShouldBurnInDay`.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Paper.ShouldBurnInDay", self.skeleton.should_burn_in_day);
        out.insert("sheared", self.sheared);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[];

/// `AbstractSkeleton.registerGoals` and the constructor's `reassessWeaponGoal`.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    super::skeleton::register_goals(ai, type_id);
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `AbstractSkeleton.finalizeSpawn` (the weapon goal is reassessed when the mob is added).
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (group, pos, yaw);
    fin.skeleton();
}

/// The synched values the record decides: `DATA_SHEARED`.
pub fn sync_data(type_id: i32, data: &BoggedData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_SHEARED") {
        if data.sheared {
            synched.set(slot, DataValue::Boolean(true));
        } else {
            synched.reset(slot);
        }
    }
}

/// The monster rules (`Monster::checkMonsterSpawnRules`; the swamp and the trial chambers
/// decide where it spawns, not the rule).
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
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (cx, brain);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `aiStep`: the living flags (the bow's draw pose).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    if cx.entity().is_some() {
        super::skeleton::sync_living_flags(cx);
    }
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

/// `mobInteract`: shears on an unsheared bogged (see the module documentation).
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if item.name() != "minecraft:shears" || sheared(cx) {
        return InteractionResult::Pass;
    }
    let drops = shearing_drops(cx);
    let event = ShearEntity {
        player: player_ref(cx, player),
        entity: cx.id,
        item: ItemRef {
            item: "minecraft:shears",
            count: 1,
        },
        main_hand: hand == Hand::Main,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if hooks
        .ask(|hooks| hooks.shear_entity(scope, &event))
        .is_cancelled()
    {
        return InteractionResult::Pass;
    }
    if let Some(sound) = sound_id("minecraft:entity.bogged.shear") {
        let entity = cx.id;
        cx.world
            .context()
            .events
            .entities
            .push(EntityEvent::SoundEntity {
                sound,
                source: SoundSource::Players,
                entity,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
    }
    for stack in drops {
        spawn_at_height(cx, stack);
    }
    set_sheared(cx);
    // `this.gameEvent(GameEvent.SHEAR, player)`.
    let position = cx.base().pos;
    cx.world.post_game_event(
        GameEvent::SHEAR,
        position,
        &GameEventContext::of(EntityRef::Player(player)),
    );
    InteractionResult::Success(SwingSource::Server)
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    super::skeleton::variant_sounds("bogged")
}

/// `getBaseExperienceReward`.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`: the bow shot with the variant's arrow.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    super::skeleton::perform_ranged_attack(cx, target, power);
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

/// `canAttack(target)`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    crate::entity::ai::targeting::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`: `AbstractSkeleton`'s bow.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    super::skeleton::can_use_non_melee_weapon(stack)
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

/// The random sequence of the `shearing/bogged` table.
pub const SHEARING_SEQUENCE: &str = "minecraft:shearing/bogged";

/// `Shearable.shear(level, SoundSource.BLOCKS, tool)` for a dispenser (no player,
/// no `player.shear_entity` hook): the shear sound in the blocks category, the
/// mushrooms at its height, the sheared flag. Whether it was ready.
pub fn shear_for_dispenser(cx: &mut MobCtx<'_>) -> bool {
    if sheared(cx) {
        return false;
    }
    let drops = shearing_drops(cx);
    if let Some(sound) = sound_id("minecraft:entity.bogged.shear") {
        let entity = cx.id;
        cx.world
            .context()
            .events
            .entities
            .push(EntityEvent::SoundEntity {
                sound,
                source: SoundSource::Blocks,
                entity,
                volume: 1.0,
                pitch: 1.0,
                except: None,
            });
    }
    for stack in drops {
        spawn_at_height(cx, stack);
    }
    set_sheared(cx);
    true
}

/// Marks the bogged in `cx` sheared and writes the synched flag.
fn set_sheared(cx: &mut MobCtx<'_>) {
    let type_id = cx.type_id();
    if let Species::Bogged(data) = &mut cx.mob_mut().species {
        data.sheared = true;
    }
    if let Species::Bogged(data) = cx.mob().species.clone() {
        sync_data(type_id, &data, &mut cx.base_mut().data);
    }
}

/// Whether the bogged in `cx` is sheared.
fn sheared(cx: &MobCtx<'_>) -> bool {
    matches!(&cx.mob().species, Species::Bogged(data) if data.sheared)
}

/// The shearing drops (the `shearing/bogged` table): two rolls of a pool of a brown and a red
/// mushroom (weight 1 each, one item each), `nextInt(2)` of the table's sequence per roll.
pub fn shearing_drops(cx: &mut MobCtx<'_>) -> Vec<ItemStack> {
    let sequence = cx.world.context().loot_sequences.get(SHEARING_SEQUENCE);
    (0..2)
        .filter_map(|_| {
            let name = if sequence.next_int_bounded(2) == 0 {
                "minecraft:brown_mushroom"
            } else {
                "minecraft:red_mushroom"
            };
            ItemId::from_name(name).map(|item| ItemStack::of(item, 1))
        })
        .collect()
}

/// `spawnAtLocation(stack, getBbHeight())` with Paper's `entity.drop_item` hook: a new item
/// entity above the bogged by its height (its id, then the UUID, yaw and default motion from
/// `E`, the default pickup delay); a cancel adds nothing.
fn spawn_at_height(cx: &mut MobCtx<'_>, stack: ItemStack) {
    if stack.is_empty() {
        return;
    }
    let pos = cx.base().pos;
    let height = f64::from(cx.base().height);
    let context = cx.world.context();
    let item_id = context.entity_ids.next();
    let random = &mut context.entity_random;
    let uuid = insecure_uuid(random);
    let yaw = crate::entity::item::constructor_yaw(random);
    let motion = item::default_motion(random);
    let spec = SpawnSpec {
        pos: [pos.x, pos.y + height, pos.z],
        motion,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
    };
    let event = EntityDropItem {
        entity: cx.id,
        item_entity: item_id,
        item: ItemRef::of(&stack),
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if hooks
        .ask(|hooks| hooks.entity_drop_item(scope, &event))
        .is_cancelled()
    {
        return;
    }
    let observed = ItemRef::of(&stack);
    let id = crate::entity::add_fresh_entity(
        cx.world,
        item::new_entity(item_id, uuid, stack, &spec, yaw),
    );
    let entity = cx.id;
    cx.world
        .context()
        .observe(|| Observed::ItemDroppedByEntity {
            entity,
            item_entity: id,
            item: observed,
        });
}
